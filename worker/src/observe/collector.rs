//! The collector: every `metrics.collect_interval`, one `MetricsSample` of
//! the host, each VM and each service, with the events since the last one,
//! kept in the observer's buffer for `metrics(since)`. App `/metrics` pages
//! are scraped at most every `metrics.app_scrape_interval`.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use commands::common_capnp::{metrics_sample, service_sample, vm_sample};
use service_runtime::ServiceRuntime as _;
use tokio::time::{MissedTickBehavior, interval};
use tracing::{debug, warn};

use super::http::Http;
use super::observer::UnitNow;
use super::services;
use crate::config::MetricsConfig;
use crate::executor::Executor;
use std::net::Ipv4Addr;

use super::conntrack;
use super::flows::Flows;
use crate::guest::EndpointStats;
use crate::hardware::{self, Hardware};
use crate::metrics;
use crate::spec::ServiceRef;
use crate::vmm::{Factory, Handle};

/// Most bytes of an app's `/metrics` page kept.
const MAX_APP_METRICS: usize = 256 * 1024;
/// How often the host's hardware is read again (NICs, disks, LLDP).
const HARDWARE_EVERY: Duration = Duration::from_mins(10);

/// How long an app's `/metrics` page may take.
const APP_TIMEOUT: Duration = Duration::from_secs(5);

/// Samples until the worker stops. Flows to `ingress_port` on a host
/// address are named `ingress`.
pub async fn collect<F: Factory>(
    executor: Executor<F>,
    config: MetricsConfig,
    ingress_port: Option<u16>,
) {
    let http = Http::new();
    let mut flows = Tracked::new(ingress_port);
    let mut hardware_read: Option<Instant> = None;
    let mut ticker = interval(config.collect_interval());
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        // Why here: the first sample reads it, so the first inventory has it.
        if hardware_read.is_none_or(|at| at.elapsed() >= HARDWARE_EVERY) {
            executor.observer().set_hardware(Hardware::read().await);
            hardware_read = Some(Instant::now());
        }
        match sample(&executor, &http, &config, &mut flows).await {
            Ok(sample) => executor.observer().push(sample),
            Err(error) => warn!(%error, "metrics sample failed"),
        }
    }
}

/// One sample, serialized.
async fn sample<F: Factory>(
    executor: &Executor<F>,
    http: &Http,
    config: &MetricsConfig,
    flows: &mut Tracked,
) -> Result<Vec<u8>, capnp::Error> {
    let observer = executor.observer();
    let host = metrics::host().await;
    let busy = observer.cpu_busy(metrics::cpu_times().await);
    let disk = metrics::disk_usage(executor.applied().dir());
    let uptime = metrics::host_uptime().await;

    let mut message = capnp::message::Builder::new_default();
    let mut sample = message.init_root::<metrics_sample::Builder>();
    sample.set_seq(observer.next_seq());
    sample.set_at(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX)),
    );
    {
        let mut out = sample.reborrow().init_host();
        out.set_mem_total(host.mem_total());
        out.set_mem_available(host.mem_available());
        out.set_available_memory(host.mem_available());
        #[allow(clippy::cast_possible_truncation)] // a load average fits an f32
        out.set_load1(host.load1() as f32);
        let cpus = u32::try_from(host.cpus()).unwrap_or(u32::MAX);
        out.set_cpus(cpus);
        out.set_cpu_busy(busy);
        #[allow(clippy::cast_precision_loss)] // a CPU count
        out.set_available_cpu(cpus as f32 * (1.0 - busy));
        out.set_disk_usage(disk.used());
        out.set_disk_total(disk.total());
        out.set_uptime(uptime);
        out.set_power_watts(power(observer).await.unwrap_or(-1.0));
    }
    {
        let vms = executor.state().get().await;
        let mut out = sample
            .reborrow()
            .init_vms(u32::try_from(vms.len()).unwrap_or(u32::MAX));
        for (index, (key, handle)) in (0..).zip(vms.iter()) {
            vm(
                executor,
                http,
                config,
                key,
                handle,
                out.reborrow().get(index),
            )
            .await?;
        }
        let ips: Vec<(Ipv4Addr, &str)> = vms
            .iter()
            .filter_map(|(key, handle)| Some((handle.ip().parse().ok()?, key.as_str())))
            .collect();
        flows.update(&ips).await;
        for (index, (key, _)) in (0..).zip(vms.iter()) {
            flows.write(key.as_str(), &ips, out.reborrow().get(index));
        }
    }
    let events = observer.take_events();
    let mut out = sample.init_events(u32::try_from(events.len()).unwrap_or(u32::MAX));
    for (index, event) in (0..).zip(&events) {
        let mut out = out.reborrow().get(index);
        out.set_at(event.at());
        out.set_kind(event.kind());
        out.set_vm(event.vm());
        out.set_service(event.service());
        out.set_detail(event.detail());
    }
    Ok(capnp::serialize::write_message_to_words(&message))
}

