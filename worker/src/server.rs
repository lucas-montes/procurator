use std::net::SocketAddr;
use std::sync::Arc;

use capnp::message::ReaderOptions;
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use futures::AsyncReadExt;
use tracing::{debug, error, info, instrument, warn};

use super::{
    executor::{Executor, Outcome},
    flows,
    guest::Span,
    hardware::Hardware,
    msglog::logged,
    vmm::{Factory, Handle, Reader, Registry},
};

pub struct Server<F: Factory> {
    state: Registry<F, Reader>,
    executor: Executor<F>,
    /// The configured `worker_id`, which `read` and `listVms` answer.
    /// Why shared: one per process, cloned into every connection.
    worker_id: Arc<str>,
    /// Remote address of the connection this bootstrap capability serves.
    peer: Option<SocketAddr>,
}

impl<F: Factory> Clone for Server<F> {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
            executor: self.executor.clone(),
            worker_id: Arc::clone(&self.worker_id),
            peer: self.peer,
        }
    }
}

impl<F: Factory> Server<F> {
    #[must_use]
    pub fn executor(&self) -> &Executor<F> {
        &self.executor
    }

    pub fn new(state: Registry<F, Reader>, executor: Executor<F>, worker_id: Arc<str>) -> Self {
        Self {
            state,
            executor,
            worker_id,
            peer: None,
        }
    }

    /// # Errors
    ///
    /// - if the TCP listener fails to bind to the given address
    /// - if the RPC system fails to start
    ///
    #[instrument(skip(self))]
    pub async fn serve(self, addr: SocketAddr) -> Result<(), Box<dyn std::error::Error>> {
        info!(addr = %addr, "Starting worker's RPC server");
        let listener = tokio::net::TcpListener::bind(&addr)
            .await
            .inspect_err(|err| {
                error!(addr = %addr, ?err, "Failed to bind worker TCP listener");
            })?;

        loop {
            let (stream, peer_addr) = listener.accept().await?;
            // One bootstrap capability per connection so message lines
            // name the caller.
            let mut connection = self.clone();
            connection.peer = Some(peer_addr);
            let client: commands::worker_capnp::worker::Client<F::BackendConfig> =
                capnp_rpc::new_client(connection);
            debug!(peer_addr = %peer_addr, "New connection");
            stream.set_nodelay(true)?;
            let (reader, writer) =
                tokio_util::compat::TokioAsyncReadCompatExt::compat(stream).split();
            let network = twoparty::VatNetwork::new(
                futures::io::BufReader::new(reader),
                futures::io::BufWriter::new(writer),
                rpc_twoparty_capnp::Side::Server,
                ReaderOptions::default(),
            );

            let rpc_system = RpcSystem::new(Box::new(network), Some(client.client));
            debug!(peer_addr = %peer_addr, "Spawning RPC system task for connection");
            tokio::task::spawn_local(rpc_system);
        }
    }
}

impl<F: Factory> commands::worker_capnp::worker::Server<F::BackendConfig> for Server<F> {
    fn list_vms(
        &mut self,
        _: commands::worker_capnp::worker::ListVmsParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::ListVmsResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        let worker_id = Arc::clone(&self.worker_id);
        let observer = self.executor.observer().clone();
        logged("listVms", self.peer, async move {
            let data = state.get().await;

            let mut vms = response
                .get()
                .init_vms(u32::try_from(data.len()).expect("len fits in u32"));

            for (index, (vm_id, handle)) in data.iter().enumerate() {
                let mut vm = vms
                    .reborrow()
                    .get(u32::try_from(index).expect("index fits in u32"));
                vm.set_id(vm_id);
                vm.set_worker_id(&worker_id);
                vm.set_desired_hash("");
                vm.set_observed_hash("");
                vm.set_ip(handle.ip());

                let status = if handle.health().await.is_err() {
                    "failed"
                } else if handle.paused() {
                    "paused"
                } else {
                    "running"
                };
                vm.set_status(status);
                vm.set_drifted(false);

                observer.with_latest(|latest| measured(latest, vm_id, vm))?;
            }

            Ok(())
        })
    }

