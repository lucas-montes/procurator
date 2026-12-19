//! What the proxy forwarded to one VM, per path.

use std::collections::BTreeMap;

/// Paths counted per VM; later new paths count under [`OTHER`].
const MAX_PATHS: usize = 64;
/// Longest path kept.
const MAX_PATH_LEN: usize = 128;
/// Where paths past [`MAX_PATHS`] count.
const OTHER: &str = "other";
/// Upper bounds of the latency histogram, in ms; one more bucket counts
/// anything longer. The wire carries counts in this order
/// (`EndpointStats.latencyBuckets`).
pub const LATENCY_BOUNDS_MS: [u64; 13] =
    [1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10_000];

/// One path's counters, cumulative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EndpointStats {
    requests: u64,
    /// 4xx.
    client_errors: u64,
    /// 5xx, and requests the upstream never answered.
    server_errors: u64,
    latency_ms_sum: u64,
    latency_ms_max: u64,
    /// Count per bound of [`LATENCY_BOUNDS_MS`], then past the last.
    buckets: [u64; LATENCY_BOUNDS_MS.len() + 1],
}

impl EndpointStats {
    pub fn record(&mut self, status: u16, latency_ms: u64) {
        self.requests += 1;
        match status {
            400..=499 => self.client_errors += 1,
            500..=599 => self.server_errors += 1,
            _ => {}
        }
        self.latency_ms_sum = self.latency_ms_sum.saturating_add(latency_ms);
        self.latency_ms_max = self.latency_ms_max.max(latency_ms);
        let bucket = LATENCY_BOUNDS_MS
            .iter()
            .position(|bound| latency_ms <= *bound)
            .unwrap_or(LATENCY_BOUNDS_MS.len());
        self.buckets[bucket] += 1;
    }

    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requests
    }

    #[must_use]
    pub fn client_errors(&self) -> u64 {
        self.client_errors
    }

    #[must_use]
    pub fn server_errors(&self) -> u64 {
        self.server_errors
    }

    #[must_use]
    pub fn latency_ms_sum(&self) -> u64 {
        self.latency_ms_sum
    }

    #[must_use]
    pub fn latency_ms_max(&self) -> u64 {
        self.latency_ms_max
    }

    /// Count per latency bucket ([`LATENCY_BOUNDS_MS`]).
    #[must_use]
    pub fn buckets(&self) -> &[u64] {
        &self.buckets
    }
}

/// Counters per path for one VM.
#[derive(Debug, Default)]
pub struct RequestCounters {
    paths: BTreeMap<String, EndpointStats>,
}

impl RequestCounters {
    /// Counts one request to `path` (its query is dropped).
    pub fn record(&mut self, path: &str, status: u16, latency_ms: u64) {
        let path = path.split('?').next().unwrap_or_default();
        let path = match path.char_indices().nth(MAX_PATH_LEN) {
            Some((end, _)) => &path[..end],
            None => path,
        };
        let key = if self.paths.contains_key(path) || self.paths.len() < MAX_PATHS {
            path
        } else {
            OTHER
        };
        match self.paths.get_mut(key) {
            Some(counters) => counters.record(status, latency_ms),
            None => self
                .paths
                .entry(key.to_owned())
                .or_default()
                .record(status, latency_ms),
        }
    }

    /// Each path with its counters, in path order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &EndpointStats)> {
        self.paths
            .iter()
            .map(|(path, stats)| (path.as_str(), stats))
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_PATHS, RequestCounters};

    #[test]
    fn counts_per_path_without_the_query() {
        let mut counters = RequestCounters::default();
        counters.record("/health?x=1", 200, 3);
        counters.record("/health", 503, 9);
        counters.record("/orders", 404, 1);
        let seen: Vec<_> = counters
            .iter()
            .map(|(path, s)| {
                (
                    path,
                    s.requests(),
                    s.client_errors(),
                    s.server_errors(),
                    s.latency_ms_sum(),
                    s.latency_ms_max(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [("/health", 2, 0, 1, 12, 9), ("/orders", 1, 1, 0, 1, 1)]
        );
    }

    #[test]
    fn paths_past_the_cap_count_as_other() {
        let mut counters = RequestCounters::default();
        for n in 0..=MAX_PATHS {
            counters.record(&format!("/p{n}"), 200, 1);
        }
        counters.record("/p0", 200, 1);
        assert_eq!(counters.iter().count(), MAX_PATHS + 1);
        assert_eq!(
            counters
                .iter()
                .find(|(path, _)| *path == "other")
                .unwrap()
                .1
                .requests(),
            1
        );
        assert_eq!(
            counters
                .iter()
                .find(|(path, _)| *path == "/p0")
                .unwrap()
                .1
                .requests(),
            2
        );
    }
}