/// One VM's part of the sample.
async fn vm<F: Factory>(
    executor: &Executor<F>,
    http: &Http,
    config: &MetricsConfig,
    key: &str,
    handle: &F::VmHandle,
    mut out: vm_sample::Builder<'_>,
) -> Result<(), capnp::Error> {
    let observer = executor.observer();
    out.set_id(key);
    if let Some(labels) = handle.labels() {
        crate::session::write_labels(labels, out.reborrow().init_labels());
    }
    let stats = handle.stats().await;
    out.set_uptime(stats.uptime_s());
    {
        // Cumulative counters; the control plane derives rates.
        let mut metrics = out.reborrow().init_metrics();
        metrics.set_cpu_ms(stats.cpu_ms());
        metrics.set_memory_usage(stats.rss_bytes());
        metrics.set_network_rx_bytes(stats.net_rx());
        metrics.set_network_tx_bytes(stats.net_tx());
        metrics.set_disk_read_bytes(stats.disk_read());
        metrics.set_disk_write_bytes(stats.disk_write());
    }
    if let Some(network) = handle.network() {
        let tap = metrics::device_counters(network.tap()).await;
        let mut counters = out.reborrow().init_tap();
        counters.set_rx_packets(tap.rx_packets());
        counters.set_rx_bytes(tap.rx_bytes());
        counters.set_rx_dropped(tap.rx_dropped());
        counters.set_rx_errors(tap.rx_errors());
        counters.set_tx_packets(tap.tx_packets());
        counters.set_tx_bytes(tap.tx_bytes());
        counters.set_tx_dropped(tap.tx_dropped());
        counters.set_tx_errors(tap.tx_errors());
    }
    if let Some(startup) = observer.startup(key) {
        let mut timings = out.reborrow().init_startup();
        timings.set_download_ms(startup.download_ms());
        timings.set_fetched_paths(startup.fetched_paths());
        timings.set_boot_ms(startup.boot_ms());
        timings.set_ready_ms(startup.ready_ms());
    }
    let checked = observer.health(key);
    let mut health = out
        .reborrow()
        .init_health(u32::try_from(checked.len()).unwrap_or(u32::MAX));
    for (index, service) in (0..).zip(&checked) {
        let mut entry = health.reborrow().get(index);
        entry.set_service(service.service());
        entry.set_status(service.status());
        entry.set_failures(service.failures());
        entry.set_checked_at(service.checked_at());
        entry.set_output(service.output());
        entry.set_first_pass_ms(service.first_pass_ms());
    }
    let counted = handle.requests();
    write_stats(
        &counted,
        out.reborrow()
            .init_requests(u32::try_from(counted.len()).unwrap_or(u32::MAX)),
    );
    let spans = handle.spans();
    write_stats(
        &spans,
        out.reborrow()
            .init_spans(u32::try_from(spans.len()).unwrap_or(u32::MAX)),
    );

    let Some(spec) = services::applied(executor.applied(), key) else {
        return Ok(());
    };
    let mut declared = Vec::new();
    let message = services::read(&spec)?;
    services::each_of::<F>(&message, |service| declared.push(service))?;
    let systemd = handle.services().await.ok();
    let mut out = out.init_services(u32::try_from(declared.len()).unwrap_or(u32::MAX));
    for (index, service) in (0..).zip(&declared) {
        let mut entry = out.reborrow().get(index);
        entry.set_name(service.name());
        entry.set_package(service.package());
        if let Some(config) = service.config() {
            entry.set_config(config);
        }
        if let Some(systemd) = &systemd {
            unit(observer, key, service.name(), systemd, entry.reborrow()).await;
        }
        if let Some(endpoint) = service.metrics()
            && observer.scrape_due(key, service.name(), config.app_scrape_interval())
        {
            scrape(http, handle.ip(), service, endpoint, entry).await;
        }
    }
    Ok(())
}

/// The unit's state and counters from the VM's systemd, and the events
/// they show since the last sample.
async fn unit(
    observer: &super::Observer,
    vm: &str,
    service: &str,
    systemd: &service_runtime::Systemd,
    mut out: service_sample::Builder<'_>,
) {
    let state = match systemd.status(service).await {
        Ok(Some(status)) => services::unit_state(status.active()),
        Ok(None) => commands::common_capnp::UnitState::Inactive,
        Err(error) => {
            debug!(%vm, %service, %error, "unit status unavailable");
            return;
        }
    };
    out.set_state(state);
    let Ok(unit) = systemd.metrics(service).await else {
        return;
    };
    let oom_kills = observer.unit(
        vm,
        service,
        UnitNow::new(state, unit.restarts(), unit.result(), unit.exit_status()),
    );
    out.set_cpu_ns(unit.cpu_nsec().unwrap_or(0));
    out.set_memory_bytes(unit.memory_bytes().unwrap_or(0));
    out.set_memory_peak(unit.memory_peak_bytes().unwrap_or(0));
    out.set_io_read_bytes(unit.io_read_bytes().unwrap_or(0));
    out.set_io_write_bytes(unit.io_write_bytes().unwrap_or(0));
    out.set_ip_ingress_bytes(unit.ip_ingress_bytes().unwrap_or(0));
    out.set_ip_egress_bytes(unit.ip_egress_bytes().unwrap_or(0));
    out.set_ip_ingress_packets(unit.ip_ingress_packets().unwrap_or(0));
    out.set_ip_egress_packets(unit.ip_egress_packets().unwrap_or(0));
    out.set_tasks(unit.tasks().unwrap_or(0));
    out.set_restarts(unit.restarts());
    out.set_result(unit.result());
    out.set_exit_status(unit.exit_status());
    out.set_oom_kills(oom_kills);
}

