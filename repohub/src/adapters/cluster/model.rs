//! What repohub reads from the control plane, owned so it can leave the
//! client's thread. Each type reads itself from its Cap'n Proto reader;
//! optional numbers arrive as 0 and optional texts as "" (see
//! `commands/schema/history.capnp`).

use commands::{common_capnp, history_capnp, worker_capnp};

fn text(reader: capnp::Result<capnp::text::Reader<'_>>) -> capnp::Result<String> {
    reader?
        .to_string()
        .map_err(|err| capnp::Error::failed(format!("invalid utf-8 text field: {err}")))
}

fn optional(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// The control plane now: every scope's current generation, and every
/// worker and VM.
#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    convergence_percent: u32,
    workers: Vec<WorkerState>,
    vms: Vec<VmState>,
    deployments: Vec<ScopeState>,
}

impl Cluster {
    /// Reads `getClusterStatus`'s answer.
    ///
    /// # Errors
    ///
    /// When the message is malformed.
    pub fn read(reader: common_capnp::cluster_status::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            convergence_percent: reader.get_convergence_percent(),
            workers: reader
                .get_workers()?
                .iter()
                .map(WorkerState::read)
                .collect::<capnp::Result<_>>()?,
            vms: reader
                .get_vms()?
                .iter()
                .map(VmState::read)
                .collect::<capnp::Result<_>>()?,
            deployments: reader
                .get_deployments()?
                .iter()
                .map(ScopeState::read)
                .collect::<capnp::Result<_>>()?,
        })
    }

    #[must_use]
    pub fn convergence_percent(&self) -> u32 {
        self.convergence_percent
    }

    #[must_use]
    pub fn workers(&self) -> &[WorkerState] {
        &self.workers
    }

    #[must_use]
    pub fn vms(&self) -> &[VmState] {
        &self.vms
    }

    #[must_use]
    pub fn deployments(&self) -> &[ScopeState] {
        &self.deployments
    }
}

/// One scope's current generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeState {
    project: String,
    environment: String,
    generation: u64,
    revision: String,
    /// The deployment file's store path.
    path: String,
    vms: u32,
}

impl ScopeState {
    fn read(reader: common_capnp::deployment_status::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            project: text(reader.get_project())?,
            environment: text(reader.get_environment())?,
            generation: reader.get_generation(),
            revision: text(reader.get_revision())?,
            path: text(reader.get_store_path())?,
            vms: reader.get_vms(),
        })
    }

    #[must_use]
    pub fn project(&self) -> &str {
        &self.project
    }

    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn vms(&self) -> u32 {
        self.vms
    }
}

/// One declared worker and its host.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerState {
    id: String,
    /// Whether it has sent a heartbeat.
    healthy: bool,
    up_to_date: bool,
    running: u32,
    mem_total: u64,
    mem_available: u64,
    load1: f32,
    cpus: u32,
}

impl WorkerState {
    fn read(reader: common_capnp::worker_status::Reader<'_>) -> capnp::Result<Self> {
        let metrics = reader.get_metrics()?;
        Ok(Self {
            id: text(reader.get_id())?,
            healthy: reader.get_healthy(),
            up_to_date: reader.get_up_to_date(),
            running: reader.get_running_vms(),
            mem_total: metrics.get_mem_total(),
            mem_available: metrics.get_mem_available(),
            load1: metrics.get_load1(),
            cpus: metrics.get_cpus(),
        })
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn healthy(&self) -> bool {
        self.healthy
    }

    #[must_use]
    pub fn up_to_date(&self) -> bool {
        self.up_to_date
    }

    #[must_use]
    pub fn running(&self) -> u32 {
        self.running
    }

    #[must_use]
    pub fn mem_total(&self) -> u64 {
        self.mem_total
    }

    #[must_use]
    pub fn mem_available(&self) -> u64 {
        self.mem_available
    }

    #[must_use]
    pub fn load1(&self) -> f32 {
        self.load1
    }

    #[must_use]
    pub fn cpus(&self) -> u32 {
        self.cpus
    }
}

/// A VM a worker should run ("pending" until reported) or reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmState {
    id: String,
    worker: String,
    status: String,
    ip: String,
    uptime: u64,
    /// Whether the active generation wants it on this worker.
    desired: bool,
    counters: Counters,
    /// Each checked service's last result.
    health: Vec<ServiceHealth>,
    /// The worker proxy's counters per path.
    requests: Vec<EndpointStats>,
}

