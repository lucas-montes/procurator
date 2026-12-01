//! Formatting and layout for the delivery pages: times, durations, the
//! charts' JSON (`ui/js/charts.js`) and the service map's boxes and lines.

use serde::Serialize;

use crate::adapters::cluster::{RequestPoint, VmPoint};
use crate::domain::ServiceDecl;

/// `2026-12-01 07:41` (UTC).
#[must_use]
pub fn when(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map_or_else(String::new, |t| t.format("%Y-%m-%d %H:%M").to_string())
}

/// `4h 05m`, `3m 07s`, `42s`.
#[must_use]
pub fn span(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        3600..86_400 => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d {:02}h", secs / 86_400, secs % 86_400 / 3600),
    }
}

/// `12.5 MiB`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn bytes(value: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut size = value as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit + 1 < UNITS.len() {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

/// `42%`, or `–` without a value.
#[must_use]
pub fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| String::from("–"), |v| format!("{:.0}%", v * 100.0))
}

/// One line of a chart.
#[derive(Debug, Serialize)]
struct Series {
    label: &'static str,
    values: Vec<Option<f64>>,
    tone: &'static str,
}

/// What `charts.js` draws for one `[data-chart]` element.
#[derive(Debug, Serialize)]
pub struct Chart {
    x: Vec<i64>,
    series: Vec<Series>,
    markers: Vec<i64>,
    unit: &'static str,
}

impl Chart {
    fn new(x: Vec<i64>, unit: &'static str, markers: &[i64]) -> Self {
        Self {
            x,
            series: Vec::new(),
            markers: markers.to_vec(),
            unit,
        }
    }

    fn line(mut self, label: &'static str, tone: &'static str, values: Vec<Option<f64>>) -> Self {
        self.series.push(Series {
            label,
            values,
            tone,
        });
        self
    }

    /// The JSON for the element's attribute.
    #[must_use]
    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// A chart with no points: `charts.js` says so.
#[must_use]
pub fn empty_chart() -> String {
    Chart::new(Vec::new(), "", &[]).json()
}

/// Per second between consecutive cumulative readings; `None` for the
/// first point and across a counter reset (a restarted VM or worker).
#[allow(clippy::cast_precision_loss)]
fn rates(points: &[(i64, u64)], scale: f64) -> Vec<Option<f64>> {
    let mut out = Vec::with_capacity(points.len());
    let mut previous: Option<(i64, u64)> = None;
    for &(at, value) in points {
        out.push(match previous {
            Some((before, old)) if at > before && value >= old => {
                Some((value - old) as f64 / (at - before) as f64 * scale)
            }
            _ => None,
        });
        previous = Some((at, value));
    }
    out
}

/// CPU (% of one core), memory, and network charts of a VM.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn vm_charts(points: &[VmPoint], markers: &[i64]) -> (Chart, Chart, Chart) {
    let x: Vec<i64> = points.iter().map(VmPoint::at).collect();
    let cpu: Vec<(i64, u64)> = points
        .iter()
        .map(|p| (p.at(), p.counters().cpu_ms()))
        .collect();
    let rx: Vec<(i64, u64)> = points
        .iter()
        .map(|p| (p.at(), p.counters().net_rx()))
        .collect();
    let tx: Vec<(i64, u64)> = points
        .iter()
        .map(|p| (p.at(), p.counters().net_tx()))
        .collect();
    let memory = points
        .iter()
        .map(|p| Some(p.counters().rss_bytes() as f64 / f64::from(1 << 20)))
        .collect();
    (
        // cpu ms per s = 1/1000 core; × 0.1 gives percent of one core.
        Chart::new(x.clone(), "% of a core", markers).line("CPU", "accent", rates(&cpu, 0.1)),
        Chart::new(x.clone(), "MiB", markers).line("Memory", "cached", memory),
        Chart::new(x, "KiB/s", markers)
            .line("Received", "accent", rates(&rx, 1.0 / 1024.0))
            .line("Sent", "cached", rates(&tx, 1.0 / 1024.0)),
    )
}

