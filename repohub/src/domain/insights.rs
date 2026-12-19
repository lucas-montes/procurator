//! The project's delivery and reliability numbers (DORA and adjacent),
//! computed from what the CI and the control plane recorded. Pure: the web
//! layer gathers the inputs.
//!
//! A deploy failed (spec `context/specs/observability-ui.md`, settled
//! 2026-12-01) when, before the next deploy and within `failure_window_secs`:
//! - a VM failed (`vm_failed`) or a service turned unhealthy
//!   (`service_unhealthy`, its health checks failing);
//! - the proxy's 5xx share passed `error_rate_threshold`;
//! - or, for the active deploy, a VM it wants is still pending after
//!   `missing_grace_secs`;
//! - or it deployed a commit an earlier deploy had already replaced
//!   (a rollback).
//!
//! It is restored at the first recovery (`vm_recovered`,
//! `service_healthy`) of what failed.

/// Thresholds for what counts as a failed deploy; from repohub's TOML.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsightsConfig {
    missing_grace_secs: i64,
    failure_window_secs: i64,
    /// 5xx / requests, 0..1.
    error_rate_threshold: f64,
}

impl InsightsConfig {
    #[must_use]
    pub fn new(
        missing_grace_secs: i64,
        failure_window_secs: i64,
        error_rate_threshold: f64,
    ) -> Self {
        Self {
            missing_grace_secs,
            failure_window_secs,
            error_rate_threshold,
        }
    }
}

/// A generation the control plane published from one of the project's runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deploy {
    at: i64,
    run: i64,
    commit: String,
}

impl Deploy {
    #[must_use]
    pub fn new(at: i64, run: i64, commit: String) -> Self {
        Self { at, run, commit }
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }
}

/// A change the control plane saw on one of the project's VMs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incident {
    at: i64,
    /// `vm_started`, `vm_failed`, `vm_recovered`, `service_unhealthy`, `service_healthy`…
    kind: String,
    vm: String,
}

impl Incident {
    #[must_use]
    pub fn new(at: i64, kind: String, vm: String) -> Self {
        Self { at, kind, vm }
    }

    fn fails(&self) -> bool {
        matches!(self.kind.as_str(), "vm_failed" | "service_unhealthy")
    }

    fn recovers(&self) -> bool {
        matches!(self.kind.as_str(), "vm_recovered" | "service_healthy")
    }

    fn runs(&self) -> bool {
        matches!(self.kind.as_str(), "vm_started" | "vm_recovered")
    }
}

/// A VM's proxied requests at one point, cumulative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestSample {
    at: i64,
    requests: u64,
    server_errors: u64,
}

impl RequestSample {
    #[must_use]
    pub fn new(at: i64, requests: u64, server_errors: u64) -> Self {
        Self {
            at,
            requests,
            server_errors,
        }
    }
}

/// One run of the CI, as insights need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunTiming {
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    passed: bool,
    /// Checks taken from the cache and checks built.
    cached: u32,
    built: u32,
}

impl RunTiming {
    #[must_use]
    pub fn new(
        created_at: i64,
        started_at: Option<i64>,
        finished_at: Option<i64>,
        passed: bool,
        cached: u32,
        built: u32,
    ) -> Self {
        Self {
            created_at,
            started_at,
            finished_at,
            passed,
            cached,
            built,
        }
    }
}

/// Everything insights read.
#[derive(Debug, Clone, Default)]
pub struct InsightsInput {
    /// Oldest first.
    deploys: Vec<Deploy>,
    /// Oldest first.
    incidents: Vec<Incident>,
    /// Per VM, oldest first.
    requests: Vec<(String, Vec<RequestSample>)>,
    /// The run that created each deploy, by run id: when it was pushed.
    pushed: Vec<(i64, i64)>,
    runs: Vec<RunTiming>,
    /// VMs the active deploy wants that are still pending.
    pending: u32,
    now: i64,
}