impl VmState {
    fn read(reader: common_capnp::vm_status::Reader<'_>) -> capnp::Result<Self> {
        let metrics = reader.get_metrics()?;
        Ok(Self {
            id: text(reader.get_id())?,
            worker: text(reader.get_worker_id())?,
            status: text(reader.get_status())?,
            ip: text(reader.get_ip())?,
            uptime: reader.get_uptime(),
            desired: reader.get_desired(),
            counters: Counters {
                cpu_ms: metrics.get_cpu_ms(),
                rss_bytes: metrics.get_memory_usage(),
                net_rx: metrics.get_network_rx_bytes(),
                net_tx: metrics.get_network_tx_bytes(),
                disk_read: metrics.get_disk_read_bytes(),
                disk_write: metrics.get_disk_write_bytes(),
            },
            health: reader
                .get_health()?
                .iter()
                .map(ServiceHealth::read)
                .collect::<capnp::Result<_>>()?,
            requests: reader
                .get_requests()?
                .iter()
                .map(EndpointStats::read)
                .collect::<capnp::Result<_>>()?,
        })
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn worker(&self) -> &str {
        &self.worker
    }

    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    #[must_use]
    pub fn ip(&self) -> &str {
        &self.ip
    }

    #[must_use]
    pub fn uptime(&self) -> u64 {
        self.uptime
    }

    #[must_use]
    pub fn desired(&self) -> bool {
        self.desired
    }

    #[must_use]
    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    #[must_use]
    pub fn health(&self) -> &[ServiceHealth] {
        &self.health
    }

    #[must_use]
    pub fn requests(&self) -> &[EndpointStats] {
        &self.requests
    }
}

/// A VM's counters, cumulative since it started: rates come from two
/// readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counters {
    cpu_ms: u64,
    rss_bytes: u64,
    net_rx: u64,
    net_tx: u64,
    disk_read: u64,
    disk_write: u64,
}

impl Counters {
    #[must_use]
    pub fn cpu_ms(&self) -> u64 {
        self.cpu_ms
    }

    #[must_use]
    pub fn rss_bytes(&self) -> u64 {
        self.rss_bytes
    }

    #[must_use]
    pub fn net_rx(&self) -> u64 {
        self.net_rx
    }

    #[must_use]
    pub fn net_tx(&self) -> u64 {
        self.net_tx
    }

    #[must_use]
    pub fn disk_read(&self) -> u64 {
        self.disk_read
    }

    #[must_use]
    pub fn disk_write(&self) -> u64 {
        self.disk_write
    }
}

/// A generation the control plane published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationRecord {
    generation: u64,
    /// `<project>/<environment>`.
    scope: String,
    revision: String,
    /// The deployment file's store path.
    path: String,
    at: i64,
}

impl GenerationRecord {
    /// Reads one item of `getGenerations`.
    ///
    /// # Errors
    ///
    /// When the message is malformed.
    pub fn read(reader: history_capnp::generation_record::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            generation: reader.get_generation(),
            scope: text(reader.get_scope())?,
            revision: text(reader.get_revision())?,
            path: text(reader.get_path())?,
            at: reader.get_at(),
        })
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn scope(&self) -> &str {
        &self.scope
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }
}

/// A change the control plane saw: `worker_seen`, `vm_started`, `vm_failed`,
/// `vm_recovered`, `vm_gone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterEvent {
    id: i64,
    at: i64,
    kind: String,
    worker: String,
    vm: Option<String>,
    generation: u64,
    detail: Option<String>,
}

impl ClusterEvent {
    /// Reads one item of `getEvents`.
    ///
    /// # Errors
    ///
    /// When the message is malformed.
    pub fn read(reader: history_capnp::cluster_event::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            id: reader.get_id(),
            at: reader.get_at(),
            kind: text(reader.get_kind())?,
            worker: text(reader.get_worker())?,
            vm: optional(text(reader.get_vm())?),
            generation: reader.get_generation(),
            detail: optional(text(reader.get_detail())?),
        })
    }

    #[must_use]
    pub fn id(&self) -> i64 {
        self.id
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }

    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    #[must_use]
    pub fn worker(&self) -> &str {
        &self.worker
    }

    #[must_use]
    pub fn vm(&self) -> Option<&str> {
        self.vm.as_deref()
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

/// A worker's host at one point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HostPoint {
    at: i64,
    mem_total: u64,
    mem_available: u64,
    load1: f32,
    cpus: u32,
}

impl HostPoint {
    /// Reads one point of `getWorkerSeries`.
    #[must_use]
    pub fn read(reader: history_capnp::host_point::Reader<'_>) -> Self {
        Self {
            at: reader.get_at(),
            mem_total: reader.get_mem_total(),
            mem_available: reader.get_mem_available(),
            load1: reader.get_load1(),
            cpus: reader.get_cpus(),
        }
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }

    #[must_use]
    pub fn mem_total(&self) -> u64 {
        self.mem_total
    }

    #[must_use]
    pub fn mem_available(&self) -> u64 {
        self.mem_available
    }

    #[must_use]
    pub fn load1(&self) -> f32 {
        self.load1
    }

    #[must_use]
    pub fn cpus(&self) -> u32 {
        self.cpus
    }
}

/// A VM at one point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmPoint {
    at: i64,
    status: String,
    uptime: u64,
    counters: Counters,
}

