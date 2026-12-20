//! Control-plane node: channel loop over a pure in-memory state machine.
//!
//! [`NodeState`] owns the declared registry, every scope's current
//! deployment file, and the last heartbeat report per worker. It is directly
//! unit-testable; [`Node`] only pumps channel messages through it and always
//! replies exactly once, so Cap'n Proto callers never hang.
//!
//! Desired VMs, the status views and plan previews are all read from the
//! installed files, so they always agree with what was published.

use std::{
    collections::{BTreeMap, HashMap},
    fmt::{Display, Formatter},
    net::SocketAddr,
    time::Duration,
};

use capnp::message::ReaderOptions;
use deployment::{Applied, Ceiling, Cluster, Model, Status, Step, Value, Worker};
use tokio::{
    sync::mpsc::Receiver,
    time::{MissedTickBehavior, interval},
};

use crate::cost::{CostConfig, PowerAverage};
use crate::facts::FactRules;
use crate::incidents::{Bad, Change, Incident, Subject, Watch};
use crate::metrics::{Measured, Recorder, VmSample};
use crate::reconcile::{Drift, Inputs, Ledger, Note, Reconciler, encode};
use crate::topology::{self, MachineInput};
use crate::{
    dto::{
        ClusterSnapshot, DeploymentView, Installed, NodeError, NodeEvent, NodeMessage, NodeReply,
        ObservedReport, WorkerStatusView, deployment_view,
    },
    registry::{
        DeclaredWorker, InMemoryWorkerRegistry, ObservedState, WorkerId, WorkerRegistry as _,
    },
    store::VmKey,
};

/// A scope: its project and environment.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ScopeKey {
    project: String,
    environment: String,
}

impl ScopeKey {
    fn of(model: &Model<'_>) -> Self {
        Self {
            project: String::from(model.project()),
            environment: String::from(model.environment()),
        }
    }

    fn is(&self, model: &Model<'_>) -> bool {
        self.project == model.project() && self.environment == model.environment()
    }
}

/// Pure in-memory control-plane state: scopes, workers, heartbeats, status.
#[derive(Debug)]
struct NodeState {
    registry: InMemoryWorkerRegistry,
    /// Every scope's current generation.
    scopes: BTreeMap<ScopeKey, Installed>,
    reports: HashMap<WorkerId, ObservedReport>,
    /// Schema 3: what each worker last registered and reported, as the
    /// messages it sent, read again by the plan.
    runtime: HashMap<WorkerId, Runtime>,
    /// Cluster fact settings and directory groups (D4).
    facts: FactRules,
    /// The last round of device polls.
    devices: Vec<crate::devices::Device>,
    /// Machine prices (`[cost]`); none: nothing is priced.
    cost: Option<CostConfig>,
    /// Each worker's average power since this node started.
    power: HashMap<WorkerId, PowerAverage>,
}

/// One worker's last `register`, `heartbeat` and `inventory` messages
/// (schema 3), and whether its session is open.
#[derive(Debug, Default)]
struct Runtime {
    registration: Option<Vec<u8>>,
    heartbeat: Option<Vec<u8>>,
    inventory: Option<Vec<u8>>,
    connected: bool,
}

/// A deployment file that does not parse, as a node error.
fn unparsable(error: impl Display) -> NodeError {
    NodeError::Invalid(error.to_string())
}

/// One stored message, framed as `capnp::serialize::write_message` wrote it.
fn message(
    bytes: &[u8],
) -> Option<capnp::message::Reader<capnp::serialize::BufferSegments<&[u8]>>> {
    capnp::serialize::read_message_from_flat_slice(&mut &bytes[..], ReaderOptions::new()).ok()
}

impl NodeState {
    /// Builds the state from pre-validated inventory
    /// (`Config::declared_workers`). Duplicate ids cannot occur from that
    /// path; defensively, first declaration wins here.
    #[must_use]
    fn new(declared: Vec<DeclaredWorker>) -> Self {
        let mut registry = InMemoryWorkerRegistry::new();
        for worker in declared {
            let _ = registry.declare(worker);
        }
        Self {
            registry,
            scopes: BTreeMap::new(),
            facts: FactRules::default(),
            devices: Vec::new(),
            cost: None,
            power: HashMap::new(),
            reports: HashMap::new(),
            runtime: HashMap::new(),
        }
    }

    /// The current file of scope `project`/`environment`.
    fn scope_file(&self, project: &str, environment: &str) -> Result<&str, NodeError> {
        self.scopes
            .iter()
            .find(|(scope, _)| scope.project == project && scope.environment == environment)
            .map(|(_, installed)| installed.file())
            .ok_or_else(|| NodeError::Invalid(format!("no scope {project}/{environment}")))
    }

    /// Each VM of a scope: (worker, VM key as the worker files it).
    fn scope_vms(
        &self,
        project: &str,
        environment: &str,
    ) -> Result<Vec<(String, String)>, NodeError> {
        let model = Model::parse(self.scope_file(project, environment)?).map_err(unparsable)?;
        Ok(model
            .vms()
            .map(|vm| (String::from(vm.worker()), vm.id().to_string()))
            .collect())
    }

