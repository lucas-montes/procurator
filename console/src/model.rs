//! The live model: the single owner of everything the console knows, built
//! only from parsed log lines.
//!
//! - **State lines** update machines, VMs and the published generation.
//!   A snapshot is serialized at most every 500 ms when something changed,
//!   and every 2 s regardless (ages and health move with time).
//! - **Message lines** are fanned out live; **change and plain lines** are
//!   fanned out as logs. Lines older than the console start (read back from
//!   history to rebuild state) are never streamed.
//! - **Backlog:** the last `BACKLOG` log lines and `CALLS` message lines of
//!   each source, history included, answered once to a page that opens
//!   (`/api/logs`); live lines follow on the stream.

use std::collections::{BTreeMap, VecDeque};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    time::{Duration, MissedTickBehavior, interval},
};

use crate::{
    config::SourceConfig,
    parse::{Line, Parsed, parse},
    sources::SourceEvent,
};

/// How many unparsed lines each source keeps for the Sources page.
const RECENT_UNPARSED: usize = 5;
/// Log lines each source keeps for a page that opens.
const BACKLOG: usize = 1000;
/// Call (message) lines each source keeps, apart: they come often and
/// would push the log lines out.
const CALLS: usize = 300;
/// Unparsed lines are cut to this many bytes.
const UNPARSED_PREVIEW: usize = 300;
/// Lines stamped this long before the console started still count as live
/// (clock skew between hosts).
const LIVE_SLACK_MS: i64 = 2000;

#[derive(Serialize)]
struct SourceState {
    name: String,
    endpoint: String,
    kind: String,
    connected: bool,
    error: Option<String>,
    lines: u64,
    unparsed: u64,
    #[serde(skip)]
    last_line: Option<DateTime<Utc>>,
    recent_unparsed: VecDeque<String>,
    /// The last `BACKLOG` log lines, as the stream's `log` events carry them.
    #[serde(skip)]
    backlog: VecDeque<Bytes>,
    /// The last `CALLS` call lines, as the stream's `message` events carry them.
    #[serde(skip)]
    calls: VecDeque<Bytes>,
}

#[derive(Default, Serialize)]
struct Host {
    mem_total: u64,
    mem_available: u64,
    load1: f64,
    cpus: u64,
}

#[derive(Serialize)]
struct VmObserved {
    status: String,
    ip: String,
    unit: Option<String>,
    uptime_s: u64,
    cpu_ms: u64,
    /// CPU use of the VMM process between the last two samples, in percent
    /// of one core.
    cpu_pct: Option<f64>,
    rss_bytes: u64,
    net_rx: u64,
    net_tx: u64,
    disk_read: u64,
    disk_write: u64,
    #[serde(skip)]
    sampled_at: DateTime<Utc>,
    /// When the VM entered its status.
    #[serde(skip)]
    since: DateTime<Utc>,
    /// Worker state line (tick) this VM was last reported in.
    #[serde(skip)]
    tick: u64,
}

#[derive(Default)]
struct WorkerState {
    count: u64,
    last_seen: Option<DateTime<Utc>>,
    host: Host,
    tick: u64,
    vms: BTreeMap<String, VmObserved>,
    desired: Vec<String>,
    /// When each desired VM became desired: how long a missing one waits.
    desired_since: BTreeMap<String, DateTime<Utc>>,
}

#[derive(Default)]
struct Cluster {
    /// Each scope's current generation, by `project/environment`.
    deployments: BTreeMap<String, Deployment>,
    last_seen: Option<DateTime<Utc>>,
}

/// One scope's current generation, as its `deployment` state line says.
#[derive(Serialize)]
struct Deployment {
    generation: u64,
    revision: String,
}

/// Receiving ends handed to the HTTP layer.
pub struct Channels {
    snapshot: watch::Receiver<Bytes>,
    messages: broadcast::Sender<Bytes>,
    logs: broadcast::Sender<Bytes>,
    backlog: Backlog,
}

impl Channels {
    pub fn into_parts(
        self,
    ) -> (
        watch::Receiver<Bytes>,
        broadcast::Sender<Bytes>,
        broadcast::Sender<Bytes>,
        Backlog,
    ) {
        (self.snapshot, self.messages, self.logs, self.backlog)
    }
}