impl VmPoint {
    /// Reads one point of `getVmSeries`.
    ///
    /// # Errors
    ///
    /// When the message is malformed.
    pub fn read(reader: history_capnp::vm_point::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            at: reader.get_at(),
            status: text(reader.get_status())?,
            uptime: reader.get_uptime(),
            counters: Counters {
                cpu_ms: reader.get_cpu_ms(),
                rss_bytes: reader.get_rss_bytes(),
                net_rx: reader.get_net_rx(),
                net_tx: reader.get_net_tx(),
                disk_read: reader.get_disk_read(),
                disk_write: reader.get_disk_write(),
            },
        })
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }

    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    #[must_use]
    pub fn uptime(&self) -> u64 {
        self.uptime
    }

    #[must_use]
    pub fn counters(&self) -> &Counters {
        &self.counters
    }
}

/// One service's last health check, run in the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHealth {
    service: String,
    /// "passing", "retrying" or "failing".
    status: String,
    /// Consecutive failed checks.
    failures: u32,
    /// Unix seconds, the guest's clock.
    checked_at: i64,
    output: String,
}

impl ServiceHealth {
    fn read(reader: common_capnp::service_health::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            service: text(reader.get_service())?,
            status: text(reader.get_status())?,
            failures: reader.get_failures(),
            checked_at: reader.get_checked_at(),
            output: text(reader.get_output())?,
        })
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    #[must_use]
    pub fn failures(&self) -> u32 {
        self.failures
    }

    #[must_use]
    pub fn checked_at(&self) -> i64 {
        self.checked_at
    }

    #[must_use]
    pub fn output(&self) -> &str {
        &self.output
    }
}

/// Requests the worker's proxy forwarded to one path, cumulative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointStats {
    path: String,
    requests: u64,
    /// 4xx.
    client_errors: u64,
    /// 5xx and upstream failures.
    server_errors: u64,
    latency_ms_sum: u64,
    latency_ms_max: u64,
}

impl EndpointStats {
    fn read(reader: common_capnp::endpoint_stats::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            path: text(reader.get_path())?,
            requests: reader.get_requests(),
            client_errors: reader.get_client_errors(),
            server_errors: reader.get_server_errors(),
            latency_ms_sum: reader.get_latency_ms_sum(),
            latency_ms_max: reader.get_latency_ms_max(),
        })
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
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
}

/// A VM's proxied requests at one point, summed over paths; cumulative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestPoint {
    at: i64,
    requests: u64,
    client_errors: u64,
    server_errors: u64,
    latency_ms_sum: u64,
}

impl RequestPoint {
    /// Reads one point of `getRequestSeries`.
    #[must_use]
    pub fn read(reader: history_capnp::request_point::Reader<'_>) -> Self {
        Self {
            at: reader.get_at(),
            requests: reader.get_requests(),
            client_errors: reader.get_client_errors(),
            server_errors: reader.get_server_errors(),
            latency_ms_sum: reader.get_latency_ms_sum(),
        }
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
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
}

/// Entries of a VM's journal, as its worker keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPage {
    lines: Vec<LogLine>,
    /// Pass as `after` to read on.
    next: u64,
    /// Entries after the asked seq were already gone from the worker.
    dropped: bool,
}

impl LogPage {
    /// Reads `readLogs`'s answer.
    ///
    /// # Errors
    ///
    /// When the message is malformed.
    pub fn read(
        reader: worker_capnp::worker::read_logs_results::Reader<'_, capnp::any_pointer::Owned>,
    ) -> capnp::Result<Self> {
        Ok(Self {
            lines: reader
                .get_entries()?
                .iter()
                .map(LogLine::read)
                .collect::<capnp::Result<_>>()?,
            next: reader.get_next(),
            dropped: reader.get_dropped(),
        })
    }

    #[must_use]
    pub fn lines(&self) -> &[LogLine] {
        &self.lines
    }

    #[must_use]
    pub fn next(&self) -> u64 {
        self.next
    }

    #[must_use]
    pub fn dropped(&self) -> bool {
        self.dropped
    }
}

/// One journal entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    seq: u64,
    /// Unix microseconds, the guest's clock.
    at_us: i64,
    /// The systemd unit, or the syslog identifier.
    unit: String,
    /// 0 emerg .. 7 debug.
    priority: u8,
    message: String,
}

impl LogLine {
    fn read(reader: common_capnp::log_entry::Reader<'_>) -> capnp::Result<Self> {
        Ok(Self {
            seq: reader.get_seq(),
            at_us: reader.get_at(),
            unit: text(reader.get_unit())?,
            priority: reader.get_priority(),
            message: text(reader.get_message())?,
        })
    }

    #[must_use]
    pub fn seq(&self) -> u64 {
        self.seq
    }

    #[must_use]
    pub fn at_us(&self) -> i64 {
        self.at_us
    }

    #[must_use]
    pub fn unit(&self) -> &str {
        &self.unit
    }

    #[must_use]
    pub fn priority(&self) -> u8 {
        self.priority
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}
