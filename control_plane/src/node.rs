//! Control-plane node: channel loop over a pure in-memory state machine.
//!
//! [`NodeState`] owns the declared registry, the assignment store, the
//! active generation metadata, and the last heartbeat report per worker. It
//! is directly unit-testable; [`Node`] only pumps channel messages through it
//! and always replies exactly once, so Cap'n Proto callers (T04) never hang.

use std::{
    collections::HashMap,
    fmt::{Display, Formatter},
    net::SocketAddr,
    time::Duration,
};

use tokio::{
    sync::mpsc::Receiver,
    time::{MissedTickBehavior, interval},
};

use crate::metrics::{HealthSample, Recorder, VmSample};
use crate::{
    dto::{
        ClusterSnapshot, NodeError, NodeEvent, NodeMessage, NodeReply, ObservedReport,
        WorkerStatusView,
    },
    registry::{
        DeclaredWorker, InMemoryWorkerRegistry, ObservedState, WorkerId, WorkerRegistry as _,
    },
    scheduler::explicit_map,
    store::{
        AssignmentStore as _, DesiredEntry, Generation, InMemoryAssignmentStore, VmKey,
        WorkerAssignment,
    },
};

/// Active desired-state metadata (commit plus intent it was evaluated from).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveState {
    generation: Generation,
    commit: String,
    intent_hash: String,
}

/// What the last in-process deploy came from: its repo and CI run.
/// Why: one repo owns the desired state, and a run never deploys over a
/// newer one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Deployed {
    repo: String,
    run: i64,
}

/// Pure in-memory control-plane state: publish/assignment/heartbeat/status.
#[derive(Debug)]
struct NodeState {
    registry: InMemoryWorkerRegistry,
    store: InMemoryAssignmentStore,
    active: Option<ActiveState>,
    reports: HashMap<WorkerId, ObservedReport>,
    deployed: Option<Deployed>,
    /// Schema 3: what each worker last registered and reported, as the
    /// messages it sent, read again by the reconciler (T09).
    runtime: HashMap<WorkerId, Runtime>,
}

/// One worker's last `register` and `heartbeat` messages (schema 3).
#[derive(Debug, Default)]
struct Runtime {
    registration: Option<Vec<u8>>,
    heartbeat: Option<Vec<u8>>,
}

impl NodeState {
    /// Builds the state from pre-validated inventory
    /// (`Config::declared_workers`, T02). Duplicate ids cannot occur from
    /// that path; defensively, first declaration wins here.
    #[must_use]
    fn new(declared: Vec<DeclaredWorker>) -> Self {
        let mut registry = InMemoryWorkerRegistry::new();
        for worker in declared {
            let _ = registry.declare(worker);
        }
        Self {
            registry,
            store: InMemoryAssignmentStore::new(),
            active: None,
            reports: HashMap::new(),
            deployed: None,
            runtime: HashMap::new(),
        }
    }

    /// Validates and stores a new desired generation, replacing the full
    /// explicit assignment.
    ///
    /// # Errors
    ///
    /// Returns `NodeError::EmptyCommit` for blank commits,
    /// `NodeError::StaleGeneration` when `generation` is not newer than the
    /// active one, or `NodeError::Schedule` for undeclared targets. Nothing
    /// is stored on any error.
    fn publish(
        &mut self,
        commit: &str,
        generation: Generation,
        intent_hash: &str,
        entries: Vec<DesiredEntry>,
    ) -> Result<Generation, NodeError> {
        if commit.trim().is_empty() {
            return Err(NodeError::EmptyCommit);
        }
        if let Some(active) = &self.active
            && !generation.is_newer_than(active.generation.value())
        {
            return Err(NodeError::StaleGeneration {
                proposed: generation,
                active: active.generation,
            });
        }
        // Fail fast on undeclared targets before persisting anything.
        let known = self.registry.known_workers();
        let grouped = explicit_map(entries, &known).map_err(NodeError::Schedule)?;
        // Persist through the store so polls share its canonical grouping;
        // flattening is deterministic (sorted workers from the registry,
        // sorted entries from the scheduler) and preserves spec payloads.
        let mut groups: Vec<(WorkerId, Vec<DesiredEntry>)> = grouped.into_iter().collect();
        groups.sort_by(|(left, _), (right, _)| left.as_str().cmp(right.as_str()));
        let ordered: Vec<DesiredEntry> = groups
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .collect();
        let count = u64::try_from(ordered.len()).unwrap_or(u64::MAX);
        self.store.publish(generation, ordered);
        self.active = Some(ActiveState {
            generation,
            commit: commit.to_string(),
            intent_hash: intent_hash.to_string(),
        });
        tracing::info!(
            log.schema = 1_u64,
            log.event = "change",
            change = "generation",
            generation = generation.value(),
            commit,
            count,
            "change"
        );
        Ok(generation)
    }