/// Asks the model for every source's backlog.
#[derive(Clone)]
pub struct Backlog {
    asks: mpsc::Sender<oneshot::Sender<Bytes>>,
}

impl Backlog {
    /// The kept log lines of every source as one JSON array, each source's
    /// oldest first; none when the model stopped.
    pub async fn read(&self) -> Option<Bytes> {
        let (reply, answer) = oneshot::channel();
        self.asks.send(reply).await.ok()?;
        answer.await.ok()
    }
}

pub struct Model {
    sources: Vec<SourceState>,
    cluster: Cluster,
    workers: BTreeMap<String, WorkerState>,
    started: DateTime<Utc>,
    stale_after_ms: i64,
    messages: broadcast::Sender<Bytes>,
    logs: broadcast::Sender<Bytes>,
    snapshot: watch::Sender<Bytes>,
    /// Backlog requests; taken by `run`.
    asks: Option<mpsc::Receiver<oneshot::Sender<Bytes>>>,
    dirty: bool,
}

/// The worker's state, created on first sight. Why: the id is copied only
/// for a new worker, not on every state line.
fn worker_mut<'a>(workers: &'a mut BTreeMap<String, WorkerState>, id: &str) -> &'a mut WorkerState {
    if !workers.contains_key(id) {
        workers.insert(id.to_owned(), WorkerState::default());
    }
    workers.get_mut(id).expect("worker inserted just above")
}

impl Model {
    pub fn new(sources: &[SourceConfig], stale_after_ms: u64) -> (Self, Channels) {
        let (messages, _) = broadcast::channel(1024);
        let (logs, _) = broadcast::channel(1024);
        let (asks, asks_rx) = mpsc::channel(16);
        let (snapshot, snapshot_rx) = watch::channel(Bytes::from_static(b"{}"));
        let mut workers = BTreeMap::new();
        for source in sources {
            if let Some(id) = source.endpoint().strip_prefix("worker:") {
                workers.insert(id.to_owned(), WorkerState::default());
            }
        }
        let model = Self {
            sources: sources
                .iter()
                .map(|source| SourceState {
                    name: source.name().to_owned(),
                    endpoint: source.endpoint().to_owned(),
                    kind: source.kind().to_string(),
                    connected: false,
                    error: None,
                    lines: 0,
                    unparsed: 0,
                    last_line: None,
                    recent_unparsed: VecDeque::new(),
                    backlog: VecDeque::new(),
                    calls: VecDeque::new(),
                })
                .collect(),
            cluster: Cluster::default(),
            workers,
            started: Utc::now(),
            stale_after_ms: i64::try_from(stale_after_ms).unwrap_or(i64::MAX),
            messages: messages.clone(),
            logs: logs.clone(),
            snapshot,
            asks: Some(asks_rx),
            dirty: true,
        };
        let channels = Channels {
            snapshot: snapshot_rx,
            messages,
            logs,
            backlog: Backlog { asks },
        };
        (model, channels)
    }