impl InsightsInput {
    #[must_use]
    pub fn new(now: i64) -> Self {
        Self {
            now,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_deploys(mut self, mut deploys: Vec<Deploy>) -> Self {
        deploys.sort_by_key(|d| d.at);
        self.deploys = deploys;
        self
    }

    #[must_use]
    pub fn with_incidents(mut self, mut incidents: Vec<Incident>) -> Self {
        incidents.sort_by_key(|i| i.at);
        self.incidents = incidents;
        self
    }

    #[must_use]
    pub fn with_requests(mut self, requests: Vec<(String, Vec<RequestSample>)>) -> Self {
        self.requests = requests;
        self
    }

    /// (run id, pushed at) for the runs that deployed.
    #[must_use]
    pub fn with_pushes(mut self, pushed: Vec<(i64, i64)>) -> Self {
        self.pushed = pushed;
        self
    }

    #[must_use]
    pub fn with_runs(mut self, runs: Vec<RunTiming>) -> Self {
        self.runs = runs;
        self
    }

    #[must_use]
    pub fn with_pending(mut self, pending: u32) -> Self {
        self.pending = pending;
        self
    }
}

/// The computed numbers. Durations in seconds; `None` when nothing to
/// measure.
#[derive(Debug, Clone, PartialEq)]
pub struct Insights {
    /// Deploys per week over the last 28 days.
    deploys_per_week: f64,
    /// Median push → deploy published.
    lead_time_to_deploy: Option<i64>,
    /// Median push → its VMs running.
    lead_time_to_running: Option<i64>,
    /// Failed deploys / deploys, 0..1.
    change_failure_rate: Option<f64>,
    failed_deploys: u32,
    deploys: u32,
    /// Median failure → recovery.
    time_to_restore: Option<i64>,
    /// Failures not recovered yet.
    open_failures: u32,
    /// Passed runs / finished runs, 0..1.
    run_success_rate: Option<f64>,
    median_run: Option<i64>,
    median_queue: Option<i64>,
    /// Cached checks / checks, 0..1.
    cached_ratio: Option<f64>,
    /// VM failures, and VMs that failed 3 times within an hour.
    vm_failures: u32,
    crash_looping: Vec<String>,
}

/// The median of `values` (sorted in place).
fn median(values: &mut [i64]) -> Option<i64> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

#[allow(clippy::cast_precision_loss)] // counts far below 2^52
fn ratio(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| part as f64 / whole as f64)
}

/// Seconds in 28 days.
const FOUR_WEEKS: i64 = 28 * 86_400;
/// Seconds in an hour.
const HOUR: i64 = 3600;
/// Failures within an hour that make a crash loop.
const CRASH_LOOP: usize = 3;

impl Insights {
    /// Computes everything from `input` with `config`'s thresholds.
    #[must_use]
    pub fn compute(input: &InsightsInput, config: &InsightsConfig) -> Self {
        let recent = input
            .deploys
            .iter()
            .filter(|d| d.at >= input.now - FOUR_WEEKS)
            .count();
        #[allow(clippy::cast_precision_loss)]
        let deploys_per_week = recent as f64 / 4.0;

        let mut to_deploy = Vec::new();
        let mut to_running = Vec::new();
        let mut failed = 0;
        for (index, deploy) in input.deploys.iter().enumerate() {
            let next = input.deploys.get(index + 1).map_or(i64::MAX, |n| n.at);
            let window_end = next.min(deploy.at.saturating_add(config.failure_window_secs));
            if let Some((_, pushed)) = input.pushed.iter().find(|(run, _)| *run == deploy.run) {
                to_deploy.push(deploy.at - pushed);
                if let Some(running) = input
                    .incidents
                    .iter()
                    .find(|i| i.runs() && i.at >= deploy.at && i.at < next)
                {
                    to_running.push(running.at - pushed);
                }
            }
            if deploy_failed(input, config, index, window_end) {
                failed += 1;
            }
        }

        let mut restore = Vec::new();
        let mut open_failures = 0;
        for (index, failure) in input
            .incidents
            .iter()
            .enumerate()
            .filter(|(_, i)| i.fails())
        {
            match input.incidents[index + 1..]
                .iter()
                .find(|later| later.recovers() && later.vm == failure.vm)
            {
                Some(recovery) => restore.push(recovery.at - failure.at),
                None => open_failures += 1,
            }
        }

        let finished: Vec<&RunTiming> = input
            .runs
            .iter()
            .filter(|r| r.finished_at.is_some())
            .collect();
        let passed = finished.iter().filter(|r| r.passed).count();
        let mut durations: Vec<i64> = finished
            .iter()
            .filter_map(|r| Some(r.finished_at? - r.started_at?))
            .collect();
        let mut queues: Vec<i64> = input
            .runs
            .iter()
            .filter_map(|r| Some(r.started_at? - r.created_at))
            .collect();
        let cached: u64 = input.runs.iter().map(|r| u64::from(r.cached)).sum();
        let checks: u64 = input
            .runs
            .iter()
            .map(|r| u64::from(r.cached) + u64::from(r.built))
            .sum();

        let failures: Vec<&Incident> = input
            .incidents
            .iter()
            .filter(|i| i.kind == "vm_failed")
            .collect();
        let mut crash_looping: Vec<String> = Vec::new();
        for failure in &failures {
            let within = failures
                .iter()
                .filter(|f| f.vm == failure.vm && f.at >= failure.at && f.at < failure.at + HOUR)
                .count();
            if within >= CRASH_LOOP && !crash_looping.contains(&failure.vm) {
                crash_looping.push(failure.vm.clone());
            }
        }

        let deploys = u32::try_from(input.deploys.len()).unwrap_or(u32::MAX);
        Self {
            deploys_per_week,
            lead_time_to_deploy: median(&mut to_deploy),
            lead_time_to_running: median(&mut to_running),
            change_failure_rate: ratio(u64::from(failed), u64::from(deploys)),
            failed_deploys: failed,
            deploys,
            time_to_restore: median(&mut restore),
            open_failures,
            run_success_rate: ratio(
                u64::try_from(passed).unwrap_or(0),
                u64::try_from(finished.len()).unwrap_or(0),
            ),
            median_run: median(&mut durations),
            median_queue: median(&mut queues),
            cached_ratio: ratio(cached, checks),
            vm_failures: u32::try_from(failures.len()).unwrap_or(u32::MAX),
            crash_looping,
        }
    }

