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
    /// Span counters from its logs, per `<kind> <caller> -> <callee>`.
    spans: Vec<EndpointSample>,
    /// Connections it opened, from its worker's conntrack.
    flows: Vec<FlowSample>,
    /// Its TAP as the host sees it, cumulative.
    tap: TapSample,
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
            spans: Vec::new(),
            flows: Vec::new(),
            tap: TapSample::default(),
        }
    }

    /// The same sample with its TAP counters.
    #[must_use]
    pub fn with_tap(mut self, tap: TapSample) -> Self {
        self.tap = tap;
        self
    }

    #[must_use]
    pub fn tap(&self) -> TapSample {
        self.tap
    }

    /// This sample's status and IP with what `measured` counted: a
    /// heartbeat says what runs, the last pulled sample what it used.
    #[must_use]
    pub fn with_measured(mut self, measured: Self) -> Self {
        self.uptime_s = measured.uptime_s;
        self.cpu_ms = measured.cpu_ms;
        self.rss_bytes = measured.rss_bytes;
        self.net_rx = measured.net_rx;
        self.net_tx = measured.net_tx;
        self.disk_read = measured.disk_read;
        self.disk_write = measured.disk_write;
        self.health = measured.health;
        self.requests = measured.requests;
        self.spans = measured.spans;
        self.flows = measured.flows;
        self.tap = measured.tap;
        self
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

    /// The same sample with the connections it opened.
    #[must_use]
    pub fn with_flows(mut self, flows: Vec<FlowSample>) -> Self {
        self.flows = flows;
        self
    }

    #[must_use]
    pub fn flows(&self) -> &[FlowSample] {
        &self.flows
    }

    /// The same sample with the span counters from its logs.
    #[must_use]
    pub fn with_spans(mut self, spans: Vec<EndpointSample>) -> Self {
        self.spans = spans;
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

    #[must_use]
    pub fn spans(&self) -> &[EndpointSample] {
        &self.spans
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
            if total.buckets.len() < path.buckets.len() {
                total.buckets.resize(path.buckets.len(), 0);
            }
            for (sum, count) in total.buckets.iter_mut().zip(&path.buckets) {
                *sum += count;
            }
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

/// A worker's host, as its last pulled sample saw it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HostSample {
    mem_total: u64,
    mem_available: u64,
    load1: f32,
    cpus: u32,
    /// Fraction of CPU time busy since the sample before.
    cpu_busy: f32,
    disk_used: u64,
    disk_total: u64,
    /// Seconds since the host booted.
    uptime_s: u64,
    /// Watts; none: unknown (no RAPL or IPMI).
    power_watts: Option<f32>,
}

impl HostSample {
    #[must_use]
    pub fn new(mem_total: u64, mem_available: u64, load1: f32, cpus: u32) -> Self {
        Self {
            mem_total,
            mem_available,
            load1,
            cpus,
            cpu_busy: 0.0,
            disk_used: 0,
            disk_total: 0,
            uptime_s: 0,
            power_watts: None,
        }
    }

    /// The same sample with the CPU busy fraction, the state disk and uptime.
    #[must_use]
    pub fn with_usage(
        mut self,
        cpu_busy: f32,
        disk_used: u64,
        disk_total: u64,
        uptime_s: u64,
    ) -> Self {
        self.cpu_busy = cpu_busy;
        self.disk_used = disk_used;
        self.disk_total = disk_total;
        self.uptime_s = uptime_s;
        self
    }

    /// The same sample with the host's power; negative: unknown.
    #[must_use]
    pub fn with_power(mut self, watts: f32) -> Self {
        self.power_watts = (watts >= 0.0).then_some(watts);
        self
    }

    #[must_use]
    pub fn power_watts(&self) -> Option<f32> {
        self.power_watts
    }

    #[must_use]
    pub fn cpu_busy(&self) -> f32 {
        self.cpu_busy
    }

    #[must_use]
    pub fn disk_used(&self) -> u64 {
        self.disk_used
    }

    #[must_use]
    pub fn disk_total(&self) -> u64 {
        self.disk_total
    }

    #[must_use]
    pub fn uptime_s(&self) -> u64 {
        self.uptime_s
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

/// One service's last health check, by the worker's prober.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSample {
    service: String,
    /// "passing", "retrying" or "failing".
    status: String,
    /// Consecutive failed checks.
    failures: u32,
    /// Unix seconds, the worker's clock.
    checked_at: i64,
    output: String,
    /// From the service's start to its first pass; 0: none yet.
    first_pass_ms: u64,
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
            first_pass_ms: 0,
        }
    }

    /// The same result with the time to the first pass.
    #[must_use]
    pub fn with_first_pass(mut self, first_pass_ms: u64) -> Self {
        self.first_pass_ms = first_pass_ms;
        self
    }

    #[must_use]
    pub fn first_pass_ms(&self) -> u64 {
        self.first_pass_ms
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
    /// Count per latency bound (the worker's `LATENCY_BOUNDS_MS`, then
    /// longer); empty from an older worker.
    buckets: Vec<u64>,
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
            buckets: Vec::new(),
        }
    }

    /// The same counters with their latency histogram.
    #[must_use]
    pub fn with_buckets(mut self, buckets: Vec<u64>) -> Self {
        self.buckets = buckets;
        self
    }

    #[must_use]
    pub fn buckets(&self) -> &[u64] {
        &self.buckets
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

/// A VM's TAP as the host sees it, cumulative: rx is what the VM sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TapSample {
    rx_packets: u64,
    rx_bytes: u64,
    rx_dropped: u64,
    rx_errors: u64,
    tx_packets: u64,
    tx_bytes: u64,
    tx_dropped: u64,
    tx_errors: u64,
}

impl TapSample {
    /// Reads the wire counters.
    #[must_use]
    pub fn read(tap: commands::common_capnp::tap_counters::Reader<'_>) -> Self {
        Self {
            rx_packets: tap.get_rx_packets(),
            rx_bytes: tap.get_rx_bytes(),
            rx_dropped: tap.get_rx_dropped(),
            rx_errors: tap.get_rx_errors(),
            tx_packets: tap.get_tx_packets(),
            tx_bytes: tap.get_tx_bytes(),
            tx_dropped: tap.get_tx_dropped(),
            tx_errors: tap.get_tx_errors(),
        }
    }

    /// Every counter, in the order of the `TapCounters` struct.
    #[must_use]
    pub fn counters(&self) -> [u64; 8] {
        [
            self.rx_packets,
            self.rx_bytes,
            self.rx_dropped,
            self.rx_errors,
            self.tx_packets,
            self.tx_bytes,
            self.tx_dropped,
            self.tx_errors,
        ]
    }
}

/// One service of a VM in a pulled sample, with the generation and revision
/// its package resolves to. Counters are cumulative since its unit started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSample {
    vm: String,
    name: String,
    generation: u64,
    revision: String,
    state: &'static str,
    /// cpu ns, memory, memory peak, IO read, IO write, IP in bytes, IP out
    /// bytes, IP in packets, IP out packets, tasks.
    counters: [u64; 10],
    restarts: u32,
    result: String,
    exit_status: i32,
    oom_kills: u32,
}

