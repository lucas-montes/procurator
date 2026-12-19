//! What a service runtime does, whatever runs the units.

use std::fmt;
use std::future::Future;

use futures::Stream;

/// One service, as the runtime runs it: the unit `<name>.service`.
#[derive(Debug, Clone, Copy)]
pub struct UnitSpec<'a> {
    name: &'a str,
    command: &'a [&'a str],
    config: Option<&'a str>,
    reload: Reload,
    credentials: &'a [Credential<'a>],
}

impl<'a> UnitSpec<'a> {
    /// The service `name` running `command` (argv; `command[0]` an absolute
    /// path). The token `${config}` in `command` becomes the service's
    /// stable config path, a link to `config`.
    #[must_use]
    pub fn new(
        name: &'a str,
        command: &'a [&'a str],
        config: Option<&'a str>,
        reload: Reload,
        credentials: &'a [Credential<'a>],
    ) -> Self {
        Self {
            name,
            command,
            config,
            reload,
            credentials,
        }
    }

    #[must_use]
    pub fn name(&self) -> &'a str {
        self.name
    }

    #[must_use]
    pub fn command(&self) -> &'a [&'a str] {
        self.command
    }

    #[must_use]
    pub fn config(&self) -> Option<&'a str> {
        self.config
    }

    #[must_use]
    pub fn reload(&self) -> Reload {
        self.reload
    }

    #[must_use]
    pub fn credentials(&self) -> &'a [Credential<'a>] {
        self.credentials
    }
}

/// What a config change does to a running service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    /// Stop it and start it again.
    Restart,
    /// Send it this signal (`SIGHUP`, `SIGUSR1` or `SIGUSR2`).
    Signal(i32),
}

/// A secret the service reads at `$CREDENTIALS_DIRECTORY/<name>`. Set in
/// memory on the unit, never written to disk.
#[derive(Debug, Clone, Copy)]
pub struct Credential<'a> {
    name: &'a str,
    value: &'a [u8],
}

impl<'a> Credential<'a> {
    #[must_use]
    pub fn new(name: &'a str, value: &'a [u8]) -> Self {
        Self { name, value }
    }

    #[must_use]
    pub fn name(&self) -> &'a str {
        self.name
    }

    #[must_use]
    pub fn value(&self) -> &'a [u8] {
        self.value
    }
}

/// How `apply` brings a service to its spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Start it; it must not be running.
    Start,
    /// Stop it if it runs, then start it with the spec.
    Restart,
    /// Point its config link at the spec's config, then do what its
    /// `reload` says.
    Reload,
}

/// A unit's state, as systemd reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitStatus {
    name: String,
    /// `active`, `reloading`, `inactive`, `failed`, `activating` or
    /// `deactivating`.
    active: String,
    /// The unit type's own state, e.g. `running`, `exited`, `dead`.
    sub: String,
}

impl UnitStatus {
    #[must_use]
    pub fn new(name: String, active: String, sub: String) -> Self {
        Self { name, active, sub }
    }

    /// The unit's name, e.g. `web.service`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn active(&self) -> &str {
        &self.active
    }

    #[must_use]
    pub fn sub(&self) -> &str {
        &self.sub
    }
}

/// systemd's accounting for one unit (`DefaultIPAccounting`,
/// `DefaultMemoryAccounting` and `DefaultIOAccounting` on). A counter
/// systemd does not track reads as `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitMetrics {
    cpu_nsec: Option<u64>,
    memory_bytes: Option<u64>,
    memory_peak_bytes: Option<u64>,
    ip_ingress_bytes: Option<u64>,
    ip_egress_bytes: Option<u64>,
    io_read_bytes: Option<u64>,
    io_write_bytes: Option<u64>,
    tasks: Option<u64>,
    restarts: u32,
    ip_ingress_packets: Option<u64>,
    ip_egress_packets: Option<u64>,
    /// systemd's `Result`: `success`, `exit-code`, `signal`, `oom-kill`, …
    result: String,
    /// The main process's last exit status.
    exit_status: i32,
}