    #[must_use]
    pub fn deploys_per_week(&self) -> f64 {
        self.deploys_per_week
    }

    #[must_use]
    pub fn lead_time_to_deploy(&self) -> Option<i64> {
        self.lead_time_to_deploy
    }

    #[must_use]
    pub fn lead_time_to_running(&self) -> Option<i64> {
        self.lead_time_to_running
    }

    #[must_use]
    pub fn change_failure_rate(&self) -> Option<f64> {
        self.change_failure_rate
    }

    #[must_use]
    pub fn failed_deploys(&self) -> u32 {
        self.failed_deploys
    }

    #[must_use]
    pub fn deploys(&self) -> u32 {
        self.deploys
    }

    #[must_use]
    pub fn time_to_restore(&self) -> Option<i64> {
        self.time_to_restore
    }

    #[must_use]
    pub fn open_failures(&self) -> u32 {
        self.open_failures
    }

    #[must_use]
    pub fn run_success_rate(&self) -> Option<f64> {
        self.run_success_rate
    }

    #[must_use]
    pub fn median_run(&self) -> Option<i64> {
        self.median_run
    }

    #[must_use]
    pub fn median_queue(&self) -> Option<i64> {
        self.median_queue
    }

    #[must_use]
    pub fn cached_ratio(&self) -> Option<f64> {
        self.cached_ratio
    }

    #[must_use]
    pub fn vm_failures(&self) -> u32 {
        self.vm_failures
    }