    /// Consumes source events until every source is gone.
    pub async fn run(mut self, mut events: mpsc::Receiver<SourceEvent>) {
        let mut ticker = interval(Duration::from_millis(500));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut ticks: u32 = 0;
        // Why taken: the select below borrows it while its arms borrow `self`.
        let Some(mut asks) = self.asks.take() else {
            return;
        };
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    None => break,
                    Some(SourceEvent::Line { source, text }) => self.handle_line(source, &text, Utc::now()),
                    Some(SourceEvent::Status { source, error }) => self.set_status(source, error),
                },
                Some(reply) = asks.recv() => {
                    let _ = reply.send(self.backlog());
                },
                _ = ticker.tick() => {
                    ticks = ticks.wrapping_add(1);
                    if self.dirty || ticks.is_multiple_of(4) {
                        self.publish(Utc::now());
                    }
                }
            }
        }
    }

    /// Every source's kept call and log lines, as one JSON array.
    fn backlog(&self) -> Bytes {
        let lines = self
            .sources
            .iter()
            .flat_map(|source| source.calls.iter().chain(&source.backlog));
        let size: usize = self
            .sources
            .iter()
            .flat_map(|source| source.calls.iter().chain(&source.backlog))
            .map(|line| line.len() + 1)
            .sum();
        let mut out = Vec::with_capacity(size + 2);
        out.push(b'[');
        for (index, line) in lines.enumerate() {
            if index > 0 {
                out.push(b',');
            }
            out.extend_from_slice(line);
        }
        out.push(b']');
        Bytes::from(out)
    }

    fn set_status(&mut self, source: usize, error: Option<String>) {
        if let Some(state) = self.sources.get_mut(source) {
            state.connected = error.is_none();
            state.error = error;
            self.dirty = true;
        }
    }

    fn handle_line(&mut self, source: usize, text: &str, now: DateTime<Utc>) {
        let Some(state) = self.sources.get_mut(source) else {
            return;
        };
        state.lines = state.lines.saturating_add(1);
        state.last_line = Some(now);
        let Ok(parsed) = parse(text) else {
            state.unparsed = state.unparsed.saturating_add(1);
            if state.recent_unparsed.len() == RECENT_UNPARSED {
                state.recent_unparsed.pop_front();
            }
            state.recent_unparsed.push_back(preview(text).to_owned());
            return;
        };
        let is_fresh = is_live(&parsed, now, self.started);
        let origin = self.sources[source].endpoint.as_str();
        match parsed {
            Parsed::Message(line) => {
                let json = encode(&message_view(&line, origin));
                self.keep(source, json, (is_fresh, true));
            }
            Parsed::Change(line) => {
                if line.change() == Some("vm_deleted")
                    && let (Some(id), Some(vm)) = (origin.strip_prefix("worker:"), line.vm())
                    && let Some(worker) = self.workers.get_mut(id)
                {
                    worker.vms.remove(vm);
                    self.dirty = true;
                }
                let json = encode(&log_view(&line, origin));
                self.keep(source, json, (is_fresh, false));
            }
            Parsed::Plain(line) => {
                let json = encode(&log_view(&line, origin));
                self.keep(source, json, (is_fresh, false));
            }
            Parsed::State(line) => {
                let at = timestamp(&line).unwrap_or(now);
                self.apply_state(&line, at);
                self.dirty = true;
            }
        }
    }

    /// Keeps a line in its source's backlog (log or call lines) and, when
    /// live, streams it. Why `Bytes`: the backlog and every browser share
    /// one copy.
    fn keep(&mut self, source: usize, json: Option<Bytes>, (is_fresh, is_call): (bool, bool)) {
        let (Some(json), Some(state)) = (json, self.sources.get_mut(source)) else {
            return;
        };
        let (kept, most, channel) = if is_call {
            (&mut state.calls, CALLS, &self.messages)
        } else {
            (&mut state.backlog, BACKLOG, &self.logs)
        };
        if kept.len() == most {
            kept.pop_front();
        }
        kept.push_back(json.clone());
        // No receivers (no browser open) is fine.
        if is_fresh && channel.receiver_count() > 0 {
            let _ = channel.send(json);
        }
    }

    fn apply_state(&mut self, line: &Line<'_>, at: DateTime<Utc>) {
        match line.scope() {
            Some("cluster") => {
                // Why: the scope's `deployment` lines follow, so a removed
                // scope drops out here.
                self.cluster.deployments.clear();
                self.cluster.last_seen = Some(at);
            }
            Some("deployment") => {
                let (Some(project), Some(environment)) = (line.project(), line.environment())
                else {
                    return;
                };
                self.cluster.deployments.insert(
                    format!("{project}/{environment}"),
                    Deployment {
                        generation: line.generation().unwrap_or(0),
                        revision: line.revision().unwrap_or_default().to_owned(),
                    },
                );
            }
            Some("desired") => {
                let Some(id) = line.worker() else { return };
                let worker = worker_mut(&mut self.workers, id);
                worker.desired.clear();
                worker.desired.extend(
                    line.vms()
                        .unwrap_or_default()
                        .split(',')
                        .filter(|key| !key.is_empty())
                        .map(str::to_owned),
                );
                let desired = &worker.desired;
                worker
                    .desired_since
                    .retain(|key, _| desired.iter().any(|d| d == key));
                for key in &worker.desired {
                    if !worker.desired_since.contains_key(key) {
                        worker.desired_since.insert(key.clone(), at);
                    }
                }
            }
            Some("worker") => {
                let Some(id) = line.worker() else { return };
                let worker = worker_mut(&mut self.workers, id);
                worker.count = line.count().unwrap_or(0);
                worker.host = Host {
                    mem_total: line.mem_total().unwrap_or(0),
                    mem_available: line.mem_available().unwrap_or(0),
                    load1: line.load1().unwrap_or(0.0),
                    cpus: line.cpus().unwrap_or(0),
                };
                if worker.last_seen.is_none_or(|seen| at > seen) {
                    worker.last_seen = Some(at);
                }
                // VM lines follow their worker line; a VM missing from the
                // previous tick is gone.
                worker.tick = worker.tick.saturating_add(1);
                let tick = worker.tick;
                worker.vms.retain(|_, vm| vm.tick.saturating_add(1) >= tick);
            }
            Some("vm") => self.apply_vm(line, at),
            _ => {}
        }
    }

    /// A `vm` state line: the VM as its worker reported it.
    fn apply_vm(&mut self, line: &Line<'_>, at: DateTime<Utc>) {
        let (Some(id), Some(key)) = (line.worker(), line.vm()) else {
            return;
        };
        let worker = worker_mut(&mut self.workers, id);
        let tick = worker.tick;
        let cpu_ms = line.cpu_ms().unwrap_or(0);
        let status = line.status().unwrap_or("running");
        let ip = line.ip().unwrap_or_default();
        // Why: a known VM is updated in place, reusing its strings;
        // only a new VM copies its key and text.
        let Some(vm) = worker.vms.get_mut(key) else {
            worker.vms.insert(
                key.to_owned(),
                VmObserved {
                    status: status.to_owned(),
                    ip: ip.to_owned(),
                    unit: line.unit().map(str::to_owned),
                    uptime_s: line.uptime_s().unwrap_or(0),
                    cpu_ms,
                    cpu_pct: None,
                    rss_bytes: line.rss_bytes().unwrap_or(0),
                    net_rx: line.net_rx().unwrap_or(0),
                    net_tx: line.net_tx().unwrap_or(0),
                    disk_read: line.disk_read().unwrap_or(0),
                    disk_write: line.disk_write().unwrap_or(0),
                    sampled_at: at,
                    tick,
                    since: at,
                },
            );
            return;
        };
        let elapsed = (at - vm.sampled_at).num_milliseconds();
        vm.cpu_pct = cpu_ms.checked_sub(vm.cpu_ms).and_then(|used| {
            (elapsed > 0).then(|| {
                #[allow(clippy::cast_precision_loss)]
                let pct = used as f64 * 100.0 / elapsed as f64;
                pct
            })
        });
        if vm.status != status {
            vm.since = at;
        }
        status.clone_into(&mut vm.status);
        ip.clone_into(&mut vm.ip);
        match (line.unit(), &mut vm.unit) {
            (Some(unit), Some(existing)) => unit.clone_into(existing),
            (unit, existing) => *existing = unit.map(str::to_owned),
        }
        vm.uptime_s = line.uptime_s().unwrap_or(0);
        vm.cpu_ms = cpu_ms;
        vm.rss_bytes = line.rss_bytes().unwrap_or(0);
        vm.net_rx = line.net_rx().unwrap_or(0);
        vm.net_tx = line.net_tx().unwrap_or(0);
        vm.disk_read = line.disk_read().unwrap_or(0);
        vm.disk_write = line.disk_write().unwrap_or(0);
        vm.sampled_at = at;
        vm.tick = tick;
    }

    fn publish(&mut self, now: DateTime<Utc>) {
        let view = self.view(now);
        match serde_json::to_string(&view) {
            Ok(json) => {
                self.snapshot.send_replace(Bytes::from(json));
            }
            Err(err) => tracing::error!(%err, "cannot serialize snapshot"),
        }
        self.dirty = false;
    }

    fn view(&self, now: DateTime<Utc>) -> SnapshotView<'_> {
        let cluster_known = self.cluster.last_seen.is_some();
        let workers = self
            .workers
            .iter()
            .map(|(id, worker)| {
                let age_s = worker.last_seen.map(|seen| age_seconds(seen, now));
                let healthy = worker
                    .last_seen
                    .is_some_and(|seen| (now - seen).num_milliseconds() <= self.stale_after_ms);
                let mut vms: Vec<VmView<'_>> = Vec::with_capacity(worker.vms.len());
                for (key, observed) in &worker.vms {
                    let desired = worker.desired.iter().any(|desired| desired == key);
                    let state = if cluster_known && !desired {
                        "orphan"
                    } else {
                        observed.status.as_str()
                    };
                    vms.push(VmView {
                        key,
                        state,
                        desired,
                        state_age_s: Some(age_seconds(observed.since, now)),
                        observed: Some(observed),
                    });
                }
                for key in &worker.desired {
                    if !worker.vms.contains_key(key) {
                        vms.push(VmView {
                            key,
                            state: "missing",
                            desired: true,
                            state_age_s: worker
                                .desired_since
                                .get(key)
                                .map(|since| age_seconds(*since, now)),
                            observed: None,
                        });
                    }
                }
                vms.sort_by(|left, right| left.key.cmp(right.key));
                // Every desired VM runs and nothing else does.
                let up_to_date = cluster_known && vms.iter().all(|vm| vm.state == "running");
                WorkerView {
                    id,
                    healthy,
                    age_s,
                    count: worker.count,
                    up_to_date,
                    host: &worker.host,
                    vms,
                }
            })
            .collect();
        SnapshotView {
            now: now.to_rfc3339(),
            cluster: ClusterView {
                known: cluster_known,
                deployments: &self.cluster.deployments,
                age_s: self.cluster.last_seen.map(|seen| age_seconds(seen, now)),
            },
            workers,
            sources: self
                .sources
                .iter()
                .map(|source| SourceView {
                    state: source,
                    last_line_age_s: source.last_line.map(|seen| age_seconds(seen, now)),
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct SnapshotView<'a> {
    now: String,
    cluster: ClusterView<'a>,
    workers: Vec<WorkerView<'a>>,
    sources: Vec<SourceView<'a>>,
}

#[derive(Serialize)]
struct ClusterView<'a> {
    known: bool,
    /// Each scope's current generation, by `project/environment`.
    deployments: &'a BTreeMap<String, Deployment>,
    age_s: Option<f64>,
}

#[derive(Serialize)]
struct WorkerView<'a> {
    id: &'a str,
    healthy: bool,
    age_s: Option<f64>,
    count: u64,
    up_to_date: bool,
    host: &'a Host,
    vms: Vec<VmView<'a>>,
}