impl ServiceSample {
    /// Reads `service` of `vm`, resolved to `generation` and `revision`.
    ///
    /// # Errors
    ///
    /// When a text field is not UTF-8.
    pub fn read(
        vm: &str,
        service: commands::common_capnp::service_sample::Reader<'_>,
    ) -> Result<Self, capnp::Error> {
        Ok(Self {
            vm: String::from(vm),
            name: String::from(service.get_name()?.to_str()?),
            generation: service.get_generation(),
            revision: String::from(service.get_revision()?.to_str()?),
            state: match service.get_state() {
                Ok(commands::common_capnp::UnitState::Active) => "active",
                Ok(commands::common_capnp::UnitState::Failed) => "failed",
                _ => "inactive",
            },
            counters: [
                service.get_cpu_ns(),
                service.get_memory_bytes(),
                service.get_memory_peak(),
                service.get_io_read_bytes(),
                service.get_io_write_bytes(),
                service.get_ip_ingress_bytes(),
                service.get_ip_egress_bytes(),
                service.get_ip_ingress_packets(),
                service.get_ip_egress_packets(),
                service.get_tasks(),
            ],
            restarts: service.get_restarts(),
            result: String::from(service.get_result()?.to_str()?),
            exit_status: service.get_exit_status(),
            oom_kills: service.get_oom_kills(),
        })
    }

    #[must_use]
    pub fn vm(&self) -> &str {
        &self.vm
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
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
    pub fn state(&self) -> &'static str {
        self.state
    }

    #[must_use]
    pub fn counters(&self) -> [u64; 10] {
        self.counters
    }

    #[must_use]
    pub fn restarts(&self) -> u32 {
        self.restarts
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
    pub fn oom_kills(&self) -> u32 {
        self.oom_kills
    }
}

/// Something a worker reported happening, from a pulled sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerEvent {
    at: i64,
    kind: String,
    vm: String,
    service: String,
    detail: String,
}

impl WorkerEvent {
    /// An event of `vm`'s `service` at `at`, for tests.
    #[cfg(test)]
    #[must_use]
    pub fn new(at: i64, kind: &str, vm: &str, service: &str) -> Self {
        Self {
            at,
            kind: String::from(kind),
            vm: String::from(vm),
            service: String::from(service),
            detail: String::new(),
        }
    }

