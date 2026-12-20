//! Channel messages between the Cap'n Proto server and the control-plane node.
//!
//! Events carry validated domain types (`WorkerId`, `Installed`,
//! `ObservedReport`); wire parsing and its failures belong to `server.rs`.
//! Replies are typed per event via [`NodeReply`]; every event the loop
//! receives is answered exactly once.

use std::fmt::{Display, Formatter};

use tokio::sync::{
    mpsc::Sender,
    oneshot::{self, Receiver},
};

use super::{
    metrics::{HostSample, Measured, VmSample},
    reconcile::Outcome,
    registry::{DeclaredWorker, WorkerId},
    store::VmKey,
};

/// One heartbeat from a worker: what runs, from its `heartbeat`, with the
/// counters, health and IPs the control plane pulled back (`metrics`,
/// `inventory`), mapped by the server.
#[derive(Debug, Clone, PartialEq)]
pub struct ObservedReport {
    worker_id: WorkerId,
    running: Vec<VmKey>,
    healthy: bool,
    /// Each VM's status, IP and counters (no counters when the pull failed).
    vms: Vec<VmSample>,
    /// The worker's host.
    host: HostSample,
    /// The last sample pulled from the worker, serialized, with each
    /// service's generation and revision: what `cp status` copies its
    /// services, TAP and startup from.
    latest: Option<Vec<u8>>,
}

impl ObservedReport {
    /// Builds a heartbeat report for `worker_id`.
    #[must_use]
    pub fn new(worker_id: WorkerId, running: Vec<VmKey>, healthy: bool) -> Self {
        Self {
            worker_id,
            running,
            healthy,
            vms: Vec::new(),
            host: HostSample::default(),
            latest: None,
        }
    }

    /// This heartbeat's report with what was measured before it: the
    /// counters of each VM still running, the host and the last sample.
    #[must_use]
    pub fn carry(mut self, previous: Self) -> Self {
        let mut measured = previous.vms;
        self.vms = self
            .vms
            .into_iter()
            .map(
                |vm| match measured.iter().position(|old| old.key() == vm.key()) {
                    Some(index) => vm.with_measured(measured.swap_remove(index)),
                    None => vm,
                },
            )
            .collect();
        self.host = previous.host;
        self.latest = previous.latest;
        self
    }

    /// The same report with `measured`, the newest sample pulled, and its
    /// serialized form `latest`.
    #[must_use]
    pub fn measured(mut self, measured: Vec<VmSample>, host: HostSample, latest: Vec<u8>) -> Self {
        let mut measured = measured;
        self.vms = self
            .vms
            .into_iter()
            .map(
                |vm| match measured.iter().position(|new| new.key() == vm.key()) {
                    Some(index) => vm.with_measured(measured.swap_remove(index)),
                    None => vm,
                },
            )
            .collect();
        self.host = host;
        self.latest = Some(latest);
        self
    }

    /// The last sample pulled, serialized.
    #[must_use]
    pub fn latest(&self) -> Option<&[u8]> {
        self.latest.as_deref()
    }

    /// The same report with what the worker measured.
    #[must_use]
    pub fn with_samples(mut self, vms: Vec<VmSample>, host: HostSample) -> Self {
        self.vms = vms;
        self.host = host;
        self
    }

    /// Each VM's status, IP and counters.
    #[must_use]
    pub fn vms(&self) -> &[VmSample] {
        &self.vms
    }

    /// The worker's host.
    #[must_use]
    pub fn host(&self) -> HostSample {
        self.host
    }

    /// Borrows the reporting worker id.
    #[must_use]
    pub fn worker_id(&self) -> &WorkerId {
        &self.worker_id
    }

    /// Borrows the worker-reported running VM keys.
    #[must_use]
    pub fn running(&self) -> &[VmKey] {
        &self.running
    }

    /// Returns whether the worker reported itself healthy.
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.healthy
    }
}

/// Per-worker status view for cluster snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerStatusView {
    worker_id: WorkerId,
    labels: Vec<String>,
    addr_hint: Option<String>,
    desired: Vec<VmKey>,
    reported: Option<ObservedReport>,
    up_to_date: bool,
}