/// The app's `/metrics` page, when it answers.
async fn scrape(
    http: &Http,
    ip: &str,
    service: &ServiceRef<'_>,
    endpoint: crate::spec::EndpointRef<'_>,
    mut out: service_sample::Builder<'_>,
) {
    match http
        .get(
            ip,
            endpoint.port(),
            endpoint.path(),
            APP_TIMEOUT,
            MAX_APP_METRICS,
        )
        .await
    {
        Ok(answer) if answer.ok() => out.set_app_metrics(answer.into_body().as_str()),
        Ok(answer) => debug!(
            service = service.name(),
            status = answer.status(),
            "app metrics refused"
        ),
        Err(error) => debug!(service = service.name(), %error, "app metrics unavailable"),
    }
}

/// Counters per key (a path, or a span pair), with their histogram.
fn write_stats(
    counted: &[(String, EndpointStats)],
    mut list: capnp::struct_list::Builder<'_, commands::common_capnp::endpoint_stats::Owned>,
) {
    for (index, (key, stats)) in (0..).zip(counted) {
        let mut entry = list.reborrow().get(index);
        entry.set_path(key);
        entry.set_requests(stats.requests());
        entry.set_client_errors(stats.client_errors());
        entry.set_server_errors(stats.server_errors());
        entry.set_latency_ms_sum(stats.latency_ms_sum());
        entry.set_latency_ms_max(stats.latency_ms_max());
        let buckets = stats.buckets();
        let mut out = entry.init_latency_buckets(u32::try_from(buckets.len()).unwrap_or(u32::MAX));
        for (at, count) in (0..).zip(buckets) {
            out.set(at, *count);
        }
    }
}

/// The flows VMs opened, from conntrack, between samples.
struct Tracked {
    flows: Flows,
    ingress_port: Option<u16>,
    /// The last dump failed: warn again only once it worked.
    failing: bool,
}

impl Tracked {
    fn new(ingress_port: Option<u16>) -> Self {
        Self {
            flows: Flows::default(),
            ingress_port,
            failing: false,
        }
    }

    /// Reads conntrack and adds what changed; keeps the last counts when the
    /// table cannot be read.
    async fn update(&mut self, vms: &[(Ipv4Addr, &str)]) {
        match tokio::task::spawn_blocking(conntrack::dump).await {
            Ok(Ok(conns)) => {
                self.failing = false;
                self.flows.update(&conns, vms);
            }
            Ok(Err(error)) => {
                if !self.failing {
                    warn!(%error, "conntrack not readable: no flows");
                }
                self.failing = true;
            }
            Err(error) => warn!(%error, "conntrack read panicked"),
        }
    }

    /// Writes the flows `vm` opened, naming destinations it knows.
    fn write(&self, vm: &str, vms: &[(Ipv4Addr, &str)], mut out: vm_sample::Builder<'_>) {
        let opened: Vec<_> = self.flows.of(vm).collect();
        let mut list = out
            .reborrow()
            .init_flows(u32::try_from(opened.len()).unwrap_or(u32::MAX));
        for (index, (key, totals)) in (0..).zip(&opened) {
            let mut entry = list.reborrow().get(index);
            entry.set_destination(key.destination().to_string());
            entry.set_port(key.port());
            entry.set_protocol(key.protocol());
            match vms.iter().find(|(ip, _)| *ip == key.destination()) {
                Some((_, peer)) => entry.set_peer(format!("vm:{peer}")),
                None if Some(key.port()) == self.ingress_port => entry.set_peer("ingress"),
                None => {}
            }
            entry.set_bytes_out(totals.bytes_out());
            entry.set_bytes_in(totals.bytes_in());
            entry.set_packets_out(totals.packets_out());
            entry.set_packets_in(totals.packets_in());
            entry.set_opened(totals.opened());
            entry.set_connections(totals.connections());
        }
    }
}

/// The host's power now, from where the hardware said it comes.
async fn power(observer: &super::Observer) -> Option<f32> {
    match observer.with_hardware(Hardware::power) {
        "rapl" => {
            let energy = std::fs::read_to_string(hardware::RAPL_ENERGY).ok()?;
            let range = std::fs::read_to_string(hardware::RAPL_RANGE).unwrap_or_default();
            observer.watts(
                energy.trim().parse().ok()?,
                range.trim().parse().unwrap_or(u64::MAX),
            )
        }
        "ipmi" => hardware::ipmi_watts().await,
        _ => None,
    }
}