#[derive(Serialize)]
struct VmView<'a> {
    key: &'a str,
    /// `running`, `failed`, `missing` (desired, not running yet) or
    /// `orphan` (running, not desired).
    state: &'a str,
    desired: bool,
    /// Seconds in `state`: since its status changed, or since it became
    /// desired for a missing VM.
    state_age_s: Option<f64>,
    #[serde(flatten)]
    observed: Option<&'a VmObserved>,
}

#[derive(Serialize)]
struct SourceView<'a> {
    #[serde(flatten)]
    state: &'a SourceState,
    last_line_age_s: Option<f64>,
}

#[derive(Serialize)]
struct MessageView<'a> {
    at: Option<&'a str>,
    origin: &'a str,
    kind: &'a str,
    method: &'a str,
    from: &'a str,
    to: &'a str,
    outcome: &'a str,
    reason: Option<&'a str>,
    latency_ms: Option<f64>,
    worker: Option<&'a str>,
    vm: Option<&'a str>,
    generation: Option<u64>,
    count: Option<u64>,
}

#[derive(Serialize)]
struct LogView<'a> {
    at: Option<&'a str>,
    origin: &'a str,
    level: Option<&'a str>,
    target: Option<&'a str>,
    message: Option<&'a str>,
    change: Option<&'a str>,
    worker: Option<&'a str>,
    vm: Option<&'a str>,
}