impl WorkerStatusView {
    /// Builds a per-worker status view.
    #[must_use]
    pub fn new(
        worker_id: WorkerId,
        labels: Vec<String>,
        addr_hint: Option<String>,
        desired: Vec<VmKey>,
        reported: Option<ObservedReport>,
        up_to_date: bool,
    ) -> Self {
        Self {
            worker_id,
            labels,
            addr_hint,
            desired,
            reported,
            up_to_date,
        }
    }

    /// Borrows the worker id.
    #[must_use]
    pub fn worker_id(&self) -> &WorkerId {
        &self.worker_id
    }

    /// Borrows the declared scheduling labels.
    #[must_use]
    // Pull-domain read API: covered by unit tests; reserved for CLI views.
    #[allow(dead_code)]
    fn labels(&self) -> &[String] {
        &self.labels
    }

    /// Borrows the informational address hint, if any.
    #[must_use]
    // Pull-domain read API: covered by unit tests; reserved for CLI views.
    #[allow(dead_code)]
    fn addr_hint(&self) -> Option<&str> {
        self.addr_hint.as_deref()
    }

    /// Borrows the desired VM keys for the active generation.
    #[must_use]
    pub fn desired(&self) -> &[VmKey] {
        &self.desired
    }

    /// Borrows the last heartbeat report, if any.
    #[must_use]
    pub fn reported(&self) -> Option<&ObservedReport> {
        self.reported.as_ref()
    }

    /// Returns whether the worker is fully converged on the active
    /// generation (observed generation matches and reported running VMs
    /// equal the desired set, order-insensitively).
    #[must_use]
    pub fn is_up_to_date(&self) -> bool {
        self.up_to_date
    }
}

/// A scope's current generation, as `getClusterStatus` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentView {
    project: String,
    environment: String,
    generation: u64,
    revision: String,
    path: String,
    vms: u32,
}

impl DeploymentView {
    /// The project of the scope.
    #[must_use]
    pub fn project(&self) -> &str {
        &self.project
    }

    /// The environment of the scope.
    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// The current generation's number.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The revision the file was built from.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// The deployment file's store path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// How many VMs the file declares.
    #[must_use]
    pub fn vms(&self) -> u32 {
        self.vms
    }
}

/// Cluster-wide status snapshot served to read-only clients.
#[derive(Debug, Clone, PartialEq)]
pub struct ClusterSnapshot {
    total_workers: u32,
    up_to_date_workers: u32,
    workers: Vec<WorkerStatusView>,
    deployments: Vec<DeploymentView>,
}

impl ClusterSnapshot {
    /// Builds a cluster snapshot.
    #[must_use]
    pub fn new(
        total_workers: u32,
        up_to_date_workers: u32,
        workers: Vec<WorkerStatusView>,
        deployments: Vec<DeploymentView>,
    ) -> Self {
        Self {
            total_workers,
            up_to_date_workers,
            workers,
            deployments,
        }
    }

    /// Borrows the per-worker views in declared (sorted) order.
    #[must_use]
    pub fn workers(&self) -> &[WorkerStatusView] {
        &self.workers
    }

    /// Every scope's current generation, by project then environment.
    #[must_use]
    pub fn deployments(&self) -> &[DeploymentView] {
        &self.deployments
    }

    /// Returns the convergence percentage over declared workers: 0–100.
    /// With no declared workers there is nothing to converge, so 100.
    #[must_use]
    pub fn convergence_percent(&self) -> u32 {
        if self.total_workers == 0 {
            return 100;
        }
        (self.up_to_date_workers * 100) / self.total_workers
    }
}

/// A generation made current in a scope: what the node installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    generation: u64,
    path: String,
    /// The schema 3 JSON, already parsed once by the publisher.
    file: String,
}

impl Installed {
    /// Generation `generation` of the file `file` at store path `path`.
    #[must_use]
    pub fn new(generation: u64, path: String, file: String) -> Self {
        Self {
            generation,
            path,
            file,
        }
    }

    /// The generation's number in its scope.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The deployment file's store path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The deployment file.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The view `getClusterStatus` lists, from the parsed `model`.
    #[must_use]
    pub fn view(&self, model: &deployment::Model<'_>) -> DeploymentView {
        DeploymentView {
            project: String::from(model.project()),
            environment: String::from(model.environment()),
            generation: self.generation,
            revision: String::from(model.revision()),
            path: String::from(self.path.as_str()),
            vms: u32::try_from(model.placements().count()).unwrap_or(u32::MAX),
        }
    }
}