    fn pause_vm(
        &mut self,
        request: commands::worker_capnp::worker::PauseVmParams<F::BackendConfig>,
        _: commands::worker_capnp::worker::PauseVmResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("pauseVm", self.peer, async move {
            let vm_id = request
                .get()
                .and_then(commands::worker_capnp::worker::pause_vm_params::Reader::get_id)
                .inspect_err(|err| error!(?err, "Invalid pause_vm RPC payload: missing id"))?
                .to_str()
                .map_err(|err| {
                    error!(?err, "Invalid pause_vm id: non-UTF8 text");
                    capnp::Error::failed(format!("invalid vm id utf8: {err}"))
                })?;

            debug!(vm_id, "pause_vm request parsed");

            let guard = state.get().await;
            let handle = guard.get(vm_id).ok_or_else(|| {
                warn!(vm_id, "pause_vm requested unknown VM id");
                capnp::Error::failed(format!("VM with id {vm_id} doesn't exist"))
            })?;

            handle.pause().await.map_err(|err| {
                error!(vm_id, ?err, "pause_vm failed");
                capnp::Error::failed(format!("pause failed: {err}"))
            })?;

            info!(vm_id, "pause_vm RPC handled successfully");
            Ok(())
        })
    }

    fn resume_vm(
        &mut self,
        request: commands::worker_capnp::worker::ResumeVmParams<F::BackendConfig>,
        _: commands::worker_capnp::worker::ResumeVmResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("resumeVm", self.peer, async move {
            let vm_id = request
                .get()
                .and_then(commands::worker_capnp::worker::resume_vm_params::Reader::get_id)
                .inspect_err(|err| error!(?err, "Invalid resume_vm RPC payload: missing id"))?
                .to_str()
                .map_err(|err| {
                    error!(?err, "Invalid resume_vm id: non-UTF8 text");
                    capnp::Error::failed(format!("invalid vm id utf8: {err}"))
                })?;

            debug!(vm_id, "resume_vm request parsed");

            let guard = state.get().await;
            let handle = guard.get(vm_id).ok_or_else(|| {
                warn!(vm_id, "resume_vm requested unknown VM id");
                capnp::Error::failed(format!("VM with id {vm_id} doesn't exist"))
            })?;
            handle.resume().await.map_err(|err| {
                error!(vm_id, ?err, "resume_vm failed");
                capnp::Error::failed(format!("resume failed: {err}"))
            })?;
            info!(vm_id, "resume_vm succeeded");
            Ok(())
        })
    }

    fn read(
        &mut self,
        _: commands::worker_capnp::worker::ReadParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::ReadResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        debug!("read RPC called");
        let state = self.state.clone();
        let worker_id = Arc::clone(&self.worker_id);
        logged("read", self.peer, async move {
            let data = state.get().await;

            let mut worker = response.get().init_data();
            worker.set_id(&worker_id);

            //TODO: if we iterate over all of them, maybe we want to do it in parallel, avoid using an async fn if not necessary to get the health,
            // and return the health of all of them, otherwise if we see one is_err we can just break the loop
            let mut healthy = true;
            for handle in data.values() {
                if handle.health().await.is_err() {
                    healthy = false;
                }
            }

            worker.set_healthy(healthy);
            worker.set_running_vms(u32::try_from(data.len()).expect("len fits in u32"));

            let mut resources = worker.reborrow().init_available_resources();
            resources.set_cpu(0.0);
            resources.set_memory_bytes(0);

            let mut metrics = worker.reborrow().init_metrics();
            metrics.set_available_cpu(0.0);
            metrics.set_available_memory(0);
            metrics.set_disk_usage(0);
            metrics.set_uptime(0);

            Ok(())
        })
    }

    /// Runs one command (`crate::executor`).
    fn execute(
        &mut self,
        request: commands::worker_capnp::worker::ExecuteParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::ExecuteResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let executor = self.executor.clone();
        logged("execute", self.peer, async move {
            let command = request.get()?.get_command()?;
            let outcome = executor.execute(command).await;
            let mut result = response.get().init_result();
            match outcome {
                Outcome::Applied => result.set_applied(()),
                Outcome::Busy => result.set_busy(()),
                Outcome::Failed(error) => {
                    warn!(%error, "command failed");
                    result.set_failed(&error);
                }
            }
            Ok(())
        })
    }

    /// Each VM's network identity.
    fn inventory(
        &mut self,
        _: commands::worker_capnp::worker::InventoryParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::InventoryResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        let observer = self.executor.observer().clone();
        logged("inventory", self.peer, async move {
            let data = state.get().await;
            let mut inventory = response.get().init_inventory();
            inventory.set_version(
                super::session::inventory_version(data.iter())
                    .wrapping_add(observer.with_hardware(Hardware::version)),
            );
            observer.with_hardware(|hardware| hardware.write(inventory.reborrow().init_hardware()));
            let count = u32::try_from(data.len()).unwrap_or(u32::MAX);
            let mut vms = inventory.init_vms(count);
            for (index, (id, handle)) in (0..).zip(data.iter()) {
                let mut vm = vms.reborrow().get(index);
                vm.set_id(id.as_str());
                vm.set_ip(handle.ip());
                if let Some(labels) = handle.labels() {
                    super::session::write_labels(labels, vm.reborrow().init_labels());
                }
                if let Some(network) = handle.network() {
                    vm.set_tap(network.tap());
                    vm.set_mac(network.mac());
                    vm.set_bridge(network.bridge());
                }
            }
            Ok(())
        })
    }