    /// Publishes `entries` as the next generation, unless `intent_hash` is
    /// already the active intent: then nothing changes and the active
    /// generation is returned.
    /// Why: a retried deploy, or a second run of the same commit, must not
    /// churn the workers.
    ///
    /// # Errors
    ///
    /// As [`Self::publish`].
    ///
    /// Why: one repo owns the desired state, so a deploy from another repo is
    /// refused. A run older than the last deployed one is superseded and
    /// changes nothing.
    ///
    /// # Errors
    ///
    /// [`NodeError::OtherRepo`] for a second repo, and as [`Self::publish`].
    fn deploy(
        &mut self,
        repo: &str,
        run: i64,
        commit: &str,
        intent_hash: &str,
        entries: Vec<DesiredEntry>,
    ) -> Result<Generation, NodeError> {
        if let Some(owner) = &self.deployed {
            if owner.repo != repo {
                return Err(NodeError::OtherRepo {
                    owner: owner.repo.clone(),
                });
            }
            if run < owner.run
                && let Some(active) = &self.active
            {
                tracing::info!(
                    run,
                    deployed_run = owner.run,
                    "deploy superseded by a newer run"
                );
                return Ok(active.generation);
            }
        }
        let active = self.active.as_ref();
        if let Some(active) = active
            && active.intent_hash == intent_hash
        {
            let generation = active.generation;
            self.deployed = Some(Deployed {
                repo: repo.to_string(),
                run,
            });
            return Ok(generation);
        }
        let next = active.map_or(0, |active| active.generation.value());
        let generation = self.publish(
            commit,
            Generation::new(next.saturating_add(1)),
            intent_hash,
            entries,
        )?;
        self.deployed = Some(Deployed {
            repo: repo.to_string(),
            run,
        });
        Ok(generation)
    }

    /// Returns the assignment slice for `worker` (empty, never an error,
    /// when unknown, unpublished, or up-to-date).
    #[must_use]
    fn assignment(&self, worker: &WorkerId, last_seen_generation: u64) -> WorkerAssignment {
        self.store.assignment_for(worker, last_seen_generation)
    }

    /// Merges one heartbeat report. Reports from undeclared workers are
    /// ignored: declaration is Nix-driven and deterministic.
    fn observe(&mut self, report: ObservedReport) {
        if !self.registry.is_known(report.worker_id()) {
            return;
        }
        let running = u32::try_from(report.running().len()).unwrap_or(u32::MAX);
        self.registry.record_heartbeat(
            report.worker_id(),
            ObservedState::new(report.observed_generation(), report.is_healthy(), running),
        );
        self.reports.insert(report.worker_id().clone(), report);
    }

    /// Replaces the declared inventory after a config reload. Assignments of
    /// dropped workers are not touched; only the registry changes.
    fn redeclare(&mut self, workers: Vec<DeclaredWorker>) {
        for id in self.registry.redeclare(workers) {
            tracing::warn!(worker = %id, "worker removed from the config; its assignments are kept");
        }
    }

    /// Refuses workers outside the declared inventory.
    fn known(&self, worker: &WorkerId) -> Result<(), NodeError> {
        if self.registry.is_known(worker) {
            Ok(())
        } else {
            Err(NodeError::UnknownWorker(worker.clone()))
        }
    }

