//! Pulls each registered worker's samples: every
//! `metrics_pull_interval_millis`, `metrics(since)` over its session, from
//! where the last pull ended (deployment pipeline P8). Each service gets the
//! generation and revision its package resolves to (the label index); the
//! node keeps the newest for `cp status` and the history records them all.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use capnp::message::{Builder, HeapAllocator};
use commands::common_capnp::{metrics_sample, vm_sample};
use tokio::sync::Mutex;
use tracing::warn;

use crate::deployments::Deployments;
use crate::directory::{Pull, Sessions};
use crate::dto::{NodeEvent, NodeMessenger};
use crate::metrics::{
    EndpointSample, FlowSample, HealthSample, HostSample, Measured, ServiceSample, TapSample,
    VmSample, WorkerEvent,
};

/// Pulls until the control plane stops.
pub async fn run(
    sessions: Rc<Sessions>,
    messenger: NodeMessenger,
    deployments: Option<Arc<Mutex<Deployments>>>,
    every: Duration,
) {
    let mut ticker = tokio::time::interval(every);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        for pull in sessions.pulls() {
            match one(&pull, deployments.as_deref()).await {
                Ok(Pulled {
                    next,
                    samples,
                    latest,
                }) => {
                    sessions.pulled(&pull, next);
                    let Some(latest) = latest else {
                        continue;
                    };
                    let event = NodeEvent::Measured {
                        worker_id: pull.worker().clone(),
                        samples,
                        latest,
                    };
                    if let Err(error) = messenger.request(event).await {
                        warn!(%error, "node gone; samples not kept");
                    }
                }
                Err(error) => warn!(worker = %pull.worker(), %error, "metrics pull failed"),
            }
        }
    }
}

/// What one pull read.
struct Pulled {
    next: u64,
    samples: Vec<Measured>,
    /// The newest sample, serialized with its services resolved.
    latest: Option<Vec<u8>>,
}

async fn one(
    pull: &Pull,
    deployments: Option<&Mutex<Deployments>>,
) -> Result<Pulled, capnp::Error> {
    let mut request = pull.client().metrics_request();
    request.get().set_since(pull.since());
    let response = request.send().promise.await?;
    let batch = response.get()?.get_batch()?;
    if batch.get_dropped() {
        warn!(worker = %pull.worker(), since = pull.since(), "samples evicted before they were pulled");
    }
    let wire = batch.get_samples()?;
    let deployments = match deployments {
        Some(deployments) => Some(deployments.lock().await),
        None => None,
    };
    let mut samples = Vec::with_capacity(wire.len() as usize);
    let mut latest = None;
    for sample in wire {
        let resolved = resolve(sample, deployments.as_deref())?;
        let reader = resolved.get_root_as_reader::<metrics_sample::Reader>()?;
        samples.push(measured(reader)?);
        latest = Some(resolved);
    }
    Ok(Pulled {
        next: batch.get_next(),
        samples,
        latest: latest.map(|message| capnp::serialize::write_message_to_words(&message)),
    })
}

/// A copy of `sample` with each service's generation and revision.
fn resolve(
    sample: metrics_sample::Reader<'_>,
    deployments: Option<&Deployments>,
) -> Result<Builder<HeapAllocator>, capnp::Error> {
    let mut message = Builder::new_default();
    message.set_root(sample)?;
    let Some(deployments) = deployments else {
        return Ok(message);
    };
    let root = message.get_root::<metrics_sample::Builder>()?;
    let mut vms = root.get_vms()?;
    for vm in 0..vms.len() {
        let mut services = vms.reborrow().get(vm).get_services()?;
        for index in 0..services.len() {
            let mut service = services.reborrow().get(index);
            let label = deployments.label(service.reborrow().get_package()?.to_str()?);
            if let Some(label) = label {
                service.set_generation(label.generation());
                service.set_revision(label.revision());
            }
        }
    }
    Ok(message)
}

/// Maps one sample for the node and the history.
fn measured(sample: metrics_sample::Reader<'_>) -> Result<Measured, capnp::Error> {
    let host = sample.get_host()?;
    let host = HostSample::new(
        host.get_mem_total(),
        host.get_mem_available(),
        host.get_load1(),
        host.get_cpus(),
    )
    .with_usage(
        host.get_cpu_busy(),
        host.get_disk_usage(),
        host.get_disk_total(),
        host.get_uptime(),
    )
    .with_power(host.get_power_watts());
    let mut vms = Vec::new();
    let mut services = Vec::new();
    for vm in sample.get_vms()? {
        let id = vm.get_id()?.to_str()?;
        for service in vm.get_services()? {
            services.push(ServiceSample::read(id, service)?);
        }
        vms.push(vm_measured(id, vm)?);
    }
    let mut events = Vec::new();
    for event in sample.get_events()? {
        events.push(WorkerEvent::read(event)?);
    }
    Ok(Measured::new(sample.get_at(), host, vms, services, events))
}

/// One VM as measured; its status is the heartbeat's to say, so "running".
fn vm_measured(id: &str, vm: vm_sample::Reader<'_>) -> Result<VmSample, capnp::Error> {
    let counters = vm.get_metrics()?;
    let mut health = Vec::new();
    for checked in vm.get_health()? {
        health.push(
            HealthSample::new(
                String::from(checked.get_service()?.to_str()?),
                String::from(checked.get_status()?.to_str()?),
                checked.get_failures(),
                checked.get_checked_at(),
                String::from(checked.get_output()?.to_str()?),
            )
            .with_first_pass(checked.get_first_pass_ms()),
        );
    }
    let requests = endpoints(vm.get_requests()?)?;
    let spans = endpoints(vm.get_spans()?)?;
    let mut flows = Vec::new();
    for flow in vm.get_flows()? {
        flows.push(FlowSample::read(flow)?);
    }
    Ok(
        VmSample::new(String::from(id), String::from("running"), String::new())
            .with_counters(
                vm.get_uptime(),
                counters.get_cpu_ms(),
                counters.get_memory_usage(),
                counters.get_network_rx_bytes(),
                counters.get_network_tx_bytes(),
                counters.get_disk_read_bytes(),
                counters.get_disk_write_bytes(),
            )
            .with_guest(health, requests)
            .with_spans(spans)
            .with_flows(flows)
            .with_tap(TapSample::read(vm.get_tap()?)),
    )
}

/// Counters per key, with their latency histograms.
fn endpoints(
    list: capnp::struct_list::Reader<'_, commands::common_capnp::endpoint_stats::Owned>,
) -> Result<Vec<EndpointSample>, capnp::Error> {
    let mut out = Vec::with_capacity(list.len() as usize);
    for path in list {
        out.push(
            EndpointSample::new(
                String::from(path.get_path()?.to_str()?),
                path.get_requests(),
                path.get_client_errors(),
                path.get_server_errors(),
                path.get_latency_ms_sum(),
                path.get_latency_ms_max(),
            )
            .with_buckets(path.get_latency_buckets()?.iter().collect()),
        );
    }
    Ok(out)
}

/// Reads the history's finest tier against a worker's collect interval:
/// a finer tier only stores repeated samples.
pub fn check_tiers(worker: &str, collect_interval_ms: u64, finest_tier_secs: Option<u64>) {
    if let Some(finest) = finest_tier_secs
        && collect_interval_ms > finest.saturating_mul(1000)
    {
        warn!(
            worker,
            collect_interval_ms,
            finest_tier_secs = finest,
            "the finest metrics tier is finer than this worker samples; its points repeat"
        );
    }
}