    /// The kept spans of one trace from every VM here, oldest first.
    fn snapshot_vm(
        &mut self,
        request: commands::worker_capnp::worker::SnapshotVmParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::SnapshotVmResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("snapshotVm", self.peer, async move {
            let vm_id = request.get()?.get_id()?.to_str()?;
            let guard = state.get().await;
            let done = match guard.get(vm_id) {
                Some(handle) => handle.snapshot().await.map_err(|e| e.to_string()),
                None => Err(format!("no VM {vm_id} on this worker")),
            };
            write_text(
                response.get().init_result(),
                done.map(|dir| format!("snapshot written to {}", dir.display())),
            );
            Ok(())
        })
    }

    fn backup_disk(
        &mut self,
        request: commands::worker_capnp::worker::BackupDiskParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::BackupDiskResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("backupDisk", self.peer, async move {
            let vm_id = request.get()?.get_id()?.to_str()?;
            let guard = state.get().await;
            let done = match guard.get(vm_id) {
                Some(handle) => handle.backup().await.map_err(|e| e.to_string()),
                None => Err(format!("no VM {vm_id} on this worker")),
            };
            write_text(
                response.get().init_result(),
                done.map(|dir| format!("volumes copied to {}", dir.display())),
            );
            Ok(())
        })
    }

    fn capture(
        &mut self,
        request: commands::worker_capnp::worker::CaptureParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::CaptureResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("capture", self.peer, async move {
            let params = request.get()?;
            let vm_id = params.get_id()?.to_str()?;
            // Why the tap name copied: the registry stays unlocked while tcpdump runs.
            let tap = state
                .get()
                .await
                .get(vm_id)
                .and_then(|handle| handle.network().map(|network| network.tap().to_owned()));
            let captured = match tap {
                Some(tap) => {
                    flows::capture(&tap, params.get_seconds(), params.get_max_bytes()).await
                }
                None => Err(format!("no VM {vm_id} with a tap on this worker")),
            };
            let mut result = response.get().init_result();
            match captured {
                Ok(pcap) => result.set_ok(pcap.as_slice())?,
                Err(error) => result.set_err(error.as_str())?,
            }
            Ok(())
        })
    }

    fn filter_flow(
        &mut self,
        request: commands::worker_capnp::worker::FilterFlowParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::FilterFlowResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("filterFlow", self.peer, async move {
            let params = request.get()?;
            let vm_id = params.get_id()?.to_str()?;
            let peer = params.get_peer()?.to_str()?.trim();
            let verdict = match params.get_action()? {
                commands::worker_capnp::FlowAction::Block => flows::Verdict::Block,
                commands::worker_capnp::FlowAction::Throttle => {
                    flows::Verdict::Throttle(params.get_rate_kbytes())
                }
            };
            let peer = if peer.is_empty() {
                Ok(None)
            } else {
                peer.parse::<std::net::Ipv4Addr>()
                    .map(Some)
                    .map_err(|_| format!("peer {peer:?} is not an IPv4 address"))
            };
            let tap = state
                .get()
                .await
                .get(vm_id)
                .and_then(|handle| handle.network().map(|network| network.tap().to_owned()));
            let done = match (tap, peer) {
                (_, Err(error)) => Err(error),
                (None, _) => Err(format!("no VM {vm_id} with a tap on this worker")),
                (Some(tap), Ok(peer)) => {
                    flows::filter(&tap, peer, verdict, params.get_seconds()).await
                }
            };
            write_text(response.get().init_result(), done);
            Ok(())
        })
    }

    fn trace(
        &mut self,
        request: commands::worker_capnp::worker::TraceParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::TraceResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("trace", self.peer, async move {
            let trace_id = request.get()?.get_trace_id()?.to_str()?;
            let data = state.get().await;
            let mut found: Vec<(&str, Span)> = Vec::new();
            let mut spans = Vec::new();
            for (id, handle) in data.iter() {
                handle.trace(trace_id, &mut spans);
                found.extend(spans.drain(..).map(|span| (id.as_str(), span)));
            }
            found.sort_by_key(|(_, span)| span.start_unix_ms());
            let mut list = response
                .get()
                .init_spans(u32::try_from(found.len()).unwrap_or(u32::MAX));
            for (index, (vm, span)) in (0..).zip(&found) {
                let mut out = list.reborrow().get(index);
                out.set_trace_id(span.trace_id());
                out.set_span_id(span.span_id());
                out.set_parent_span_id(span.parent_span_id());
                out.set_kind(span.kind());
                out.set_service(span.service());
                out.set_peer(span.peer());
                out.set_method(span.method());
                out.set_route(span.route());
                out.set_status(span.status());
                out.set_error_type(span.error_type());
                out.set_duration_ms(span.duration_ms());
                out.set_start_unix_ms(span.start_unix_ms());
                out.set_vm(*vm);
            }
            Ok(())
        })
    }

