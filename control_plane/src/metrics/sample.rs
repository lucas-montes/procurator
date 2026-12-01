//! One heartbeat's numbers, as the worker reported them.

/// One VM on a worker at heartbeat time. Counters are cumulative since the
/// VM started; rates come from consecutive samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmSample {
    key: String,
    status: String,
    ip: String,
    uptime_s: u64,
    cpu_ms: u64,
    rss_bytes: u64,
    net_rx: u64,
    net_tx: u64,
    disk_read: u64,
    disk_write: u64,
    /// Each checked service's last result (empty from older workers).
    health: Vec<HealthSample>,
    /// The worker proxy's counters per path, cumulative.
    requests: Vec<EndpointSample>,
}

impl VmSample {
    /// The VM `key` with `status` (`running`, `failed`) at `ip`.
    #[must_use]
    pub fn new(key: String, status: String, ip: String) -> Self {
        Self {
            key,
            status,
            ip,
            uptime_s: 0,
            cpu_ms: 0,
            rss_bytes: 0,
            net_rx: 0,
            net_tx: 0,
            disk_read: 0,
            disk_write: 0,
            health: Vec::new(),
            requests: Vec::new(),
        }
    }

    /// The same sample with its counters.
    #[must_use]
    #[allow(clippy::too_many_arguments)] // one per counter of the wire format
    pub fn with_counters(
        mut self,
        uptime_s: u64,
        cpu_ms: u64,
        rss_bytes: u64,
        net_rx: u64,
        net_tx: u64,
        disk_read: u64,
        disk_write: u64,
    ) -> Self {
        self.uptime_s = uptime_s;
        self.cpu_ms = cpu_ms;
        self.rss_bytes = rss_bytes;
        self.net_rx = net_rx;
        self.net_tx = net_tx;
        self.disk_read = disk_read;
        self.disk_write = disk_write;
        self
    }

    /// The same sample with what the guest and the proxy reported.
    #[must_use]
    pub fn with_guest(mut self, health: Vec<HealthSample>, requests: Vec<EndpointSample>) -> Self {
        self.health = health;
        self.requests = requests;
        self
    }

    #[must_use]
    pub fn health(&self) -> &[HealthSample] {
        &self.health
    }

    #[must_use]
    pub fn requests(&self) -> &[EndpointSample] {
        &self.requests
    }

    /// The proxy's counters summed over paths.
    #[must_use]
    pub fn request_totals(&self) -> EndpointSample {
        let mut total = EndpointSample::default();
        for path in &self.requests {
            total.requests += path.requests;
            total.client_errors += path.client_errors;
            total.server_errors += path.server_errors;
            total.latency_ms_sum = total.latency_ms_sum.saturating_add(path.latency_ms_sum);
            total.latency_ms_max = total.latency_ms_max.max(path.latency_ms_max);
        }
        total
    }

    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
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

/// A worker's host at heartbeat time.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HostSample {
    mem_total: u64,
    mem_available: u64,
    load1: f32,
    cpus: u32,
}

impl HostSample {
    #[must_use]
    pub fn new(mem_total: u64, mem_available: u64, load1: f32, cpus: u32) -> Self {
        Self {
            mem_total,
            mem_available,
            load1,
            cpus,
        }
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

/// One service's last health check, run in the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSample {
    service: String,
    /// "passing", "retrying" or "failing".
    status: String,
    /// Consecutive failed checks.
    failures: u32,
    /// Unix seconds, the guest's clock.
    checked_at: i64,
    output: String,
}

impl HealthSample {
    #[must_use]
    pub fn new(
        service: String,
        status: String,
        failures: u32,
        checked_at: i64,
        output: String,
    ) -> Self {
        Self {
            service,
            status,
            failures,
            checked_at,
            output,
        }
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

/// Requests the worker's proxy forwarded to one path (or, from
/// [`VmSample::request_totals`], to all), cumulative.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EndpointSample {
    path: String,
    requests: u64,
    /// 4xx.
    client_errors: u64,
    /// 5xx and upstream failures.
    server_errors: u64,
    latency_ms_sum: u64,
    latency_ms_max: u64,
}

impl EndpointSample {
    #[must_use]
    pub fn new(
        path: String,
        requests: u64,
        client_errors: u64,
        server_errors: u64,
        latency_ms_sum: u64,
        latency_ms_max: u64,
    ) -> Self {
        Self {
            path,
            requests,
            client_errors,
            server_errors,
            latency_ms_sum,
            latency_ms_max,
        }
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