/// Requests and 5xx per second, and mean latency, through the ingress.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn request_charts(points: &[RequestPoint], markers: &[i64]) -> (Chart, Chart) {
    let x: Vec<i64> = points.iter().map(RequestPoint::at).collect();
    let requests: Vec<(i64, u64)> = points.iter().map(|p| (p.at(), p.requests())).collect();
    let errors: Vec<(i64, u64)> = points.iter().map(|p| (p.at(), p.server_errors())).collect();
    let mut latency = Vec::with_capacity(points.len());
    for pair in points.windows(2) {
        let served = pair[1].requests().saturating_sub(pair[0].requests());
        let spent = pair[1]
            .latency_ms_sum()
            .saturating_sub(pair[0].latency_ms_sum());
        latency.push((served > 0).then(|| spent as f64 / served as f64));
    }
    if !points.is_empty() {
        latency.insert(0, None);
    }
    (
        Chart::new(x.clone(), "req/s", markers)
            .line("Requests", "accent", rates(&requests, 1.0))
            .line("5xx", "bad", rates(&errors, 1.0)),
        Chart::new(x, "ms", markers).line("Mean latency", "pend", latency),
    )
}

/// Lookups and uploads per bucket of a cache.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn cache_chart(points: &[crate::domain::CachePoint]) -> Chart {
    Chart::new(
        points.iter().map(crate::domain::CachePoint::at).collect(),
        "per bucket",
        &[],
    )
    .line(
        "Hits",
        "ok",
        points.iter().map(|p| Some(p.hits() as f64)).collect(),
    )
    .line(
        "Misses",
        "pend",
        points.iter().map(|p| Some(p.misses() as f64)).collect(),
    )
    .line(
        "Uploads",
        "cached",
        points.iter().map(|p| Some(p.uploads() as f64)).collect(),
    )
}

/// Run durations over time, with deploys marked.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn run_chart(runs: &[(i64, Option<i64>, Option<i64>)], markers: &[i64]) -> Chart {
    Chart::new(runs.iter().map(|r| r.0).collect(), "s", markers)
        .line(
            "Run",
            "accent",
            runs.iter().map(|r| r.1.map(|d| d as f64)).collect(),
        )
        .line(
            "Queued",
            "pend",
            runs.iter().map(|r| r.2.map(|d| d as f64)).collect(),
        )
}

/// A service's box on the map.
#[derive(Debug, Clone)]
pub struct MapNode {
    name: String,
    /// The repo whose release declares it.
    repo: String,
    /// `vm @ worker`, or the reason it has none.
    placement: String,
    /// ok, bad, pend or idle.
    tone: &'static str,
    /// `healthy`, `failing`, …: one word on the box.
    state: String,
    x: i32,
    y: i32,
}

impl MapNode {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn repo(&self) -> &str {
        &self.repo
    }

    #[must_use]
    pub fn placement(&self) -> &str {
        &self.placement
    }

    #[must_use]
    pub fn tone(&self) -> &str {
        self.tone
    }

    #[must_use]
    pub fn state(&self) -> &str {
        &self.state
    }

    #[must_use]
    pub fn x(&self) -> i32 {
        self.x
    }

    #[must_use]
    pub fn y(&self) -> i32 {
        self.y
    }

    #[must_use]
    pub fn text_x(&self) -> i32 {
        self.x + 12
    }

    #[must_use]
    pub fn text_y(&self) -> i32 {
        self.y + 22
    }

    #[must_use]
    pub fn sub_y(&self) -> i32 {
        self.y + 40
    }

    #[must_use]
    pub fn state_y(&self) -> i32 {
        self.y + 56
    }
}

/// A dependency line: from the right edge of the dependent to the left
/// edge of what it depends on.
#[derive(Debug, Clone, Copy)]
pub struct MapEdge {
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
}

impl MapEdge {
    #[must_use]
    pub fn path(&self) -> String {
        let mid = i32::midpoint(self.x1, self.x2);
        format!(
            "M{} {} C{mid} {} {mid} {} {} {}",
            self.x1, self.y1, self.y1, self.y2, self.x2, self.y2
        )
    }
}

/// Box size and gaps on the map.
const NODE_W: i32 = 210;
const NODE_H: i32 = 66;
const GAP_X: i32 = 90;
const GAP_Y: i32 = 24;
const MARGIN: i32 = 16;

