use std::time::Duration;

use serde::de::DeserializeOwned;
use service_runtime::{RuntimeError, Systemd};
use tokio::sync::watch;

use super::{Error, supervisor::CreateCommand};
use crate::guest::{EndpointStats, LogPage, Span};
use crate::ingress::IngressRoute;

/// Creates VMs on one backend (cloud-hypervisor in production, a fake in tests).
pub trait Factory: Clone + 'static + std::fmt::Debug {
    type VmHandle: Handle + Send + 'static + Sync;
    type Config: DeserializeOwned + std::fmt::Debug;

    /// The capnp backend config type that parameterizes `VmSpec(BackendConfig)` on the wire.
    type BackendConfig: ::capnp::traits::Owned + 'static;

    /// Domain type extracted from the wire format. Each backend defines how to convert
    /// from `vm_spec::Reader<'a, Self::BackendConfig>` into this type.
    type CreateVmSpec<'a>: TryFrom<
            commands::common_capnp::vm_spec::Reader<'a, Self::BackendConfig>,
            Error = capnp::Error,
        > + Spec<'a>;

    /// Creates the VM `source` describes, not booted yet; the [`Ready`]
    /// turns true once its guest is up.
    fn create_vm(
        &self,
        source: Self::CreateVmSpec<'_>,
    ) -> impl Future<Output = Result<(CreateCommand<Self>, Ready), Error>>
    where
        Self: Sized;

    /// How far a VM may grow live on this worker. Backends without hotplug
    /// keep the default (none: any resize is a replace).
    fn ceiling(&self) -> Ceiling {
        Ceiling::new(0, 0)
    }

    /// The bridge and IP pool its VMs use; none for backends without one.
    fn subnet(&self) -> Option<&Subnet> {
        None
    }

    /// Sets `cpus` and `memory_mib` in a stored spec's backend config, so a
    /// restored VM boots at the size it was resized to.
    ///
    /// # Errors
    ///
    /// When the backend config can't be read.
    fn resize_spec(
        spec: <Self::BackendConfig as capnp::traits::Owned>::Builder<'_>,
        cpus: u32,
        memory_mib: u64,
    ) -> capnp::Result<()> {
        let _ = (spec, cpus, memory_mib);
        Ok(())
    }
}

/// What the worker reads from a backend's creation spec besides the VM itself.
pub trait Spec<'a> {
    /// Each volume's virtio serial and mount point in the guest.
    fn volumes(&self) -> Vec<(&'a str, &'a str)> {
        Vec::new()
    }

    /// The store paths the VM boots from, realised before creating it.
    fn store_paths(&self) -> Vec<&str> {
        Vec::new()
    }
}

/// The bridge VMs' TAPs join and the pool their IPs are leased from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subnet {
    bridge: String,
    gateway: std::net::Ipv4Addr,
    first: std::net::Ipv4Addr,
    last: std::net::Ipv4Addr,
    netmask: std::net::Ipv4Addr,
}

impl Subnet {
    #[must_use]
    pub fn new(
        bridge: String,
        gateway: std::net::Ipv4Addr,
        (first, last): (std::net::Ipv4Addr, std::net::Ipv4Addr),
        netmask: std::net::Ipv4Addr,
    ) -> Self {
        Self {
            bridge,
            gateway,
            first,
            last,
            netmask,
        }
    }
    #[must_use]
    pub fn bridge(&self) -> &str {
        &self.bridge
    }
    #[must_use]
    pub fn gateway(&self) -> std::net::Ipv4Addr {
        self.gateway
    }
    #[must_use]
    pub fn first(&self) -> std::net::Ipv4Addr {
        self.first
    }
    #[must_use]
    pub fn last(&self) -> std::net::Ipv4Addr {
        self.last
    }
    #[must_use]
    pub fn netmask(&self) -> std::net::Ipv4Addr {
        self.netmask
    }
}

/// How far a VM may grow live: the hotplug room it boots with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ceiling {
    cpus: u32,
    memory_mib: u64,
}

impl Ceiling {
    #[must_use]
    pub fn new(cpus: u32, memory_mib: u64) -> Self {
        Self { cpus, memory_mib }
    }

    #[must_use]
    pub fn cpus(self) -> u32 {
        self.cpus
    }

    #[must_use]
    pub fn memory_mib(self) -> u64 {
        self.memory_mib
    }
}

/// A VM's identity (`Labels`), owned by its handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labels {
    project: String,
    environment: String,
    vm: String,
}

impl Labels {
    #[must_use]
    pub fn new(project: String, environment: String, vm: String) -> Self {
        Self {
            project,
            environment,
            vm,
        }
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
    pub fn vm(&self) -> &str {
        &self.vm
    }
}

/// A VM's network identity on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Network<'a> {
    tap: &'a str,
    mac: &'a str,
    bridge: &'a str,
}

impl<'a> Network<'a> {
    #[must_use]
    pub fn new(tap: &'a str, mac: &'a str, bridge: &'a str) -> Self {
        Self { tap, mac, bridge }
    }

    #[must_use]
    pub fn tap(&self) -> &'a str {
        self.tap
    }

    #[must_use]
    pub fn mac(&self) -> &'a str {
        self.mac
    }

    #[must_use]
    pub fn bridge(&self) -> &'a str {
        self.bridge
    }
}

/// Turns true once the VM's guest said it is up (systemd's `READY=1`).
#[derive(Debug)]
pub struct Ready(watch::Receiver<bool>);

impl Ready {
    #[must_use]
    pub fn new(receiver: watch::Receiver<bool>) -> Self {
        Self(receiver)
    }

    /// Already up: backends without a ready signal.
    #[cfg(test)]
    #[must_use]
    pub fn now() -> Self {
        Self(watch::channel(true).1)
    }