/// Resolves `self` to the endpoint of the service that wrote the line.
fn resolve<'a>(endpoint: &'a str, origin: &'a str) -> &'a str {
    if endpoint == "self" { origin } else { endpoint }
}

fn message_view<'a>(line: &'a Line<'a>, origin: &'a str) -> MessageView<'a> {
    MessageView {
        at: line.timestamp(),
        origin,
        kind: line.kind().unwrap_or_default(),
        method: line.method().unwrap_or_default(),
        from: resolve(line.from().unwrap_or_default(), origin),
        to: resolve(line.to().unwrap_or_default(), origin),
        outcome: line.outcome().unwrap_or_default(),
        reason: line.reason(),
        latency_ms: line.latency_ms(),
        worker: line.worker(),
        vm: line.vm(),
        generation: line.generation(),
        count: line.count(),
    }
}

fn log_view<'a>(line: &'a Line<'a>, origin: &'a str) -> LogView<'a> {
    LogView {
        at: line.timestamp(),
        origin,
        level: line.level(),
        target: line.target(),
        message: line.message(),
        change: line.change(),
        worker: line.worker(),
        vm: line.vm(),
    }
}

fn encode(view: &impl Serialize) -> Option<Bytes> {
    serde_json::to_vec(view).ok().map(Bytes::from)
}