impl UnitMetrics {
    /// Every counter, as systemd reports it: `u64::MAX` means not tracked.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        cpu_nsec: u64,
        memory_bytes: u64,
        memory_peak_bytes: u64,
        ip_ingress_bytes: u64,
        ip_egress_bytes: u64,
        io_read_bytes: u64,
        io_write_bytes: u64,
        tasks: u64,
        restarts: u32,
    ) -> Self {
        let tracked = |value: u64| (value != u64::MAX).then_some(value);
        Self {
            cpu_nsec: tracked(cpu_nsec),
            memory_bytes: tracked(memory_bytes),
            memory_peak_bytes: tracked(memory_peak_bytes),
            ip_ingress_bytes: tracked(ip_ingress_bytes),
            ip_egress_bytes: tracked(ip_egress_bytes),
            io_read_bytes: tracked(io_read_bytes),
            io_write_bytes: tracked(io_write_bytes),
            tasks: tracked(tasks),
            restarts,
            ip_ingress_packets: None,
            ip_egress_packets: None,
            result: String::new(),
            exit_status: 0,
        }
    }

    /// Adds the IP packet counters (`u64::MAX`: not tracked) and how the
    /// main process last ended.
    #[must_use]
    pub fn with_outcome(
        mut self,
        ip_ingress_packets: u64,
        ip_egress_packets: u64,
        result: String,
        exit_status: i32,
    ) -> Self {
        let tracked = |value: u64| (value != u64::MAX).then_some(value);
        self.ip_ingress_packets = tracked(ip_ingress_packets);
        self.ip_egress_packets = tracked(ip_egress_packets);
        self.result = result;
        self.exit_status = exit_status;
        self
    }

    #[must_use]
    pub fn ip_ingress_packets(&self) -> Option<u64> {
        self.ip_ingress_packets
    }

    #[must_use]
    pub fn ip_egress_packets(&self) -> Option<u64> {
        self.ip_egress_packets
    }

    #[must_use]
    pub fn result(&self) -> &str {
        &self.result
    }

    #[must_use]
    pub fn exit_status(&self) -> i32 {
        self.exit_status
    }

    #[must_use]
    pub fn cpu_nsec(&self) -> Option<u64> {
        self.cpu_nsec
    }

    #[must_use]
    pub fn memory_bytes(&self) -> Option<u64> {
        self.memory_bytes
    }

    #[must_use]
    pub fn memory_peak_bytes(&self) -> Option<u64> {
        self.memory_peak_bytes
    }

    #[must_use]
    pub fn ip_ingress_bytes(&self) -> Option<u64> {
        self.ip_ingress_bytes
    }

    #[must_use]
    pub fn ip_egress_bytes(&self) -> Option<u64> {
        self.ip_egress_bytes
    }

    #[must_use]
    pub fn io_read_bytes(&self) -> Option<u64> {
        self.io_read_bytes
    }

    #[must_use]
    pub fn io_write_bytes(&self) -> Option<u64> {
        self.io_write_bytes
    }

    #[must_use]
    pub fn tasks(&self) -> Option<u64> {
        self.tasks
    }

    #[must_use]
    pub fn restarts(&self) -> u32 {
        self.restarts
    }
}

/// Why a runtime call failed.
#[derive(Debug)]
pub enum RuntimeError {
    /// The VM's vsock socket could not be reached.
    Connect(std::io::Error),
    /// cloud-hypervisor refused the vsock `CONNECT`.
    Handshake(String),
    /// systemd answered with an error.
    Bus(zbus::Error),
    /// A job ended without success: (unit, systemd's job result).
    Job(String, String),
    /// A job or an unload took too long: the unit.
    Timeout(String),
    /// A spec systemd cannot run.
    Spec(String),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(error) => write!(f, "vsock connect: {error}"),
            Self::Handshake(line) => write!(f, "vsock handshake: {line}"),
            Self::Bus(error) => write!(f, "systemd: {error}"),
            Self::Job(unit, result) => write!(f, "{unit}: job {result}"),
            Self::Timeout(unit) => write!(f, "{unit}: timed out"),
            Self::Spec(reason) => write!(f, "spec: {reason}"),
        }
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(error) => Some(error),
            Self::Bus(error) => Some(error),
            Self::Handshake(_) | Self::Job(..) | Self::Timeout(_) | Self::Spec(_) => None,
        }
    }
}

impl From<zbus::Error> for RuntimeError {
    fn from(error: zbus::Error) -> Self {
        Self::Bus(error)
    }
}

impl From<zbus::fdo::Error> for RuntimeError {
    fn from(error: zbus::fdo::Error) -> Self {
        Self::Bus(error.into())
    }
}

/// Runs services as units.
pub trait ServiceRuntime {
    /// Brings `unit` to its spec by `action`.
    fn apply(
        &self,
        unit: &UnitSpec<'_>,
        action: Action,
    ) -> impl Future<Output = Result<(), RuntimeError>>;

    /// Stops the service `name` and unloads it. Absent is fine.
    fn stop(&self, name: &str) -> impl Future<Output = Result<(), RuntimeError>>;

    /// The state of service `name`; `None` when it is not loaded.
    fn status(&self, name: &str) -> impl Future<Output = Result<Option<UnitStatus>, RuntimeError>>;

    /// Every service this runtime started that is loaded now.
    fn units(&self) -> impl Future<Output = Result<Vec<UnitStatus>, RuntimeError>>;

    /// Makes the volume with virtio `serial` available at `mount`: formats
    /// it (ext4) when it holds no filesystem yet, then mounts it.
    fn mount_volume(
        &self,
        serial: &str,
        mount: &str,
    ) -> impl Future<Output = Result<(), RuntimeError>>;

    /// systemd's accounting for service `name`.
    fn metrics(&self, name: &str) -> impl Future<Output = Result<UnitMetrics, RuntimeError>>;

    /// The names of units whose state changed, as they change (e.g.
    /// `web.service`); every unit, not only this runtime's.
    fn subscribe(
        &self,
    ) -> impl Future<Output = Result<impl Stream<Item = String> + use<Self>, RuntimeError>>;
}