/// The status view of `installed`, or `None` when its file does not parse.
#[must_use]
pub fn deployment_view(installed: &Installed) -> Option<DeploymentView> {
    deployment::Model::parse(installed.file())
        .ok()
        .map(|model| installed.view(&model))
}

/// Events the RPC server forwards to the control-plane node.
#[derive(Debug)]
pub enum NodeEvent {
    /// Check a deployment file against every other scope's current file and
    /// the declared workers, before it is made current.
    Validate {
        /// The schema 3 JSON.
        file: String,
    },
    /// Make a generation its scope's current one (after `Validate`, or on
    /// startup from the profiles).
    Install(Installed),
    /// The steps publishing a file would take now, as text.
    Preview {
        /// The schema 3 JSON.
        file: String,
    },
    /// A CLI client requests the cluster snapshot.
    GetClusterStatus,
    /// A client requests the topology (`Master.getTopology`).
    GetTopology,
    /// A worker asks where the service with route host `host` runs
    /// (`Master.locate`).
    Locate { host: String },
    /// A CLI client requests one worker's snapshot.
    GetWorker {
        /// Requested worker id.
        worker_id: WorkerId,
    },
    /// A worker registered (schema 3): its `Common.Registration`, already
    /// read by `deployment::Worker::read`, as one serialized message.
    Register {
        /// Registering worker id.
        worker_id: WorkerId,
        /// The registration message.
        registration: Vec<u8>,
    },
    /// Samples pulled from a worker's `metrics(since)`, oldest first, and
    /// the newest serialized.
    Measured {
        /// The worker pulled.
        worker_id: WorkerId,
        /// Each sample, mapped.
        samples: Vec<Measured>,
        /// The newest sample as a `MetricsSample` message.
        latest: Vec<u8>,
    },
    /// A worker's runtime status: its `Common.Heartbeat`, already read by
    /// `deployment::Status::read`, as one serialized message, and the same
    /// heartbeat mapped with what was pulled back, for liveness and history.
    Heartbeat {
        /// Reporting worker id.
        worker_id: WorkerId,
        /// The heartbeat message.
        heartbeat: Vec<u8>,
        /// The mapped report.
        report: ObservedReport,
        /// The worker's inventory, when this heartbeat's version made the
        /// control plane pull it again, as one serialized message.
        inventory: Option<Vec<u8>>,
    },
    /// One round of device polls (`devices.rs`), every device configured.
    Devices(Vec<crate::devices::Device>),
    /// A config reload replaces the declared worker inventory.
    Redeclare {
        /// The complete new inventory, already validated.
        workers: Vec<DeclaredWorker>,
    },
    /// A dispatched command ended (the reconciler's executor).
    Executed {
        /// The command's id in the reconciler.
        id: u64,
        outcome: Outcome,
    },
    /// A worker's session ended with its connection.
    Disconnected { worker_id: WorkerId },
    /// Stop (or allow again) creating VMs on a worker (`Master.cordon`).
    Cordon { worker_id: WorkerId, cordoned: bool },
    /// Cordon a worker and name the VMs its files still place there
    /// (`Master.drain`).
    Drain { worker_id: WorkerId },
    /// Where each VM of a scope runs (`Master.pauseScope`).
    ScopeVms {
        project: String,
        environment: String,
    },
    /// An operator's command for one VM of a scope, encoded: a restart of
    /// `service`, or with none a delete (`restartService`, `recreateVm`).
    Operate {
        project: String,
        environment: String,
        vm: String,
        service: Option<String>,
    },
}

/// Typed replies, one per event variant in order.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeReply {
    /// The file can be made current; it is handed back.
    Valid(String),
    /// The generation is its scope's current one.
    Installed,
    /// The steps a preview would take.
    Plan(String),
    /// Cluster-wide snapshot.
    Cluster(ClusterSnapshot),
    /// The topology, as one serialized `Topology` message.
    Topology(Vec<u8>),
    /// Where a called service runs: its worker and that worker's ingress.
    Location { worker: String, ingress: String },
    /// One worker's view, or `None` when undeclared.
    Worker(Option<Box<WorkerStatusView>>),
    /// The declared inventory was replaced.
    Declared,
    /// A registration or heartbeat was kept.
    Reported,
    /// What an operator command did.
    Operated(String),
    /// A scope's VMs: (worker, VM key) each.
    Vms(Vec<(String, String)>),
    /// An operator's command, for `worker`'s session.
    Command { worker: String, command: Vec<u8> },
}