/// Whether a line happened after the console started (not history read
/// back to rebuild state).
fn is_live(parsed: &Parsed<'_>, now: DateTime<Utc>, started: DateTime<Utc>) -> bool {
    let line = match parsed {
        Parsed::Message(line)
        | Parsed::State(line)
        | Parsed::Change(line)
        | Parsed::Plain(line) => line,
    };
    let at = timestamp(line).unwrap_or(now);
    (at - started).num_milliseconds() >= -LIVE_SLACK_MS
}

fn timestamp(line: &Line<'_>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(line.timestamp()?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn age_seconds(seen: DateTime<Utc>, now: DateTime<Utc>) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let seconds = (now - seen).num_milliseconds() as f64 / 1000.0;
    seconds.max(0.0)
}

/// The first `UNPARSED_PREVIEW` bytes of `text`, cut on a char boundary.
fn preview(text: &str) -> &str {
    if text.len() <= UNPARSED_PREVIEW {
        return text;
    }
    let mut end = UNPARSED_PREVIEW;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};

    use super::Model;
    use crate::config::Config;

    fn model() -> Model {
        let config: Config = toml::from_str(
            r#"
            http_addr = "127.0.0.1:8095"
            bootstrap_entries = 2000
            stale_after_millis = 15000

            [[sources]]
            name = "cp"
            service = "control_plane"
            kind = "file"
            path = "cp.log"

            [[sources]]
            name = "w1"
            service = "worker:w1"
            kind = "file"
            path = "w1.log"

            [atlas]
            refresh_millis = 5000
            "#,
        )
        .expect("config");
        Model::new(config.sources(), 15_000).0
    }

    fn line(at: chrono::DateTime<Utc>, body: &str) -> String {
        format!(
            r#"{{"timestamp":"{}","log.schema":1,{body}}}"#,
            at.to_rfc3339()
        )
    }

    fn snapshot(model: &mut Model, now: chrono::DateTime<Utc>) -> serde_json::Value {
        model.publish(now);
        serde_json::from_slice(&model.snapshot.borrow()).expect("snapshot json")
    }

    #[test]
    fn joins_desired_and_observed_vms() {
        let mut model = model();
        let now = Utc::now();
        let cp = [
            r#""log.event":"state","scope":"cluster","deployments":1,"count":1"#,
            r#""log.event":"state","scope":"deployment","project":"shop","environment":"dev","generation":3,"revision":"abc","count":2"#,
            r#""log.event":"state","scope":"desired","worker":"w1","vms":"db,web","count":2"#,
        ];
        for body in cp {
            model.handle_line(0, &line(now, body), now);
        }
        let worker = [
            r#""log.event":"state","scope":"worker","worker":"w1","count":2"#,
            r#""log.event":"state","scope":"vm","worker":"w1","vm":"web","status":"running","ip":"10.0.0.2","cpu_ms":1000"#,
            r#""log.event":"state","scope":"vm","worker":"w1","vm":"stray","status":"running","cpu_ms":0"#,
        ];
        for body in worker {
            model.handle_line(1, &line(now, body), now);
        }
        let view = snapshot(&mut model, now);
        let vms = &view["workers"][0]["vms"];
        let states: Vec<(&str, &str)> = vms
            .as_array()
            .expect("vms")
            .iter()
            .map(|vm| {
                (
                    vm["key"].as_str().unwrap_or(""),
                    vm["state"].as_str().unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            states,
            vec![("db", "missing"), ("stray", "orphan"), ("web", "running")]
        );
        assert_eq!(view["workers"][0]["healthy"], true);
        assert_eq!(view["workers"][0]["up_to_date"], false);
        assert_eq!(view["cluster"]["deployments"]["shop/dev"]["generation"], 3);
    }

    #[test]
    fn derives_cpu_rate_prunes_gone_vms_and_ages_out_health() {
        let mut model = model();
        let start = Utc::now();
        let later = start + Duration::seconds(5);
        let tick = |model: &mut Model, at, vms: &[(&str, u64)]| {
            let worker = r#""log.event":"state","scope":"worker","worker":"w1""#;
            model.handle_line(1, &line(at, worker), at);
            for (vm, cpu) in vms {
                let body = format!(
                    r#""log.event":"state","scope":"vm","worker":"w1","vm":"{vm}","status":"running","cpu_ms":{cpu}"#
                );
                model.handle_line(1, &line(at, &body), at);
            }
        };
        tick(&mut model, start, &[("a", 0), ("b", 0)]);
        tick(&mut model, later, &[("a", 2500)]);
        let view = snapshot(&mut model, later);
        assert_eq!(view["workers"][0]["vms"][0]["cpu_pct"], 50.0);
        assert_eq!(view["workers"][0]["vms"].as_array().map(Vec::len), Some(2));

        // `b` was absent from the previous tick: pruned on the next one.
        tick(&mut model, later + Duration::seconds(5), &[("a", 2500)]);
        let view = snapshot(&mut model, later + Duration::seconds(5));
        assert_eq!(view["workers"][0]["vms"].as_array().map(Vec::len), Some(1));

        let view = snapshot(&mut model, later + Duration::seconds(60));
        assert_eq!(view["workers"][0]["healthy"], false);
    }

    #[test]
    fn counts_unparsed_lines_per_source() {
        let mut model = model();
        let now = Utc::now();
        model.handle_line(1, "not json at all", now);
        model.handle_line(1, r#"{"log.schema":9,"log.event":"msg"}"#, now);
        let view = snapshot(&mut model, now);
        assert_eq!(view["sources"][1]["unparsed"], 2);
        assert_eq!(view["sources"][1]["lines"], 2);
        assert_eq!(view["sources"][1]["recent_unparsed"][0], "not json at all");
    }

    #[test]
    fn keeps_the_origin_and_how_long_each_vm_is_in_its_state() {
        let mut model = model();
        let start = Utc::now();
        let later = start + chrono::Duration::seconds(90);
        for (at, body) in [
            (
                start,
                r#""log.event":"state","scope":"cluster","deployments":1,"count":1"#,
            ),
            (
                start,
                r#""log.event":"state","scope":"deployment","project":"shop","environment":"dev","generation":2,"revision":"abc","count":2"#,
            ),
            (
                start,
                r#""log.event":"state","scope":"desired","worker":"w1","vms":"web,db","count":2"#,
            ),
        ] {
            model.handle_line(0, &line(at, body), at);
        }
        for (at, status) in [(start, "running"), (later, "failed")] {
            model.handle_line(
                1,
                &line(
                    at,
                    r#""log.event":"state","scope":"worker","worker":"w1","count":1"#,
                ),
                at,
            );
            let vm = format!(
                r#""log.event":"state","scope":"vm","worker":"w1","vm":"web","status":"{status}""#
            );
            model.handle_line(1, &line(at, &vm), at);
        }
        let view = snapshot(&mut model, later + chrono::Duration::seconds(30));
        assert_eq!(
            view["cluster"]["deployments"]["shop/dev"]["revision"],
            "abc"
        );
        let vms = &view["workers"][0]["vms"];
        // db: missing since it became desired; web: failed since the change.
        assert_eq!(vms[0]["key"], "db");
        assert_eq!(vms[0]["state_age_s"], 120.0);
        assert_eq!(vms[1]["state"], "failed");
        assert_eq!(vms[1]["state_age_s"], 30.0);
    }
}