    /// Whether the guest came up within `timeout`.
    pub async fn wait(mut self, timeout: Duration) -> bool {
        matches!(
            tokio::time::timeout(timeout, self.0.wait_for(|ready| *ready)).await,
            Ok(Ok(_))
        )
    }
}

/// Point-in-time resource sample of one VM. Counters are cumulative; the
/// console derives rates from consecutive samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VmStats {
    uptime_s: u64,
    cpu_ms: u64,
    rss_bytes: u64,
    net_rx: u64,
    net_tx: u64,
    disk_read: u64,
    disk_write: u64,
}

impl VmStats {
    /// Process-level sample (uptime, VMM CPU time, VMM resident memory).
    #[must_use]
    pub fn new(uptime_s: u64, cpu_ms: u64, rss_bytes: u64) -> Self {
        Self {
            uptime_s,
            cpu_ms,
            rss_bytes,
            ..Self::default()
        }
    }

    /// Adds guest device counters (bytes).
    #[must_use]
    pub fn with_counters(
        mut self,
        net_rx: u64,
        net_tx: u64,
        disk_read: u64,
        disk_write: u64,
    ) -> Self {
        self.net_rx = net_rx;
        self.net_tx = net_tx;
        self.disk_read = disk_read;
        self.disk_write = disk_write;
        self
    }

    #[must_use]
    pub fn uptime_s(&self) -> u64 {
        self.uptime_s
    }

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

#[derive(Debug)]
pub enum HandleError {
    Start(String),
    Cleanup(String),
    Lifecycle(String),
}

impl std::fmt::Display for HandleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HandleError::Start(msg) => write!(f, "start failed: {msg}"),
            HandleError::Cleanup(msg) => write!(f, "cleanup failed: {msg}"),
            HandleError::Lifecycle(msg) => write!(f, "lifecycle call failed: {msg}"),
        }
    }
}

impl std::error::Error for HandleError {}

/// One VM a backend runs.
pub trait Handle
where
    Self: Sized,
{
    fn ip(&self) -> &str;

    /// Resource sample written in the worker state lines. Backends without
    /// metrics keep the default (all zeros).
    fn stats(&self) -> impl Future<Output = VmStats> + Send;

    fn start(&self) -> impl Future<Output = Result<(), HandleError>> + Send;

    fn delete(self) -> impl Future<Output = Result<(), HandleError>> + Send;

    fn health(&self) -> impl Future<Output = Result<(), HandleError>> + Send;

    /// Pause a running VM.
    fn pause(&self) -> impl Future<Output = Result<(), HandleError>> + Send;

    /// Resume a previously paused VM.
    fn resume(&self) -> impl Future<Output = Result<(), HandleError>> + Send;

    /// Hands `read` up to `limit` journal entries after `after`, only of
    /// `service` when given. Backends without a guest channel keep the
    /// default (none).
    fn with_logs<R>(
        &self,
        after: u64,
        limit: usize,
        service: Option<&str>,
        read: impl FnOnce(LogPage<'_>) -> R,
    ) -> R {
        let _ = (limit, service);
        read(LogPage::empty(after))
    }

    /// Counts one request the proxy forwarded to the VM.
    fn record_request(&self, path: &str, status: u16, latency_ms: u64) {
        let _ = (path, status, latency_ms);
    }

    /// The proxy's counters per path.
    fn requests(&self) -> Vec<(String, EndpointStats)> {
        Vec::new()
    }

    /// Span counters from the VM's logs, per `<kind> <caller> -> <callee>`.
    fn spans(&self) -> Vec<(String, EndpointStats)> {
        Vec::new()
    }

    /// Adds the VM's kept spans of `trace_id` to `out`.
    fn trace(&self, trace_id: &str, out: &mut Vec<Span>) {
        let _ = (trace_id, out);
    }

    /// The route for requests to `host`, if this VM serves it. Backends
    /// without routes keep the default (none).
    fn route(&self, host: &str) -> Option<IngressRoute> {
        let _ = host;
        None
    }

    /// Replaces the routes of `service` with `routes`.
    fn set_routes(&self, service: &str, routes: Vec<IngressRoute>) {
        let _ = (service, routes);
    }

    /// The VM's identity, from its spec.
    fn labels(&self) -> Option<&Labels> {
        None
    }

    /// The VM's network identity on the host.
    fn network(&self) -> Option<Network<'_>> {
        None
    }

    /// Whether an operator paused the VM (`pauseVm`); a paused VM is
    /// reported `paused` and its services are not read.
    fn paused(&self) -> bool {
        false
    }

    /// A snapshot of the VM, paused for it; returns the directory written.
    fn snapshot(&self) -> impl Future<Output = Result<std::path::PathBuf, HandleError>> + Send {
        async { Err(HandleError::Lifecycle(String::from("snapshot unsupported"))) }
    }

    /// A copy of the VM's volumes, paused for it; returns the directory.
    fn backup(&self) -> impl Future<Output = Result<std::path::PathBuf, HandleError>> + Send {
        async {
            Err(HandleError::Lifecycle(String::from(
                "disk backup unsupported",
            )))
        }
    }

    /// Grows or shrinks the running VM within its ceiling.
    fn resize(
        &self,
        cpus: u32,
        memory_bytes: u64,
    ) -> impl Future<Output = Result<(), HandleError>> + Send {
        let _ = (cpus, memory_bytes);
        async { Err(HandleError::Lifecycle(String::from("resize unsupported"))) }
    }

    /// A connection to the guest's systemd, which runs the VM's services.
    fn services(&self) -> impl Future<Output = Result<Systemd, RuntimeError>> + Send {
        async {
            Err(RuntimeError::Connect(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no guest bus",
            )))
        }
    }
}