/// What the map draws for one declared service.
#[derive(Debug, Clone)]
pub struct Placed<'a> {
    service: &'a ServiceDecl,
    repo: &'a str,
    placement: String,
    tone: &'static str,
    state: String,
}

impl<'a> Placed<'a> {
    #[must_use]
    pub fn new(
        service: &'a ServiceDecl,
        repo: &'a str,
        placement: String,
        tone: &'static str,
        state: String,
    ) -> Self {
        Self {
            service,
            repo,
            placement,
            tone,
            state,
        }
    }
}

/// Lays services out in columns by dependency depth: what nothing depends
/// on at the left, what depends on nothing at the right. Returns the boxes,
/// the lines and the drawing's width and height.
#[must_use]
pub fn layout(
    services: &[Placed<'_>],
    relationships: &[(String, String)],
) -> (Vec<MapNode>, Vec<MapEdge>, i32, i32) {
    let count = services.len();
    let index_of = |name: &str| services.iter().position(|p| p.service.name() == name);
    // depth = 1 + deepest dependency; cycles stop at `count`.
    let mut depth = vec![0usize; count];
    for _ in 0..count {
        for (from, to) in relationships {
            if let (Some(f), Some(t)) = (index_of(from), index_of(to)) {
                depth[f] = depth[f].max((depth[t] + 1).min(count));
            }
        }
    }
    let deepest = depth.iter().copied().max().unwrap_or(0);
    let mut rows = vec![0i32; deepest + 1];
    let mut nodes = Vec::with_capacity(count);
    for (placed, d) in services.iter().zip(&depth) {
        let column = i32::try_from(deepest - d).unwrap_or(0);
        let row = rows[*d];
        rows[*d] += 1;
        nodes.push(MapNode {
            name: placed.service.name().to_owned(),
            repo: placed.repo.to_owned(),
            placement: placed.placement.clone(),
            tone: placed.tone,
            state: placed.state.clone(),
            x: MARGIN + column * (NODE_W + GAP_X),
            y: MARGIN + row * (NODE_H + GAP_Y),
        });
    }
    let edges = relationships
        .iter()
        .filter_map(|(from, to)| {
            let (f, t) = (&nodes[index_of(from)?], &nodes[index_of(to)?]);
            Some(MapEdge {
                x1: f.x + NODE_W,
                y1: f.y + NODE_H / 2,
                x2: t.x,
                y2: t.y + NODE_H / 2,
            })
        })
        .collect();
    let columns = i32::try_from(deepest + 1).unwrap_or(1);
    let tallest = rows.iter().copied().max().unwrap_or(1).max(1);
    (
        nodes,
        edges,
        2 * MARGIN + columns * NODE_W + (columns - 1) * GAP_X,
        2 * MARGIN + tallest * NODE_H + (tallest - 1) * GAP_Y,
    )
}

#[cfg(test)]
mod tests {
    use super::{Placed, layout, rates, span};
    use crate::domain::ServiceDecl;

    #[test]
    fn rates_skip_the_first_point_and_resets() {
        assert_eq!(
            rates(&[(0, 0), (10, 100), (20, 50), (30, 150)], 1.0),
            [None, Some(10.0), None, Some(10.0)]
        );
        assert_eq!(span(65), "1m 05s");
        assert_eq!(span(3 * 3600 + 120), "3h 02m");
    }

    #[test]
    fn dependents_sit_left_of_their_dependencies() {
        let decl = |name: &str| {
            ServiceDecl::new(
                name.to_owned(),
                None,
                String::from("app"),
                Vec::new(),
                false,
            )
        };
        let (api, db, cache) = (decl("api"), decl("db"), decl("cache"));
        let placed: Vec<Placed<'_>> = [&api, &db, &cache]
            .into_iter()
            .map(|s| Placed::new(s, "dev/shop", String::new(), "idle", String::new()))
            .collect();
        let relationships = vec![
            (String::from("api"), String::from("db")),
            (String::from("api"), String::from("cache")),
        ];
        let (nodes, edges, width, _) = layout(&placed, &relationships);
        assert!(nodes[0].x() < nodes[1].x());
        assert_eq!(nodes[1].x(), nodes[2].x());
        assert_ne!(nodes[1].y(), nodes[2].y());
        assert_eq!(edges.len(), 2);
        assert!(width > 2 * 210);
    }
}