    #[must_use]
    pub fn crash_looping(&self) -> &[String] {
        &self.crash_looping
    }
}

/// Whether deploy `index` failed by `window_end`.
fn deploy_failed(
    input: &InsightsInput,
    config: &InsightsConfig,
    index: usize,
    window_end: i64,
) -> bool {
    let deploy = &input.deploys[index];
    let failed_event = input
        .incidents
        .iter()
        .any(|i| i.fails() && i.at >= deploy.at && i.at < window_end);
    // A rollback: the commit was deployed before and replaced since.
    let rollback = index > 0
        && input.deploys[index - 1].commit != deploy.commit
        && input.deploys[..index - 1]
            .iter()
            .any(|earlier| earlier.commit == deploy.commit);
    let active = index + 1 == input.deploys.len();
    let missing = active && input.pending > 0 && input.now - deploy.at > config.missing_grace_secs;
    let errors = input.requests.iter().any(|(_, samples)| {
        let inside: Vec<&RequestSample> = samples
            .iter()
            .filter(|s| s.at >= deploy.at && s.at < window_end)
            .collect();
        let (Some(first), Some(last)) = (inside.first(), inside.last()) else {
            return false;
        };
        let requests = last.requests.saturating_sub(first.requests);
        let errors = last.server_errors.saturating_sub(first.server_errors);
        ratio(errors, requests).is_some_and(|rate| rate > config.error_rate_threshold)
    });
    failed_event || rollback || missing || errors
}

#[cfg(test)]
mod tests {
    use super::{
        Deploy, Incident, Insights, InsightsConfig, InsightsInput, RequestSample, RunTiming,
    };

    fn config() -> InsightsConfig {
        InsightsConfig::new(300, 3600, 0.05)
    }

    fn deploy(at: i64, run: i64, commit: &str) -> Deploy {
        Deploy::new(at, run, commit.to_owned())
    }

    fn incident(at: i64, kind: &str) -> Incident {
        Incident::new(at, kind.to_owned(), String::from("all"))
    }

    #[test]
    fn dora_from_deploys_and_incidents() {
        let now = 100_000;
        let input = InsightsInput::new(now)
            .with_deploys(vec![
                deploy(10_000, 1, "a"),
                deploy(20_000, 2, "b"),
                deploy(30_000, 3, "a"),
            ])
            .with_pushes(vec![(1, 9_900), (2, 19_800), (3, 29_950)])
            .with_incidents(vec![
                incident(10_030, "vm_started"),
                incident(20_100, "vm_started"),
                incident(20_500, "service_unhealthy"),
                incident(20_800, "service_healthy"),
                incident(30_020, "vm_started"),
            ]);
        let insights = Insights::compute(&input, &config());
        assert_eq!(insights.deploys(), 3);
        // Deploy 2 had a failing check; deploy 3 rolled back to "a".
        assert_eq!(insights.failed_deploys(), 2);
        assert_eq!(insights.lead_time_to_deploy(), Some(100));
        assert_eq!(insights.lead_time_to_running(), Some(130));
        assert_eq!(insights.time_to_restore(), Some(300));
        assert_eq!(insights.open_failures(), 0);
        assert!((insights.deploys_per_week() - 0.75).abs() < 1e-9);
    }

    #[test]
    fn missing_vms_and_error_rates_fail_a_deploy() {
        let input = InsightsInput::new(10_000)
            .with_deploys(vec![deploy(1_000, 1, "a")])
            .with_pending(1);
        assert_eq!(Insights::compute(&input, &config()).failed_deploys(), 1);

        let input = InsightsInput::new(10_000)
            .with_deploys(vec![deploy(1_000, 1, "a")])
            .with_requests(vec![(
                String::from("all"),
                vec![
                    RequestSample::new(1_100, 0, 0),
                    RequestSample::new(1_200, 100, 10),
                ],
            )]);
        assert_eq!(Insights::compute(&input, &config()).failed_deploys(), 1);
    }

    #[test]
    fn ci_efficiency_and_crash_loops() {
        let input = InsightsInput::new(10_000)
            .with_runs(vec![
                RunTiming::new(0, Some(10), Some(70), true, 3, 1),
                RunTiming::new(100, Some(130), Some(150), false, 0, 4),
            ])
            .with_incidents(vec![
                incident(1_000, "vm_failed"),
                incident(1_500, "vm_failed"),
                incident(2_000, "vm_failed"),
            ]);
        let insights = Insights::compute(&input, &config());
        assert_eq!(insights.run_success_rate(), Some(0.5));
        assert_eq!(insights.median_run(), Some(60));
        assert_eq!(insights.median_queue(), Some(30));
        assert_eq!(insights.cached_ratio(), Some(3.0 / 8.0));
        assert_eq!(insights.vm_failures(), 3);
        assert_eq!(insights.crash_looping(), ["all"]);
        assert_eq!(insights.open_failures(), 3);
    }
}