/// Node failures with operator-facing messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeError {
    /// The file does not parse, or does not fit with the other scopes and
    /// the workers.
    Invalid(String),
    /// A worker outside the declared inventory registered or reported.
    UnknownWorker(WorkerId),
}

impl Display for NodeError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::UnknownWorker(id) => write!(f, "worker {id} is not in the inventory"),
        }
    }
}

impl std::error::Error for NodeError {}

/// Failures sending a request to the node or awaiting its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    /// The node task is gone; the message could not be sent.
    Send,
    /// The node dropped the reply without answering.
    ReplyClosed,
}

impl Display for RequestError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Send => f.write_str("control plane node is not running"),
            Self::ReplyClosed => f.write_str("control plane node dropped the reply"),
        }
    }
}

impl std::error::Error for RequestError {}

/// Channel message pairing an event with its one-shot reply sender.
#[derive(Debug)]
pub struct NodeMessage {
    event: NodeEvent,
    sender: oneshot::Sender<Result<NodeReply, NodeError>>,
}

impl NodeMessage {
    /// Creates a message and the receiver awaiting its reply.
    #[must_use]
    fn new(event: NodeEvent) -> (NodeReceiver, Self) {
        let (sender, rx) = oneshot::channel();
        let msg = Self { event, sender };
        (NodeReceiver(rx), msg)
    }

    /// Answers the message with what `handle` makes of its event, which it
    /// receives by value; the reply is dropped when the requester is gone.
    pub fn answer(self, handle: impl FnOnce(NodeEvent) -> Result<NodeReply, NodeError>) {
        let _ = self.sender.send(handle(self.event));
    }
}

/// Receiver awaiting one node's reply.
#[derive(Debug)]
struct NodeReceiver(Receiver<Result<NodeReply, NodeError>>);

impl NodeReceiver {
    /// Awaits the node's reply.
    ///
    /// # Errors
    ///
    /// Returns the underlying `RecvError` when the node dropped the reply
    /// without answering.
    async fn recv(self) -> Result<Result<NodeReply, NodeError>, oneshot::error::RecvError> {
        self.0.await
    }
}

/// Cloneable sender half used by the server to talk to the node.
#[derive(Debug, Clone)]
pub struct NodeMessenger(Sender<NodeMessage>);

impl NodeMessenger {
    /// Sends an event and awaits the node's typed reply.
    ///
    /// The outer `Result` reports transport health; an `Ok(Err(_))` inner
    /// value is the node's business-logic rejection (mapped to Cap'n Proto
    /// errors by the server).
    ///
    /// # Errors
    ///
    /// Returns `RequestError::Send` when the node task is gone, or
    /// `RequestError::ReplyClosed` when it dropped the reply.
    pub async fn request(
        &self,
        event: NodeEvent,
    ) -> Result<Result<NodeReply, NodeError>, RequestError> {
        let (receiver, message) = NodeMessage::new(event);
        self.0.send(message).await.map_err(|_| RequestError::Send)?;
        receiver.recv().await.map_err(|_| RequestError::ReplyClosed)
    }
}

impl From<Sender<NodeMessage>> for NodeMessenger {
    fn from(value: Sender<NodeMessage>) -> Self {
        Self(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{NodeError, RequestError};
    use crate::registry::WorkerId;

    #[test]
    fn error_messages_name_the_offending_values() {
        assert_eq!(
            format!(
                "{}",
                NodeError::UnknownWorker(WorkerId::new("ghost").expect("valid"))
            ),
            "worker ghost is not in the inventory"
        );
        assert_eq!(
            format!("{}", RequestError::Send),
            "control plane node is not running"
        );
        assert_eq!(
            format!("{}", RequestError::ReplyClosed),
            "control plane node dropped the reply"
        );
    }
}