    /// The VMs every current file places on `worker`.
    fn vms_on(&self, worker: &str) -> Vec<String> {
        self.scopes
            .values()
            .filter_map(|installed| Model::parse(installed.file()).ok())
            .flat_map(|model| {
                model
                    .vms()
                    .filter(|vm| vm.worker() == worker)
                    .map(|vm| vm.id().to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// An operator's restart of `service` on `vm` (or, with none, its delete),
    /// encoded for its worker.
    fn operate(
        &self,
        (project, environment): (&str, &str),
        vm: &str,
        service: Option<&str>,
    ) -> Result<NodeReply, NodeError> {
        let model = Model::parse(self.scope_file(project, environment)?).map_err(unparsable)?;
        let step = match service {
            Some(service) => Step::restart(&model, vm, service)
                .ok_or_else(|| NodeError::Invalid(format!("no service {service} on vm {vm}")))?,
            None => Step::delete(&model, vm).ok_or_else(|| {
                NodeError::Invalid(format!("no vm {vm} in {project}/{environment}"))
            })?,
        };
        let command = encode(&step).map_err(|error| NodeError::Invalid(error.to_string()))?;
        Ok(NodeReply::Command {
            worker: String::from(step.worker()),
            command,
        })
    }

    /// Every installed model except `new`'s scope, then `new`: the models
    /// the cluster would have if `new` were current.
    fn models_with<'a>(&'a self, new: Model<'a>) -> Vec<Model<'a>> {
        let mut models: Vec<Model<'a>> = self
            .scopes
            .iter()
            .filter(|(scope, _)| !scope.is(&new))
            .filter_map(|(_, installed)| Model::parse(installed.file()).ok())
            .collect();
        models.push(new);
        models
    }

    /// Checks `file` against every other scope's current file and the
    /// declared workers.
    ///
    /// # Errors
    ///
    /// [`NodeError::Invalid`] when it does not parse, repeats a VM of
    /// another scope, or does not fit itself (a VM on an undeclared worker,
    /// a call nothing answers). Another scope that does not fit is held by
    /// the plan and does not refuse this one.
    fn validate(&self, file: &str) -> Result<(), NodeError> {
        let model = Model::parse(file).map_err(unparsable)?;
        self.facts
            .check(&model)
            .map_err(|error| NodeError::Invalid(error.to_string()))?;
        let models = self.models_with(model);
        let scope = models.last().map(Model::scope);
        let ids = self.registry.known_workers();
        let workers: Vec<Worker<'_>> = ids
            .iter()
            .map(|id| Worker::new(id.as_str(), Ceiling::new(0, 0)))
            .collect();
        let cluster = Cluster::new(&models, &workers)
            .map_err(|error| NodeError::Invalid(error.to_string()))?;
        match scope.and_then(|scope| cluster.held_for(scope)) {
            Some(error) => Err(NodeError::Invalid(error.to_string())),
            None => Ok(()),
        }
    }

    /// Makes `installed` its scope's current generation. Returns the scope's
    /// view when it changed, `None` when it already was current.
    ///
    /// # Errors
    ///
    /// [`NodeError::Invalid`] when the file does not parse.
    fn install(&mut self, installed: Installed) -> Result<Option<DeploymentView>, NodeError> {
        let model = Model::parse(installed.file()).map_err(unparsable)?;
        let view = installed.view(&model);
        let scope = ScopeKey::of(&model);
        drop(model);
        if self
            .scopes
            .get(&scope)
            .is_some_and(|current| current == &installed)
        {
            return Ok(None);
        }
        tracing::info!(
            log.schema = 1_u64,
            log.event = "change",
            change = "generation",
            project = view.project(),
            environment = view.environment(),
            generation = view.generation(),
            revision = view.revision(),
            path = view.path(),
            count = u64::from(view.vms()),
            "change"
        );
        self.scopes.insert(scope, installed);
        Ok(Some(view))
    }

    /// The steps publishing `file` would take now, one per line.
    /// Read against the reconciler's ledger and the last heartbeats, so it
    /// is what the reconciler would run; without `[deployments]` nothing
    /// counts as applied.
    ///
    /// # Errors
    ///
    /// As [`Self::validate`].
    fn preview(&self, file: &str, ledger: Option<&Ledger>) -> Result<String, NodeError> {
        let model = Model::parse(file).map_err(unparsable)?;
        self.facts
            .check(&model)
            .map_err(|error| NodeError::Invalid(error.to_string()))?;
        let models = self.models_with(model);
        let scope = models.last().map(Model::scope);
        let ids = self.registry.known_workers();
        let registrations: Vec<_> = ids
            .iter()
            .map(|id| {
                self.runtime
                    .get(id)
                    .and_then(|runtime| runtime.registration.as_deref())
                    .and_then(message)
            })
            .collect();
        let mut workers = Vec::with_capacity(ids.len());
        for (id, registration) in ids.iter().zip(&registrations) {
            let read = registration.as_ref().and_then(|message| {
                message
                    .get_root::<commands::common_capnp::registration::Reader<'_>>()
                    .ok()
                    .and_then(|root| Worker::read(root).ok())
            });
            workers.push(read.unwrap_or_else(|| Worker::new(id.as_str(), Ceiling::new(0, 0))));
        }
        let heartbeats: Vec<_> = self
            .runtime
            .values()
            .filter_map(|runtime| runtime.heartbeat.as_deref().and_then(message))
            .collect();
        let mut status = Status::new();
        for heartbeat in &heartbeats {
            if let Ok(root) = heartbeat.get_root::<commands::common_capnp::heartbeat::Reader<'_>>()
            {
                // Why: a heartbeat that no longer reads adds nothing.
                let _ = status.read(root);
            }
        }
        let cluster = Cluster::new(&models, &workers)
            .map_err(|error| NodeError::Invalid(error.to_string()))?;
        if let Some(error) = scope.and_then(|scope| cluster.held_for(scope)) {
            return Err(NodeError::Invalid(error.to_string()));
        }
        // Why the reconciler's ledger: the preview shows the steps it would run.
        let kept: Vec<(&str, Model<'_>)> = ledger.map_or_else(Vec::new, |ledger| {
            ledger
                .files()
                .filter_map(|(path, text)| Model::parse(text).ok().map(|model| (path, model)))
                .collect()
        });
        let applied = ledger.map_or_else(Applied::new, |ledger| ledger.applied(&kept));
        let plan = cluster.plan(&applied, &status);
        if plan.is_empty() {
            return Ok(String::from("nothing to do\n"));
        }
        Ok(plan.to_string())
    }

    /// What reads bad now: each VM failed or missing on its worker (a
    /// worker never heard from misses all of its VMs), each service whose
    /// health check fails.
    fn bad(&self) -> Vec<Bad> {
        let mut bad = Vec::new();
        for worker in self.registry.known_workers() {
            let report = self.reports.get(&worker);
            let vms = report.map_or(&[][..], ObservedReport::vms);
            for vm in vms {
                if vm.status() == "failed" {
                    bad.push(Bad::new(
                        Subject::new(worker.as_str(), vm.key(), ""),
                        String::from("vm failed"),
                    ));
                }
                for check in vm
                    .health()
                    .iter()
                    .filter(|check| check.status() == "failing")
                {
                    bad.push(Bad::new(
                        Subject::new(worker.as_str(), vm.key(), check.service()),
                        format!("health check failing: {}", check.output()),
                    ));
                }
            }
            for key in self.desired_for(&worker) {
                if !vms.iter().any(|vm| vm.key() == key.as_str()) {
                    bad.push(Bad::new(
                        Subject::new(worker.as_str(), key.as_str(), ""),
                        String::from("vm missing"),
                    ));
                }
            }
        }
        bad
    }

    /// The owner group of `subject` from the current files' facts: the
    /// service's, or for a VM its first service's that has one; "" when none.
    fn owner_of(&self, subject: &Subject) -> String {
        for installed in self.scopes.values() {
            let Ok(model) = Model::parse(installed.file()) else {
                continue;
            };
            let owner = self.facts.read(&model, |resolved| {
                resolved
                    .iter()
                    .filter(|facts| {
                        facts.service().vm().to_string() == subject.vm()
                            && (subject.service().is_empty()
                                || facts.service().name() == subject.service())
                    })
                    .find_map(|facts| {
                        facts.facts().iter().find_map(|fact| match fact.value() {
                            Value::Text(owner) if fact.name() == "owner" => {
                                Some(String::from(owner))
                            }
                            _ => None,
                        })
                    })
            });
            if let Some(owner) = owner {
                return owner;
            }
        }
        String::new()
    }

    /// What the current files want on `worker`, in key order.
    fn desired_for(&self, worker: &WorkerId) -> Vec<VmKey> {
        let mut desired: Vec<VmKey> = Vec::new();
        for installed in self.scopes.values() {
            let Ok(model) = Model::parse(installed.file()) else {
                continue;
            };
            desired.extend(
                model
                    .placements()
                    .filter(|(_, on)| *on == worker.as_str())
                    .filter_map(|(vm, _)| VmKey::new(vm.to_string()).ok()),
            );
        }
        desired.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        desired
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
            ObservedState::new(report.is_healthy(), running),
        );
        let report = match self.reports.remove(report.worker_id()) {
            Some(previous) => report.carry(previous),
            None => report,
        };
        self.reports.insert(report.worker_id().clone(), report);
    }

    /// Keeps `worker`'s last heartbeat message, and its inventory when
    /// this heartbeat brought one.
    fn keep(&mut self, worker: WorkerId, heartbeat: Vec<u8>, inventory: Option<Vec<u8>>) {
        let runtime = self.runtime.entry(worker).or_default();
        runtime.heartbeat = Some(heartbeat);
        if inventory.is_some() {
            runtime.inventory = inventory;
        }
    }

    /// Keeps the last round of device polls.
    fn polled(&mut self, devices: Vec<crate::devices::Device>) -> NodeReply {
        self.devices = devices;
        NodeReply::Reported
    }

    /// Samples pulled from `worker`: its report gets the newest.
    fn measured(&mut self, worker: &WorkerId, newest: Option<Measured>, latest: Vec<u8>) {
        let Some(newest) = newest else {
            return;
        };
        self.power
            .entry(worker.clone())
            .or_default()
            .add(newest.host().power_watts());
        if let Some(report) = self.reports.remove(worker) {
            let host = newest.host();
            let report = report.measured(newest.into_vms(), host, latest);
            self.reports.insert(worker.clone(), report);
        }
    }

    /// Replaces the declared inventory after a config reload. VMs placed on
    /// dropped workers stay desired; only the registry changes.
    fn redeclare(&mut self, workers: Vec<DeclaredWorker>) {
        for id in self.registry.redeclare(workers) {
            tracing::warn!(worker = %id, "worker removed from the config; its VMs stay desired");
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

    /// Where the service with route host `host` runs: the worker its current
    /// file places it on, and that worker's registered ingress address.
    ///
    /// # Errors
    ///
    /// [`NodeError::Invalid`] when no current file has the service, or its
    /// worker has not registered an ingress address.
    fn locate(&self, host: &str) -> Result<NodeReply, NodeError> {
        let models = self
            .scopes
            .values()
            .filter_map(|installed| Model::parse(installed.file()).ok());
        for model in models {
            let Some(worker) = model.worker_of(host) else {
                continue;
            };
            let registration = self
                .runtime
                .iter()
                .find(|(id, _)| id.as_str() == worker)
                .and_then(|(_, runtime)| runtime.registration.as_deref())
                .and_then(message);
            let ingress = registration
                .as_ref()
                .and_then(|message| {
                    message
                        .get_root::<commands::common_capnp::registration::Reader<'_>>()
                        .ok()
                })
                .and_then(|root| root.get_ingress().ok())
                .and_then(|text| text.to_str().ok())
                .filter(|address| !address.is_empty());
            return match ingress {
                Some(ingress) => Ok(NodeReply::Location {
                    worker: worker.to_owned(),
                    ingress: ingress.to_owned(),
                }),
                None => Err(NodeError::Invalid(format!(
                    "worker {worker} runs {host} but registered no ingress address"
                ))),
            };
        }
        Err(NodeError::Invalid(format!(
            "no current deployment runs {host}"
        )))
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
        let deployments = self.scopes.values().filter_map(deployment_view).collect();
        ClusterSnapshot::new(total, up_to_date, workers, deployments)
    }

    /// The topology (`topology::build`). Without a reconciler, a VM is
    /// missing when its worker's last heartbeat lacks it and orphaned
    /// when it reports one no file wants.
    fn topology(&self, drift: Option<&[Drift]>) -> Result<Vec<u8>, capnp::Error> {
        let scopes: Vec<&Installed> = self.scopes.values().collect();
        let ids = self.registry.known_workers();
        let mut machines = Vec::with_capacity(ids.len());
        for id in &ids {
            let runtime = self.runtime.get(id);
            machines.push(
                MachineInput::new(
                    id.as_str(),
                    runtime.is_some_and(|runtime| runtime.connected),
                    (
                        runtime.and_then(|runtime| runtime.registration.as_deref()),
                        runtime.and_then(|runtime| runtime.inventory.as_deref()),
                    ),
                    self.reports.get(id).map_or(&[], ObservedReport::vms),
                )
                .with_cost(self.cost.as_ref().and_then(|cost| {
                    cost.machine(id.as_str(), self.power.get(id).and_then(PowerAverage::mean))
                })),
            );
        }
        if let Some(drift) = drift {
            return topology::build(&scopes, &machines, (drift, &self.devices), &self.facts);
        }
        let mut found = Vec::new();
        for id in &ids {
            let desired = self.desired_for(id);
            let running = self
                .reports
                .get(id)
                .map_or(&[][..], ObservedReport::running);
            for key in desired.iter().filter(|key| !running.contains(key)) {
                found.push(Drift::new(
                    String::from(id.as_str()),
                    String::from(key.as_str()),
                    true,
                ));
            }
            for key in running.iter().filter(|key| !desired.contains(key)) {
                found.push(Drift::new(
                    String::from(id.as_str()),
                    String::from(key.as_str()),
                    false,
                ));
            }
        }
        topology::build(&scopes, &machines, (&found, &self.devices), &self.facts)
    }

    /// Writes the `cluster`, per-scope `deployment` and per-worker `desired`
    /// state lines (see `context/specs/log-events.md`).
    fn log_state(&self) {
        let known = self.registry.known_workers();
        tracing::info!(
            log.schema = 1_u64,
            log.event = "state",
            scope = "cluster",
            deployments = u64::try_from(self.scopes.len()).unwrap_or(u64::MAX),
            count = u64::try_from(known.len()).unwrap_or(u64::MAX),
            "state"
        );
        for view in self.scopes.values().filter_map(deployment_view) {
            tracing::info!(
                log.schema = 1_u64,
                log.event = "state",
                scope = "deployment",
                project = view.project(),
                environment = view.environment(),
                generation = view.generation(),
                revision = view.revision(),
                path = view.path(),
                count = u64::from(view.vms()),
                "state"
            );
        }
        for worker in &known {
            let desired = self.desired_for(worker);
            tracing::info!(
                log.schema = 1_u64,
                log.event = "state",
                scope = "desired",
                worker = worker.as_str(),
                vms = %JoinedKeys(&desired),
                count = u64::try_from(desired.len()).unwrap_or(u64::MAX),
                "state"
            );
        }
    }

    fn view_for(&self, worker: &WorkerId) -> Option<WorkerStatusView> {
        let snapshot = self.registry.snapshot(worker)?;
        let desired = self.desired_for(worker);
        let reported = self.reports.get(worker).cloned();
        let up_to_date = reported
            .as_ref()
            .is_some_and(|report| same_keys(report.running(), &desired));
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
struct JoinedKeys<'a>(&'a [VmKey]);

impl Display for JoinedKeys<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        for (index, vm) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            f.write_str(vm.as_str())?;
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
    /// Plans and dispatches worker commands, when the config has
    /// `[deployments]`.
    reconciler: Option<Reconciler>,
    /// Whether the last event may change the plan.
    replan: bool,
    /// Subjects that read bad and the incidents open.
    incidents: Watch,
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
            reconciler: None,
            replan: false,
            incidents: Watch::default(),
        }
    }

    /// Overrides the period of the state lines (default 10 s).
    #[must_use]
    pub fn with_state_log_interval(mut self, period: Duration) -> Self {
        self.state_log_interval = period;
        self
    }

    /// Checks published files' tags and owners against `facts`, and
    /// resolves them into the topology.
    #[must_use]
    pub fn with_facts(mut self, facts: FactRules) -> Self {
        self.state.facts = facts;
        self
    }

    /// Opens an incident for what stays bad longer than `after`, carrying on
    /// with `open` (the history's open incidents).
    #[must_use]
    pub fn with_incidents(mut self, after: Duration, open: Vec<Incident>) -> Self {
        self.incidents = Watch::new(after, open);
        self
    }

    /// Prices machines and VMs in `getTopology`.
    #[must_use]
    pub fn with_cost(mut self, cost: Option<CostConfig>) -> Self {
        self.state.cost = cost;
        self
    }

    /// Hands heartbeats, generations and VM events to the metrics module.
    #[must_use]
    pub fn with_recorder(mut self, recorder: Recorder) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Reconciles the workers after each install, register, heartbeat and
    /// command outcome.
    #[must_use]
    pub fn with_reconciler(mut self, reconciler: Reconciler) -> Self {
        self.reconciler = Some(reconciler);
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
                    let (mut published, mut reading) = (false, false);
                    message.answer(|event| {
                        reading = matches!(
                            event,
                            NodeEvent::Heartbeat { .. } | NodeEvent::Measured { .. }
                        );
                        let reply = self.handle(event);
                        published = matches!(reply, Ok(NodeReply::Installed));
                        reply
                    });
                    if published {
                        self.state.log_state();
                    }
                    if std::mem::take(&mut self.replan) {
                        self.reconcile();
                    }
                    if reading {
                        self.watch();
                    }
                }
                _ = ticker.tick() => self.state.log_state(),
            }
        }
    }

    fn handle(&mut self, event: NodeEvent) -> Result<NodeReply, NodeError> {
        match event {
            NodeEvent::Validate { file } => {
                self.state.validate(&file)?;
                Ok(NodeReply::Valid(file))
            }
            NodeEvent::Install(installed) => {
                self.replan = true;
                if let Some(view) = self.state.install(installed)?
                    && let Some(recorder) = &self.recorder
                {
                    recorder.generation(
                        &format!("{}/{}", view.project(), view.environment()),
                        view.generation(),
                        view.revision(),
                        view.path(),
                    );
                }
                Ok(NodeReply::Installed)
            }
            NodeEvent::Preview { file } => Ok(NodeReply::Plan(
                self.state
                    .preview(&file, self.reconciler.as_ref().map(Reconciler::ledger))?,
            )),
            NodeEvent::GetClusterStatus => Ok(NodeReply::Cluster(self.state.cluster_snapshot())),
            NodeEvent::GetTopology => self.topology(),
            NodeEvent::Locate { host } => self.state.locate(&host),
            NodeEvent::Devices(devices) => Ok(self.state.polled(devices)),
            NodeEvent::GetWorker { worker_id } => Ok(NodeReply::Worker(
                self.state.worker_snapshot(&worker_id).map(Box::new),
            )),
            NodeEvent::Register {
                worker_id,
                registration,
            } => {
                self.state.known(&worker_id)?;
                if let Some(reconciler) = &mut self.reconciler {
                    reconciler.connected(worker_id.as_str());
                }
                self.replan = true;
                let runtime = self.state.runtime.entry(worker_id).or_default();
                runtime.registration = Some(registration);
                runtime.connected = true;
                Ok(NodeReply::Reported)
            }
            NodeEvent::Heartbeat {
                worker_id,
                heartbeat,
                report,
                inventory,
            } => {
                self.state.known(&worker_id)?;
                if let Some(recorder) = &self.recorder {
                    self.record(recorder, &report);
                }
                self.state.observe(report);
                self.state.keep(worker_id, heartbeat, inventory);
                self.replan = true;
                Ok(NodeReply::Reported)
            }
            NodeEvent::Measured {
                worker_id,
                samples,
                latest,
            } => self.measured(&worker_id, samples, latest),
            NodeEvent::Executed { id, outcome } => {
                if let Some(reconciler) = &mut self.reconciler {
                    let notes = reconciler.settle(id, outcome);
                    self.note(&notes);
                }
                self.replan = true;
                Ok(NodeReply::Reported)
            }
            NodeEvent::Disconnected { worker_id } => {
                if let Some(runtime) = self.state.runtime.get_mut(&worker_id) {
                    runtime.connected = false;
                }
                if let Some(reconciler) = &mut self.reconciler {
                    reconciler.disconnected(worker_id.as_str());
                }
                Ok(NodeReply::Reported)
            }
            event @ (NodeEvent::Cordon { .. }
            | NodeEvent::Drain { .. }
            | NodeEvent::ScopeVms { .. }
            | NodeEvent::Operate { .. }) => self.operator(event),
            NodeEvent::Redeclare { workers } => {
                self.state.redeclare(workers);
                Ok(NodeReply::Declared)
            }
        }
    }

    /// Samples pulled from a worker: recorded in the history, the newest
    /// kept.
    fn measured(
        &mut self,
        worker_id: &WorkerId,
        samples: Vec<Measured>,
        latest: Vec<u8>,
    ) -> Result<NodeReply, NodeError> {
        self.state.known(worker_id)?;
        let mut newest = None;
        for sample in samples {
            if let Some(recorder) = &self.recorder {
                Self::record_measured(recorder, worker_id.as_str(), &sample);
                if let Some(previous) = newest.replace(sample) {
                    recorder.measured(worker_id.as_str(), previous);
                }
            } else {
                newest = Some(sample);
            }
        }
        if let (Some(recorder), Some(sample)) = (&self.recorder, &newest) {
            recorder.measured(worker_id.as_str(), sample.clone());
        }
        self.state.measured(worker_id, newest, latest);
        Ok(NodeReply::Reported)
    }

    /// Operator commands (`Master.cordon`, `drain`, `pauseScope`,
    /// `restartService`, `recreateVm`).
    fn operator(&mut self, event: NodeEvent) -> Result<NodeReply, NodeError> {
        match event {
            NodeEvent::Cordon {
                worker_id,
                cordoned,
            } => self.cordon(&worker_id, cordoned),
            NodeEvent::Drain { worker_id } => {
                self.cordon(&worker_id, true)?;
                let vms = self.state.vms_on(worker_id.as_str());
                Ok(NodeReply::Operated(if vms.is_empty() {
                    format!("{worker_id} cordoned; no VM is placed there")
                } else {
                    format!(
                        "{worker_id} cordoned; {} VMs stay, pinned there by static placement: {}. Move them in their deployment files.",
                        vms.len(),
                        vms.join(", ")
                    )
                }))
            }
            NodeEvent::ScopeVms {
                project,
                environment,
            } => Ok(NodeReply::Vms(
                self.state.scope_vms(&project, &environment)?,
            )),
            NodeEvent::Operate {
                project,
                environment,
                vm,
                service,
            } => self
                .state
                .operate((&project, &environment), &vm, service.as_deref()),
            other => Err(NodeError::Invalid(format!(
                "not an operator command: {other:?}"
            ))),
        }
    }

    /// Cordons `worker` (or lifts it) and records it.
    fn cordon(&mut self, worker: &WorkerId, cordoned: bool) -> Result<NodeReply, NodeError> {
        self.state.known(worker)?;
        let Some(reconciler) = &mut self.reconciler else {
            return Err(NodeError::Invalid(String::from(
                "no [deployments]: this control plane places nothing",
            )));
        };
        let changed = reconciler.cordon(worker.as_str(), cordoned);
        if changed && let Some(recorder) = &self.recorder {
            let kind = if cordoned {
                "worker_cordoned"
            } else {
                "worker_uncordoned"
            };
            recorder.event(kind, worker.as_str(), None, None, None);
        }
        self.replan = true;
        Ok(NodeReply::Operated(match (cordoned, changed) {
            (true, true) => format!("{worker} cordoned: no new VM is created there"),
            (true, false) => format!("{worker} was already cordoned"),
            (false, true) => format!("{worker} uncordoned"),
            (false, false) => format!("{worker} was not cordoned"),
        }))
    }

    /// The topology, with the reconciler's drift when there is one.
    fn topology(&self) -> Result<NodeReply, NodeError> {
        let drift = self.reconciler.as_ref().map(Reconciler::drift);
        self.state
            .topology(drift)
            .map(NodeReply::Topology)
            .map_err(|error| NodeError::Invalid(error.to_string()))
    }

    /// Plans from the current files, the ledger and the heartbeats, and
    /// dispatches what may run now.
    /// Hands the current reading to the incident watch; logs and records
    /// what it opened or resolved.
    fn watch(&mut self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
            });
        let state = &self.state;
        let changes = self
            .incidents
            .observe(now, state.bad(), |subject| state.owner_of(subject));
        for change in changes {
            match &change {
                Change::Opened(incident) => tracing::warn!(
                    worker = incident.subject().worker(),
                    vm = incident.subject().vm(),
                    service = incident.subject().service(),
                    owner = incident.owner(),
                    cause = incident.cause(),
                    "incident opened"
                ),
                Change::Resolved(incident, _) => tracing::info!(
                    worker = incident.subject().worker(),
                    vm = incident.subject().vm(),
                    service = incident.subject().service(),
                    "incident resolved"
                ),
            }
            if let Some(recorder) = &self.recorder {
                recorder.incident(change);
            }
        }
    }

    fn reconcile(&mut self) {
        let Some(reconciler) = &mut self.reconciler else {
            return;
        };
        let ids = self.state.registry.known_workers();
        let inputs = Inputs::new(
            self.state
                .scopes
                .values()
                .map(|installed| (installed.path(), installed.file()))
                .collect(),
            ids.iter()
                .map(|id| {
                    let registration = self
                        .state
                        .runtime
                        .get(id)
                        .and_then(|runtime| runtime.registration.as_deref());
                    (id.as_str(), registration)
                })
                .collect(),
            self.state
                .runtime
                .values()
                .filter_map(|runtime| runtime.heartbeat.as_deref())
                .collect(),
        );
        let notes = reconciler.reconcile(&inputs);
        self.note(&notes);
    }

    /// Records the reconciler's events in the history.
    fn note(&self, notes: &[Note]) {
        let Some(recorder) = &self.recorder else {
            return;
        };
        for note in notes {
            recorder.event(note.kind(), note.worker(), note.vm(), None, note.detail());
        }
    }

    /// Records an event for each VM whose status changed since the worker's
    /// previous heartbeat.
    fn record(&self, recorder: &Recorder, report: &ObservedReport) {
        let worker = report.worker_id().as_str();
        // Why: generations are per scope; an event names its VM instead.
        let generation = None;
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
                (Some("paused"), "running") => Some("vm_resumed"),
                (Some(before), "paused") if before != "paused" => Some("vm_paused"),
                (Some(before), "running") if before != "running" => Some("vm_recovered"),
                _ => None,
            };
            if let Some(kind) = kind {
                recorder.event(kind, worker, Some(vm.key()), generation, None);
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
    }

    /// The control plane's own reading of a pulled sample: a service whose
    /// checks turned passing is healthy, failing unhealthy. The worker's
    /// events themselves are recorded with the sample.
    fn record_measured(recorder: &Recorder, worker: &str, sample: &Measured) {
        for event in sample.events() {
            let kind = match event.kind() {
                "health_passing" => "service_healthy",
                "health_failing" => "service_unhealthy",
                _ => continue,
            };
            let detail = match event.detail() {
                "" => String::from(event.service()),
                detail => format!("{}: {detail}", event.service()),
            };
            recorder.event(kind, worker, Some(event.vm()), None, Some(&detail));
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::channel;

    use super::{Node, NodeState};
    use crate::{
        dto::{Installed, NodeError, NodeEvent, NodeReply, ObservedReport},
        registry::{DeclaredWorker, WorkerId},
        store::VmKey,
    };

    /// The python-server example: VM `hello` on `w1`.
    const FILE: &str = r#"{
      "version": 3, "project": "python-server", "environment": "dev",
      "revision": "abc",
      "vms": [{
        "id": "hello",
        "placement": { "strategy": "static", "worker": "w1" },
        "cpus": 1, "memoryMiB": 512,
        "kernel": "/nix/store/aaaa-linux/bzImage",
        "initramfs": "/nix/store/bbbb-initrd/initrd",
        "cmdline": "console=ttyS0",
        "volumes": [],
        "services": [{
          "name": "hello",
          "package": "/nix/store/dddd-hello",
          "command": ["/nix/store/dddd-hello/bin/hello"],
          "reload": "restart",
          "secrets": [], "ports": [], "routes": []
        }]
      }]
    }"#;

    fn worker_id(name: &str) -> WorkerId {
        WorkerId::new(name).expect("test worker id must be valid")
    }

    fn key(name: &str) -> VmKey {
        VmKey::new(name).expect("test vm key must be valid")
    }

    fn declared(name: &str) -> DeclaredWorker {
        DeclaredWorker::new(worker_id(name))
    }

    fn state() -> NodeState {
        NodeState::new(vec![declared("w1"), declared("w2")])
    }

    fn installed(file: &str) -> Installed {
        Installed::new(
            1,
            String::from("/nix/store/f-deployment.json"),
            String::from(file),
        )
    }

    #[test]
    fn rejects_undeclared_workers_without_installing() {
        let state = NodeState::new(vec![declared("w2")]);
        let error = state.validate(FILE).unwrap_err();
        assert!(matches!(error, NodeError::Invalid(_)), "{error:?}");
        assert_eq!(state.cluster_snapshot().deployments(), []);
    }

    #[test]
    fn heartbeat_merge_and_convergence() {
        let mut state = state();
        state.validate(FILE).unwrap();
        assert!(state.install(installed(FILE)).unwrap().is_some());
        assert!(state.install(installed(FILE)).unwrap().is_none());

        let hello = key("hello.dev.python-server");
        state.observe(ObservedReport::new(
            worker_id("w1"),
            vec![hello.clone()],
            true,
        ));
        // Heartbeats from undeclared workers are ignored.
        state.observe(ObservedReport::new(
            worker_id("ghost"),
            vec![key("vm-x")],
            true,
        ));

        let snapshot = state.cluster_snapshot();
        assert_eq!(snapshot.deployments()[0].generation(), 1);
        assert_eq!(snapshot.deployments()[0].revision(), "abc");
        assert_eq!(snapshot.convergence_percent(), 50);

        let w1 = state
            .worker_snapshot(&worker_id("w1"))
            .expect("declared worker must have a view");
        assert!(w1.is_up_to_date());
        assert!(w1.reported().expect("report merged").is_healthy());
        assert_eq!(w1.desired(), &[hello]);

        let w2 = state
            .worker_snapshot(&worker_id("w2"))
            .expect("declared worker must have a view");
        assert!(!w2.is_up_to_date());

        assert!(state.worker_snapshot(&worker_id("ghost")).is_none());
    }

    #[test]
    fn empty_inventory_converges_vacuously() {
        let state = NodeState::new(Vec::new());
        assert_eq!(state.cluster_snapshot().convergence_percent(), 100);
    }

    #[tokio::test]
    async fn loop_replies_to_every_event() {
        use crate::dto::NodeMessenger;

        let (tx, rx) = channel(8);
        let node = Node::new(rx, Vec::new(), vec![declared("w1"), declared("w2")]);
        let task = tokio::spawn(node.run());
        let messenger = NodeMessenger::from(tx);

        let reply = messenger
            .request(NodeEvent::Install(installed(FILE)))
            .await
            .expect("install request must succeed");
        assert_eq!(reply, Ok(NodeReply::Installed));

        let reply = messenger
            .request(NodeEvent::Heartbeat {
                worker_id: worker_id("w1"),
                heartbeat: Vec::new(),
                inventory: None,
                report: ObservedReport::new(
                    worker_id("w1"),
                    vec![key("hello.dev.python-server")],
                    true,
                ),
            })
            .await
            .expect("heartbeat request must succeed");
        assert_eq!(reply, Ok(NodeReply::Reported));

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

    /// A pulled sample, taken now: the VM served 5 requests and its
    /// service turned failing.
    fn pulled(host: crate::metrics::HostSample) -> crate::metrics::Measured {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(0));
        crate::metrics::Measured::new(
            at,
            host,
            vec![sample("running", "failing", 5)],
            Vec::new(),
            vec![crate::metrics::WorkerEvent::new(
                at,
                "health_failing",
                "hello.dev.python-server",
                "hello",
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
            .request(NodeEvent::Install(installed(FILE)))
            .await
            .unwrap()
            .unwrap();
        let host = HostSample::new(4096, 2048, 0.5, 2);
        for (status, health, served) in [("running", "passing", 3), ("failed", "failing", 5)] {
            let vm = sample(status, health, served);
            messenger
                .request(NodeEvent::Heartbeat {
                    worker_id: worker_id("w1"),
                    heartbeat: Vec::new(),
                    inventory: None,
                    report: ObservedReport::new(worker_id("w1"), vec![key("all")], true)
                        .with_samples(vec![vm], host),
                })
                .await
                .unwrap()
                .unwrap();
        }
        messenger
            .request(NodeEvent::Measured {
                worker_id: worker_id("w1"),
                samples: vec![pulled(host)],
                latest: Vec::new(),
            })
            .await
            .unwrap()
            .unwrap();
        let snapshot = match messenger
            .request(NodeEvent::GetClusterStatus)
            .await
            .unwrap()
        {
            Ok(NodeReply::Cluster(snapshot)) => snapshot,
            other => panic!("unexpected status reply: {other:?}"),
        };
        let worker = &snapshot.workers()[0];
        assert_eq!(worker.desired()[0].as_str(), "hello.dev.python-server");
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
            if kinds.len() >= 5 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        kinds.sort_unstable();
        assert_eq!(
            kinds,
            [
                "health_failing",
                "service_unhealthy",
                "vm_failed",
                "vm_started",
                "worker_seen"
            ]
        );
        // The pulled sample's counters.
        let requests = store
            .request_series(("w1", "all", ""), 0, i64::MAX / 2)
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
        assert_eq!(generations[0].scope(), "python-server/dev");

        drop(messenger);
        task.await.unwrap();
    }
}