    /// Reads `event`.
    ///
    /// # Errors
    ///
    /// When a text field is not UTF-8.
    pub fn read(
        event: commands::common_capnp::worker_event::Reader<'_>,
    ) -> Result<Self, capnp::Error> {
        Ok(Self {
            at: event.get_at(),
            kind: String::from(event.get_kind()?.to_str()?),
            vm: String::from(event.get_vm()?.to_str()?),
            service: String::from(event.get_service()?.to_str()?),
            detail: String::from(event.get_detail()?.to_str()?),
        })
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
    pub fn vm(&self) -> &str {
        &self.vm
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// One pulled sample of a worker, mapped for the node and the history.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    /// Unix seconds, the worker's clock.
    at: i64,
    host: HostSample,
    vms: Vec<VmSample>,
    services: Vec<ServiceSample>,
    events: Vec<WorkerEvent>,
}

impl Measured {
    #[must_use]
    pub fn new(
        at: i64,
        host: HostSample,
        vms: Vec<VmSample>,
        services: Vec<ServiceSample>,
        events: Vec<WorkerEvent>,
    ) -> Self {
        Self {
            at,
            host,
            vms,
            services,
            events,
        }
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }

    #[must_use]
    pub fn host(&self) -> HostSample {
        self.host
    }

    #[must_use]
    pub fn vms(&self) -> &[VmSample] {
        &self.vms
    }

    /// Moves out the VM samples.
    #[must_use]
    pub fn into_vms(self) -> Vec<VmSample> {
        self.vms
    }

    #[must_use]
    pub fn services(&self) -> &[ServiceSample] {
        &self.services
    }

    #[must_use]
    pub fn events(&self) -> &[WorkerEvent] {
        &self.events
    }
}

/// The connections one VM opened to one destination (`common.capnp`
/// `FlowStats`): cumulative since its worker started, but `connections`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowSample {
    destination: String,
    port: u16,
    protocol: String,
    /// `vm:<id>`, `ingress`, or empty.
    peer: String,
    bytes_out: u64,
    bytes_in: u64,
    packets_out: u64,
    packets_in: u64,
    opened: u64,
    connections: u32,
}

impl FlowSample {
    /// `(destination, port, protocol, peer)` with `[bytes out, bytes in,
    /// packets out, packets in, opened]` and the connections open now.
    #[must_use]
    pub fn new(
        (destination, port, protocol, peer): (String, u16, String, String),
        [bytes_out, bytes_in, packets_out, packets_in, opened]: [u64; 5],
        connections: u32,
    ) -> Self {
        Self {
            destination,
            port,
            protocol,
            peer,
            bytes_out,
            bytes_in,
            packets_out,
            packets_in,
            opened,
            connections,
        }
    }

    /// Reads one `FlowStats`.
    ///
    /// # Errors
    ///
    /// When a text field is not UTF-8.
    pub fn read(
        flow: commands::common_capnp::flow_stats::Reader<'_>,
    ) -> Result<Self, capnp::Error> {
        Ok(Self::new(
            (
                String::from(flow.get_destination()?.to_str()?),
                flow.get_port(),
                String::from(flow.get_protocol()?.to_str()?),
                String::from(flow.get_peer()?.to_str()?),
            ),
            [
                flow.get_bytes_out(),
                flow.get_bytes_in(),
                flow.get_packets_out(),
                flow.get_packets_in(),
                flow.get_opened(),
            ],
            flow.get_connections(),
        ))
    }

    /// Writes it as `FlowStats`.
    pub fn write(&self, mut out: commands::common_capnp::flow_stats::Builder<'_>) {
        out.set_destination(&self.destination);
        out.set_port(self.port);
        out.set_protocol(&self.protocol);
        out.set_peer(&self.peer);
        out.set_bytes_out(self.bytes_out);
        out.set_bytes_in(self.bytes_in);
        out.set_packets_out(self.packets_out);
        out.set_packets_in(self.packets_in);
        out.set_opened(self.opened);
        out.set_connections(self.connections);
    }

    #[must_use]
    pub fn destination(&self) -> &str {
        &self.destination
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn protocol(&self) -> &str {
        &self.protocol
    }

    #[must_use]
    pub fn peer(&self) -> &str {
        &self.peer
    }

    #[must_use]
    pub fn bytes_out(&self) -> u64 {
        self.bytes_out
    }

    #[must_use]
    pub fn bytes_in(&self) -> u64 {
        self.bytes_in
    }

    #[must_use]
    pub fn packets_out(&self) -> u64 {
        self.packets_out
    }

    #[must_use]
    pub fn packets_in(&self) -> u64 {
        self.packets_in
    }

    #[must_use]
    pub fn opened(&self) -> u64 {
        self.opened
    }

    #[must_use]
    pub fn connections(&self) -> u32 {
        self.connections
    }
}