    /// The samples kept after `since` (see `observe::collect`).
    fn metrics(
        &mut self,
        request: commands::worker_capnp::worker::MetricsParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::MetricsResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let observer = self.executor.observer().clone();
        logged("metrics", self.peer, async move {
            let since = request.get()?.get_since();
            observer.with_samples(since, |kept| {
                let mut batch = response.get().init_batch();
                batch.set_next(kept.next());
                batch.set_dropped(kept.dropped());
                let count = u32::try_from(kept.samples().len()).unwrap_or(u32::MAX);
                let mut samples = batch.init_samples(count);
                for (index, sample) in (0..).zip(kept.samples()) {
                    let mut bytes = *sample;
                    let message = capnp::serialize::read_message_from_flat_slice(
                        &mut bytes,
                        capnp::message::ReaderOptions::new(),
                    )?;
                    samples.set_with_caveats(
                        index,
                        message.get_root::<commands::common_capnp::metrics_sample::Reader>()?,
                    )?;
                }
                Ok(())
            })
        })
    }

    fn read_logs(
        &mut self,
        request: commands::worker_capnp::worker::ReadLogsParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::ReadLogsResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("readLogs", self.peer, async move {
            let params = request.get()?;
            let id = params
                .get_id()?
                .to_str()
                .map_err(|err| capnp::Error::failed(format!("invalid utf-8 id: {err}")))?;
            let after = params.get_after();
            let service = params.get_service()?.to_str()?;
            let service = (!service.is_empty()).then_some(service);
            let limit = usize::try_from(params.get_limit().clamp(1, MAX_LOG_PAGE)).unwrap_or(1);
            let vms = state.get().await;
            let vm = vms
                .get(id)
                .ok_or_else(|| capnp::Error::failed(format!("unknown vm: {id}")))?;
            vm.with_logs(after, limit, service, |page| {
                let mut results = response.get();
                results.set_next(page.next());
                results.set_dropped(page.dropped());
                let count = u32::try_from(page.entries().len()).unwrap_or(u32::MAX);
                let mut entries = results.init_entries(count);
                for (index, (seq, entry)) in (0..).zip(page.entries()) {
                    let mut out = entries.reborrow().get(index);
                    out.set_seq(*seq);
                    out.set_at(entry.at_us());
                    out.set_unit(entry.unit());
                    out.set_priority(entry.priority());
                    out.set_message(entry.message());
                }
            });
            Ok(())
        })
    }
}

/// Most entries one `readLogs` answers.
const MAX_LOG_PAGE: u32 = 1000;

/// Copies what the newest sample measured of VM `id` into its status row:
/// counters, health, requests, services, TAP and startup.
fn measured(
    latest: Option<&[u8]>,
    id: &str,
    mut vm: commands::common_capnp::vm_status::Builder<'_>,
) -> Result<(), capnp::Error> {
    let Some(mut bytes) = latest else {
        return Ok(());
    };
    let message = capnp::serialize::read_message_from_flat_slice(
        &mut bytes,
        capnp::message::ReaderOptions::new(),
    )?;
    let sample: commands::common_capnp::metrics_sample::Reader<'_> = message.get_root()?;
    for measured in sample.get_vms()? {
        if measured.get_id()? == id {
            vm.set_uptime(measured.get_uptime());
            vm.set_metrics(measured.get_metrics()?)?;
            vm.set_health(measured.get_health()?)?;
            vm.set_requests(measured.get_requests()?)?;
            vm.set_services(measured.get_services()?)?;
            vm.set_tap(measured.get_tap()?)?;
            vm.set_startup(measured.get_startup()?)?;
            break;
        }
    }
    Ok(())
}

/// Writes an operator command's outcome into its `Result(Text, Text)`.
fn write_text(
    mut result: commands::common_capnp::result::Builder<'_, capnp::text::Owned, capnp::text::Owned>,
    done: Result<String, String>,
) {
    match done {
        Ok(text) => result.set_ok(text.as_str()),
        Err(text) => result.set_err(text.as_str()),
    }
    .unwrap_or_else(|error| error!(%error, "result not written"));
}