    /// Returns one worker's status view, or `None` when undeclared.
    #[must_use]
    fn worker_snapshot(&self, worker: &WorkerId) -> Option<WorkerStatusView> {
        self.view_for(worker)
    }

    /// Returns the cluster-wide status snapshot in declared (sorted) order.
    #[must_use]
    fn cluster_snapshot(&self) -> ClusterSnapshot {
        let mut workers: Vec<WorkerStatusView> = Vec::new();
        let mut up_to_date: u32 = 0;
        for id in self.registry.known_workers() {
            if let Some(view) = self.view_for(&id) {
                if view.is_up_to_date() {
                    up_to_date = up_to_date.saturating_add(1);
                }
                workers.push(view);
            }
        }
        let total = u32::try_from(workers.len()).unwrap_or(u32::MAX);
        let (generation, commit, intent_hash) =
            self.active
                .as_ref()
                .map_or((None, String::new(), String::new()), |active| {
                    (
                        Some(active.generation),
                        active.commit.clone(),
                        active.intent_hash.clone(),
                    )
                });
        let origin = self
            .deployed
            .as_ref()
            .map(|deployed| (deployed.repo.clone(), deployed.run));
        ClusterSnapshot::new(generation, commit, intent_hash, total, up_to_date, workers)
            .with_origin(origin)
    }

    /// The active generation's number, if any.
    fn active_generation(&self) -> Option<u64> {
        self.active.as_ref().map(|active| active.generation.value())
    }

    /// Writes the `cluster` and per-worker `desired` state lines (see
    /// `context/specs/log-events.md`).
    fn log_state(&self) {
        let known = self.registry.known_workers();
        let (generation, commit) = self.active.as_ref().map_or((0, ""), |active| {
            (active.generation.value(), active.commit.as_str())
        });
        // The repo and CI run that deployed it; "" and 0 when none did.
        let (repo, run) = self
            .deployed
            .as_ref()
            .map_or(("", 0), |deployed| (deployed.repo.as_str(), deployed.run));
        tracing::info!(
            log.schema = 1_u64,
            log.event = "state",
            scope = "cluster",
            generation,
            commit,
            repo,
            run,
            count = u64::try_from(known.len()).unwrap_or(u64::MAX),
            "state"
        );
        for worker in &known {
            let assignment = self.store.assignment_for(worker, 0);
            tracing::info!(
                log.schema = 1_u64,
                log.event = "state",
                scope = "desired",
                worker = worker.as_str(),
                vms = %JoinedKeys(assignment.vms()),
                count = u64::try_from(assignment.vms().len()).unwrap_or(u64::MAX),
                "state"
            );
        }
    }

    fn view_for(&self, worker: &WorkerId) -> Option<WorkerStatusView> {
        let snapshot = self.registry.snapshot(worker)?;
        // Desired slice as the worker itself would poll it. Generations
        // start at 1 (0 is never newer than anything in store poll
        // semantics), so `last_seen = 0` always yields the full slice.
        let desired: Vec<VmKey> = self.store.assignment_for(worker, 0).into_keys();
        let reported = self.reports.get(worker).cloned();
        let up_to_date = match (&self.active, &reported) {
            (Some(active), Some(report)) => {
                report.observed_generation() == active.generation.value()
                    && same_keys(report.running(), &desired)
            }
            (Some(_), None) | (None, _) => false,
        };
        Some(WorkerStatusView::new(
            worker.clone(),
            snapshot.declared().labels().to_vec(),
            snapshot.declared().addr_hint().map(str::to_string),
            desired,
            reported,
            up_to_date,
        ))
    }
}

/// Comma-separated VM keys, written without an intermediate `String`.
struct JoinedKeys<'a>(&'a [crate::store::AssignedVm]);

impl Display for JoinedKeys<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        for (index, vm) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            f.write_str(vm.key().as_str())?;
        }
        Ok(())
    }
}

/// Order-insensitive key-set equality for drift comparison.
fn same_keys(left: &[VmKey], right: &[VmKey]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut left: Vec<&str> = left.iter().map(VmKey::as_str).collect();
    let mut right: Vec<&str> = right.iter().map(VmKey::as_str).collect();
    left.sort_unstable();
    right.sort_unstable();
    left == right
}

/// Channel loop draining server requests into [`NodeState`].
pub struct Node {
    /// Channel to receive messages from the server
    receiver: Receiver<NodeMessage>,
    peers_addr: Vec<SocketAddr>,
    state: NodeState,
    /// Period of the state lines written even when nothing changes, so a
    /// log reader can rebuild the state from a short window.
    state_log_interval: Duration,
    /// The metrics module, when the config has `[metrics]`.
    recorder: Option<Recorder>,
}

impl Node {
    /// Creates a node over `receiver`, pre-seeded with validated
    /// inventory (`Config::declared_workers`, T02).
    #[must_use]
    pub fn new(
        receiver: Receiver<NodeMessage>,
        peers_addr: Vec<SocketAddr>,
        declared: Vec<DeclaredWorker>,
    ) -> Self {
        Node {
            receiver,
            peers_addr,
            state: NodeState::new(declared),
            state_log_interval: Duration::from_secs(10),
            recorder: None,
        }
    }

    /// Overrides the period of the state lines (default 10 s).
    #[must_use]
    pub fn with_state_log_interval(mut self, period: Duration) -> Self {
        self.state_log_interval = period;
        self
    }

    /// Hands heartbeats, generations and VM events to the metrics module.
    #[must_use]
    pub fn with_recorder(mut self, recorder: Recorder) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Main loop that processes messages from the server and sends command to the workers and orchestrates tasks
    pub async fn run(mut self) {
        tracing::info!(peers=?self.peers_addr, "Node started with peers");
        let mut ticker = interval(self.state_log_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                received = self.receiver.recv() => {
                    let Some(message) = received else { break };
                    let mut published = false;
                    message.answer(|event| {
                        let reply = self.handle(event);
                        published = matches!(reply, Ok(NodeReply::Published(_)));
                        reply
                    });
                    if published {
                        self.state.log_state();
                    }
                }
                _ = ticker.tick() => self.state.log_state(),
            }
        }
    }

    fn handle(&mut self, event: NodeEvent) -> Result<NodeReply, NodeError> {
        match event {
            NodeEvent::PublishState {
                commit,
                generation,
                intent_hash,
                entries,
            } => {
                let before = self.state.active_generation();
                let published = self
                    .state
                    .publish(&commit, generation, &intent_hash, entries)?;
                if before != Some(published.value())
                    && let Some(recorder) = &self.recorder
                {
                    recorder.generation(published.value(), None, None, &commit, &intent_hash);
                }
                Ok(NodeReply::Published(published))
            }
            NodeEvent::Deploy {
                repo,
                run,
                commit,
                intent_hash,
                entries,
            } => {
                let before = self.state.active_generation();
                let published = self
                    .state
                    .deploy(&repo, run, &commit, &intent_hash, entries)?;
                if before != Some(published.value())
                    && let Some(recorder) = &self.recorder
                {
                    recorder.generation(
                        published.value(),
                        Some(&repo),
                        Some(run),
                        &commit,
                        &intent_hash,
                    );
                }
                Ok(NodeReply::Published(published))
            }
            NodeEvent::GetAssignment {
                worker_id,
                last_seen_generation,
            } => Ok(NodeReply::Assignment(
                self.state.assignment(&worker_id, last_seen_generation),
            )),
            NodeEvent::PushData { report } => {
                if let Some(recorder) = &self.recorder {
                    self.record(recorder, &report);
                }
                self.state.observe(report);
                Ok(NodeReply::Observed)
            }
            NodeEvent::GetClusterStatus => Ok(NodeReply::Cluster(self.state.cluster_snapshot())),
            NodeEvent::GetWorker { worker_id } => {
                Ok(NodeReply::Worker(self.state.worker_snapshot(&worker_id)))
            }
            NodeEvent::Register {
                worker_id,
                registration,
            } => {
                self.state.known(&worker_id)?;
                self.state
                    .runtime
                    .entry(worker_id)
                    .or_default()
                    .registration = Some(registration);
                Ok(NodeReply::Reported)
            }
            NodeEvent::Heartbeat {
                worker_id,
                heartbeat,
            } => {
                self.state.known(&worker_id)?;
                self.state.runtime.entry(worker_id).or_default().heartbeat = Some(heartbeat);
                Ok(NodeReply::Reported)
            }
            NodeEvent::Redeclare { workers } => {
                self.state.redeclare(workers);
                Ok(NodeReply::Declared)
            }
        }
    }

    /// Hands a heartbeat to the metrics module, with an event for each VM
    /// whose status changed since the worker's previous heartbeat.
    fn record(&self, recorder: &Recorder, report: &ObservedReport) {
        let worker = report.worker_id().as_str();
        let generation = self.state.active_generation();
        let previous = self.state.reports.get(report.worker_id());
        if previous.is_none() {
            recorder.event("worker_seen", worker, None, generation, None);
        }
        let was = |key: &str| {
            previous.and_then(|p| {
                p.vms()
                    .iter()
                    .find(|vm| vm.key() == key)
                    .map(VmSample::status)
            })
        };
        for vm in report.vms() {
            let kind = match (was(vm.key()), vm.status()) {
                (None, "running") => Some("vm_started"),
                (Some("running") | None, "failed") => Some("vm_failed"),
                (Some(before), "running") if before != "running" => Some("vm_recovered"),
                _ => None,
            };
            if let Some(kind) = kind {
                recorder.event(kind, worker, Some(vm.key()), generation, None);
            }
            for health in vm.health() {
                let before = previous.and_then(|p| {
                    p.vms()
                        .iter()
                        .find(|old| old.key() == vm.key())
                        .and_then(|old| {
                            old.health()
                                .iter()
                                .find(|h| h.service() == health.service())
                        })
                        .map(HealthSample::status)
                });
                let kind = match (before, health.status()) {
                    (Some("failing"), "failing") => None,
                    (_, "failing") => Some("health_failing"),
                    (Some("failing"), "passing") => Some("health_recovered"),
                    _ => None,
                };
                if let Some(kind) = kind {
                    // The detail names the service: one VM runs several.
                    let detail = format!("{}: {}", health.service(), health.output());
                    recorder.event(kind, worker, Some(vm.key()), generation, Some(&detail));
                }
            }
        }
        if let Some(previous) = previous {
            for gone in previous
                .vms()
                .iter()
                .filter(|old| !report.vms().iter().any(|vm| vm.key() == old.key()))
            {
                recorder.event("vm_gone", worker, Some(gone.key()), generation, None);
            }
        }
        recorder.heartbeat(worker, report.host(), report.vms());
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::channel;

    use super::{Node, NodeState};
    use crate::{
        dto::{NodeError, NodeEvent, NodeReply, ObservedReport},
        registry::{DeclaredWorker, WorkerId},
        scheduler::ScheduleError,
        store::{DesiredEntry, Generation, VmKey},
    };

    fn worker_id(name: &str) -> WorkerId {
        WorkerId::new(name).expect("test worker id must be valid")
    }

    fn key(name: &str) -> VmKey {
        VmKey::new(name).expect("test vm key must be valid")
    }

    fn entry(vm: &str, worker: &str) -> DesiredEntry {
        DesiredEntry::new(key(vm), worker_id(worker))
    }

    fn declared(name: &str) -> DeclaredWorker {
        DeclaredWorker::new(worker_id(name))
    }

    fn state() -> NodeState {
        NodeState::new(vec![declared("w1"), declared("w2")])
    }

    fn publish(state: &mut NodeState) {
        state
            .publish(
                "abc",
                Generation::new(1),
                "intent-1",
                vec![entry("vm-a", "w1")],
            )
            .expect("test publish must succeed");
    }

    #[test]
    fn publish_assignment_roundtrip() {
        let mut state = state();
        publish(&mut state);

        let w1 = state.assignment(&worker_id("w1"), 0);
        assert_eq!(w1.generation(), Some(Generation::new(1)));
        assert_eq!(w1.into_keys(), vec![key("vm-a")]);

        let w2 = state.assignment(&worker_id("w2"), 0);
        assert_eq!(w2.generation(), Some(Generation::new(1)));
        assert!(w2.is_empty(), "{w2:?}");

        let ghost = state.assignment(&worker_id("ghost"), 0);
        assert_eq!(ghost.generation(), Some(Generation::new(1)));
        assert!(ghost.is_empty(), "{ghost:?}");
    }

    #[test]
    fn deploys_number_generations_and_skip_the_active_intent() {
        let mut state = state();
        let first = state.deploy("lucas/app", 1, "abc", "intent-1", vec![entry("vm-a", "w1")]);
        assert_eq!(first, Ok(Generation::new(1)));
        let again = state.deploy("lucas/app", 1, "abc", "intent-1", vec![entry("vm-b", "w1")]);
        assert_eq!(again, Ok(Generation::new(1)), "same intent: unchanged");
        assert_eq!(
            state.assignment(&worker_id("w1"), 0).into_keys(),
            vec![key("vm-a")]
        );

        let second = state.deploy("lucas/app", 2, "def", "intent-2", vec![entry("vm-b", "w2")]);
        assert_eq!(second, Ok(Generation::new(2)));
        assert!(
            state.assignment(&worker_id("w1"), 0).is_empty(),
            "{:?}",
            state.assignment(&worker_id("w1"), 0)
        );
        assert_eq!(
            state.assignment(&worker_id("w2"), 0).into_keys(),
            vec![key("vm-b")]
        );

        let ghost = state.deploy(
            "lucas/app",
            3,
            "ghi",
            "intent-3",
            vec![entry("vm-c", "ghost")],
        );
        assert!(matches!(ghost, Err(NodeError::Schedule(_))));
    }

    #[test]
    fn a_run_older_than_the_deployed_one_does_not_roll_back() {
        let mut state = state();
        let newer = state.deploy(
            "lucas/app",
            7,
            "new",
            "intent-new",
            vec![entry("vm-a", "w1")],
        );
        assert_eq!(newer, Ok(Generation::new(1)));

        // Run 5 finished late: it must not replace run 7's desired state.
        let late = state.deploy(
            "lucas/app",
            5,
            "old",
            "intent-old",
            vec![entry("vm-b", "w2")],
        );
        assert_eq!(
            late,
            Ok(Generation::new(1)),
            "superseded: nothing published"
        );
        assert_eq!(
            state.assignment(&worker_id("w1"), 0).into_keys(),
            vec![key("vm-a")]
        );

        let next = state.deploy(
            "lucas/app",
            8,
            "next",
            "intent-next",
            vec![entry("vm-b", "w2")],
        );
        assert_eq!(
            next,
            Ok(Generation::new(2)),
            "no generation was spent on run 5"
        );
    }

    #[test]
    fn one_repo_owns_the_control_plane() {
        let mut state = state();
        state
            .deploy("lucas/app", 1, "abc", "intent-1", vec![entry("vm-a", "w1")])
            .unwrap();
        let other = state.deploy(
            "lucas/other",
            2,
            "def",
            "intent-2",
            vec![entry("vm-b", "w2")],
        );
        assert_eq!(
            other,
            Err(NodeError::OtherRepo {
                owner: String::from("lucas/app")
            })
        );
        assert_eq!(
            state.assignment(&worker_id("w1"), 0).into_keys(),
            vec![key("vm-a")],
            "the owner's deployment is untouched"
        );
    }

    #[test]
    fn rejects_stale_generations_and_empty_commits() {
        let mut state = state();
        publish(&mut state);

        let err = state
            .publish(
                "def",
                Generation::new(1),
                "intent-2",
                vec![entry("vm-b", "w1")],
            )
            .expect_err("same generation must be stale");
        assert_eq!(
            err,
            NodeError::StaleGeneration {
                proposed: Generation::new(1),
                active: Generation::new(1),
            }
        );

        let err = state
            .publish(
                "   ",
                Generation::new(2),
                "intent-2",
                vec![entry("vm-b", "w1")],
            )
            .expect_err("blank commit must fail");
        assert_eq!(err, NodeError::EmptyCommit);

        // Failed publishes store nothing: w1 still sees only vm-a at g1.
        let w1 = state.assignment(&worker_id("w1"), 0);
        assert_eq!(w1.generation(), Some(Generation::new(1)));
        assert_eq!(w1.into_keys(), vec![key("vm-a")]);
    }

    #[test]
    fn rejects_undeclared_targets_without_storing() {
        let mut state = state();
        let err = state
            .publish(
                "abc",
                Generation::new(1),
                "intent-1",
                vec![entry("vm-a", "ghost")],
            )
            .expect_err("undeclared target must fail");
        assert_eq!(
            err,
            NodeError::Schedule(ScheduleError::UnknownWorker(worker_id("ghost")))
        );

        let snapshot = state.cluster_snapshot();
        assert_eq!(snapshot.generation(), None);
        assert!(!snapshot.is_converged() || snapshot.total_workers() == 2);
    }

    #[test]
    fn heartbeat_merge_and_convergence() {
        let mut state = state();
        publish(&mut state);

        state.observe(ObservedReport::new(
            worker_id("w1"),
            1,
            vec![key("vm-a")],
            true,
        ));
        // Heartbeats from undeclared workers are ignored.
        state.observe(ObservedReport::new(
            worker_id("ghost"),
            1,
            vec![key("vm-x")],
            true,
        ));

        let snapshot = state.cluster_snapshot();
        assert_eq!(snapshot.generation(), Some(Generation::new(1)));
        assert_eq!(snapshot.commit(), "abc");
        assert_eq!(snapshot.intent_hash(), "intent-1");
        assert_eq!(snapshot.total_workers(), 2);
        assert_eq!(snapshot.up_to_date_workers(), 1);
        assert_eq!(snapshot.convergence_percent(), 50);
        assert!(!snapshot.is_converged());

        let w1 = state
            .worker_snapshot(&worker_id("w1"))
            .expect("declared worker must have a view");
        assert!(w1.is_up_to_date());
        assert!(w1.reported().expect("report merged").is_healthy());
        assert_eq!(w1.desired(), &[key("vm-a")]);

        let w2 = state
            .worker_snapshot(&worker_id("w2"))
            .expect("declared worker must have a view");
        assert!(!w2.is_up_to_date());

        assert!(state.worker_snapshot(&worker_id("ghost")).is_none());
    }

    #[test]
    fn empty_inventory_converges_vacuously() {
        let state = NodeState::new(Vec::new());
        let snapshot = state.cluster_snapshot();
        assert_eq!(snapshot.total_workers(), 0);
        assert_eq!(snapshot.convergence_percent(), 100);
        assert!(snapshot.is_converged());
    }

    #[tokio::test]
    async fn loop_replies_to_every_event() {
        use crate::dto::NodeMessenger;

        let (tx, rx) = channel(8);
        let node = Node::new(rx, Vec::new(), vec![declared("w1"), declared("w2")]);
        let task = tokio::spawn(node.run());
        let messenger = NodeMessenger::from(tx);

        let reply = messenger
            .request(NodeEvent::PublishState {
                commit: "abc".to_string(),
                generation: Generation::new(1),
                intent_hash: "intent-1".to_string(),
                entries: vec![entry("vm-a", "w1")],
            })
            .await
            .expect("publish request must succeed");
        assert_eq!(reply, Ok(NodeReply::Published(Generation::new(1))));

        let reply = messenger
            .request(NodeEvent::GetAssignment {
                worker_id: worker_id("w1"),
                last_seen_generation: 0,
            })
            .await
            .expect("assignment request must succeed");
        match reply {
            Ok(NodeReply::Assignment(assignment)) => {
                assert_eq!(assignment.into_keys(), vec![key("vm-a")]);
            }
            other => panic!("unexpected assignment reply: {other:?}"),
        }

        let reply = messenger
            .request(NodeEvent::PushData {
                report: ObservedReport::new(worker_id("w1"), 1, vec![key("vm-a")], true),
            })
            .await
            .expect("push request must succeed");
        assert_eq!(reply, Ok(NodeReply::Observed));

        let reply = messenger
            .request(NodeEvent::GetClusterStatus)
            .await
            .expect("status request must succeed");
        match reply {
            Ok(NodeReply::Cluster(snapshot)) => {
                assert_eq!(snapshot.convergence_percent(), 50);
            }
            other => panic!("unexpected cluster reply: {other:?}"),
        }

        let reply = messenger
            .request(NodeEvent::GetWorker {
                worker_id: worker_id("ghost"),
            })
            .await
            .expect("worker request must succeed");
        assert_eq!(reply, Ok(NodeReply::Worker(None)));

        drop(messenger);
        task.await.expect("node task must exit when senders drop");
    }

    /// VM `all` with `status`, db's check `health`, `served` requests.
    fn sample(status: &str, health: &str, served: u64) -> crate::metrics::VmSample {
        use crate::metrics::{EndpointSample, HealthSample, VmSample};

        VmSample::new(
            String::from("all"),
            String::from(status),
            String::from("10.0.0.2"),
        )
        .with_guest(
            vec![HealthSample::new(
                String::from("db"),
                String::from(health),
                0,
                0,
                String::from("no response"),
            )],
            vec![EndpointSample::new(
                String::from("/health"),
                served,
                0,
                1,
                9,
                4,
            )],
        )
    }

    #[tokio::test]
    async fn heartbeats_generations_and_vm_changes_reach_the_metrics_store() {
        use crate::dto::NodeMessenger;
        use crate::metrics::{HostSample, Recorder, Store, Tier};

        let store = Store::in_memory(vec![Tier::new(60, 600)]).await.unwrap();
        let (tx, rx) = channel(8);
        let node = Node::new(rx, Vec::new(), vec![declared("w1")])
            .with_recorder(Recorder::spawn(store.clone()));
        let task = tokio::spawn(node.run());
        let messenger = NodeMessenger::from(tx);

        messenger
            .request(NodeEvent::Deploy {
                repo: String::from("dev/shop"),
                run: 4,
                commit: String::from("abc"),
                intent_hash: String::from("/nix/store/r"),
                entries: vec![entry("all", "w1")],
            })
            .await
            .unwrap()
            .unwrap();
        let host = HostSample::new(4096, 2048, 0.5, 2);
        for (status, health, served) in [("running", "passing", 3), ("failed", "failing", 5)] {
            let vm = sample(status, health, served);
            messenger
                .request(NodeEvent::PushData {
                    report: ObservedReport::new(worker_id("w1"), 1, vec![key("all")], true)
                        .with_samples(vec![vm], host),
                })
                .await
                .unwrap()
                .unwrap();
        }
        let snapshot = match messenger
            .request(NodeEvent::GetClusterStatus)
            .await
            .unwrap()
        {
            Ok(NodeReply::Cluster(snapshot)) => snapshot,
            other => panic!("unexpected status reply: {other:?}"),
        };
        assert_eq!(snapshot.generation().map(Generation::value), Some(1));
        assert_eq!(snapshot.origin(), Some(("dev/shop", 4)));
        let worker = &snapshot.workers()[0];
        assert_eq!(worker.desired()[0].as_str(), "all");
        let report = worker.reported().unwrap();
        assert_eq!(report.vms()[0].status(), "failed");
        assert_eq!(report.host().cpus(), 2);

        // The recorder writes off the node's loop; give it a moment.
        let mut kinds = Vec::new();
        for _ in 0..50 {
            kinds = store
                .events(0, 10)
                .await
                .unwrap()
                .iter()
                .map(|event| event.kind().to_owned())
                .collect();
            if kinds.len() >= 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            kinds,
            ["worker_seen", "vm_started", "vm_failed", "health_failing"]
        );
        // One bucket: the last heartbeat's counters win.
        let requests = store
            .request_series("w1", "all", 0, i64::MAX / 2)
            .await
            .unwrap();
        assert_eq!(
            requests
                .iter()
                .map(crate::metrics::RequestPoint::requests)
                .collect::<Vec<_>>(),
            [5]
        );
        let generations = store.generations(10).await.unwrap();
        assert_eq!(generations[0].run(), Some(4));

        drop(messenger);
        task.await.unwrap();
    }
}
