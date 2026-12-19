use std::net::SocketAddr;
use tokio::sync::mpsc::Sender;

use capnp::message::ReaderOptions;
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use futures::AsyncReadExt;
use tracing::{debug, error, info, instrument, warn};

use super::{
    msglog::logged,
    vmm::{Command, Factory, Handle, Reader, Registry},
};

#[derive(Clone)]
pub struct Server<F: Factory> {
    state: Registry<F, Reader>,
    factory: F,
    tx: Sender<Command<F>>,
    listen_addr: SocketAddr,
    /// Remote address of the connection this bootstrap capability serves.
    peer: Option<SocketAddr>,
}

impl<F: Factory> Server<F> {
    pub fn new(
        state: Registry<F, Reader>,
        factory: F,
        tx: Sender<Command<F>>,
        listen_addr: SocketAddr,
    ) -> Self {
        Self {
            state,
            factory,
            tx,
            listen_addr,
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
    fn create_vm(
        &mut self,
        request: commands::worker_capnp::worker::CreateVmParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::CreateVmResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let factory = self.factory.clone();
        let tx = self.tx.clone();

        logged("createVm", self.peer, async move {
            debug!("Received create_vm RPC request");

            let vm_spec = request
                .get()
                .and_then(commands::worker_capnp::worker::create_vm_params::Reader::get_spec)
                .inspect_err(|err| {
                    error!(
                        ?err,
                        "Invalid create_vm RPC payload: missing or unreadable spec"
                    );
                })?;

            debug!("create_vm RPC payload parsed; converting backend VmSpec");
            let create_spec = vm_spec.try_into().inspect_err(|err| {
                error!(
                    ?err,
                    "Failed converting create_vm payload to backend CreateVmSpec"
                );
            })?;

            let msg = factory.create_vm(create_spec).await.inspect_err(|err| {
                error!(?err, "Factory failed to create VM command from spec");
            })?;

            let id = msg.id().to_string();

            debug!(id, "VM creation command created successfully");
            response.get().set_id(&id);

            // TODO: this could be an issue, and maybe we need a better way to handle the fact that sending a message with the process could fail
            // The current idea is to prepare, create and spawn the vm here.
            // Do we want to retry ourself or we let the user handle the retries?
            if tx.send(Command::Create(msg)).await.is_err() {
                error!(
                    vm_id = id,
                    "Failed to enqueue VM create command to supervisor"
                );
                return Err(capnp::Error::failed(
                    "Failed to send create command to node".into(),
                ));
            }

            info!(vm_id = id, "create_vm RPC handled successfully");
            Ok(())
        })
    }

    fn delete_vm(
        &mut self,
        request: commands::worker_capnp::worker::DeleteVmParams<F::BackendConfig>,
        _: commands::worker_capnp::worker::DeleteVmResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let tx = self.tx.clone();
        let state = self.state.clone();

        logged("deleteVm", self.peer, async move {
            debug!("Received delete_vm RPC request");
            let vm_id = request
                .get()
                .and_then(commands::worker_capnp::worker::delete_vm_params::Reader::get_id)
                .inspect_err(|err| {
                    error!(?err, "Invalid delete_vm RPC payload: missing id");
                })?;

            let vm_id = vm_id.to_string().map_err(|err| {
                error!(?err, "Invalid delete_vm id: non-UTF8 text");
                capnp::Error::failed(format!("invalid vm id utf8: {err}"))
            })?;

            debug!(vm_id = %vm_id, "delete_vm request parsed");
            if !state.exists(&vm_id).await {
                warn!(vm_id = %vm_id, "delete_vm requested unknown VM id");
                return Err(capnp::Error::failed(format!(
                    "VM with id {vm_id} doesn't exists"
                )));
            }
            // TODO: or we could save it in the sqlite database instead of sending a message
            if tx.send(Command::Delete(vm_id)).await.is_err() {
                error!("Failed to enqueue VM delete command to supervisor");
                return Err(capnp::Error::failed(
                    "Failed to send delete command to node".into(),
                ));
            }

            info!("delete_vm RPC handled successfully");
            Ok(())
        })
    }

    fn list_vms(
        &mut self,
        _: commands::worker_capnp::worker::ListVmsParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::ListVmsResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        let worker_id = self.listen_addr.to_string();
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

                let status = if handle.health().await.is_ok() {
                    "running"
                } else {
                    "failed"
                };
                vm.set_status(status);
                vm.set_drifted(false);

                let mut metrics = vm.reborrow().init_metrics();
                metrics.set_cpu_usage(0.0);
                metrics.set_memory_usage(0);
                metrics.set_network_rx_bytes(0);
                metrics.set_network_tx_bytes(0);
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
                .inspect_err(|err| error!(?err, "Invalid pause_vm RPC payload: missing id"))?
                .to_str()
                .map_err(|err| {
                    error!(?err, "Invalid pause_vm id: non-UTF8 text");
                    capnp::Error::failed(format!("invalid vm id utf8: {err}"))
                })?;

            debug!(vm_id, "resume_vm request parsed; spawning background task");

            let guard = state.get().await;
            let Some(handle) = guard.get(vm_id) else {
                warn!(vm_id, "resume_vm requested unknown VM id");
                return Ok(());
            };
            if let Err(err) = handle.resume().await {
                error!(vm_id, ?err, "background resume_vm failed");
                Err(capnp::Error::failed(format!(
                    "background resume failed: {err}"
                )))
            } else {
                info!(vm_id, "background resume_vm succeeded");
                Ok(())
            }
        })
    }

    fn read(
        &mut self,
        _: commands::worker_capnp::worker::ReadParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::ReadResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        debug!("read RPC called");
        let state = self.state.clone();
        let worker_id = self.listen_addr.to_string();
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

    /// Schema 3 commands run from T13; until then each answers failed.
    fn execute(
        &mut self,
        _: commands::worker_capnp::worker::ExecuteParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::ExecuteResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        logged("execute", self.peer, async move {
            response
                .get()
                .init_result()
                .set_failed("not implemented: commands run from T13");
            Ok(())
        })
    }

    /// Each VM by id and IP; tap, MAC and bridge come with T13.
    fn inventory(
        &mut self,
        _: commands::worker_capnp::worker::InventoryParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::InventoryResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("inventory", self.peer, async move {
            let data = state.get().await;
            let mut inventory = response.get().init_inventory();
            inventory.set_version(super::session::inventory_version(
                data.iter().map(|(id, handle)| (id.as_str(), handle.ip())),
            ));
            let count = u32::try_from(data.len()).unwrap_or(u32::MAX);
            let mut vms = inventory.init_vms(count);
            for (index, (id, handle)) in (0..).zip(data.iter()) {
                let mut vm = vms.reborrow().get(index);
                vm.set_id(id.as_str());
                vm.set_ip(handle.ip());
            }
            Ok(())
        })
    }

    /// One sample taken now. The worker keeps no buffer until T14, so
    /// `since` only numbers it: `seq` and `next` are `since + 1`.
    fn metrics(
        &mut self,
        request: commands::worker_capnp::worker::MetricsParams<F::BackendConfig>,
        mut response: commands::worker_capnp::worker::MetricsResults<F::BackendConfig>,
    ) -> capnp::capability::Promise<(), capnp::Error> {
        let state = self.state.clone();
        logged("metrics", self.peer, async move {
            let seq = request.get()?.get_since().saturating_add(1);
            let host = super::metrics::host().await;
            let data = state.get().await;
            let mut batch = response.get().init_batch();
            batch.set_next(seq);
            let mut sample = batch.init_samples(1).get(0);
            sample.set_seq(seq);
            sample.set_at(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX)),
            );
            let mut metrics = sample.reborrow().init_host();
            metrics.set_available_memory(host.mem_available());
            metrics.set_mem_total(host.mem_total());
            metrics.set_mem_available(host.mem_available());
            #[allow(clippy::cast_possible_truncation)] // a load average fits an f32
            metrics.set_load1(host.load1() as f32);
            metrics.set_cpus(u32::try_from(host.cpus()).unwrap_or(u32::MAX));
            let mut vms = sample.init_vms(u32::try_from(data.len()).unwrap_or(u32::MAX));
            for (index, (id, handle)) in (0..).zip(data.iter()) {
                let mut vm = vms.reborrow().get(index);
                vm.set_id(id.as_str());
                let counters = handle.stats().await;
                vm.set_uptime(counters.uptime_s());
                // Cumulative counters; the control plane derives rates.
                let mut metrics = vm.reborrow().init_metrics();
                metrics.set_cpu_ms(counters.cpu_ms());
                metrics.set_memory_usage(counters.rss_bytes());
                metrics.set_network_rx_bytes(counters.net_rx());
                metrics.set_network_tx_bytes(counters.net_tx());
                metrics.set_disk_read_bytes(counters.disk_read());
                metrics.set_disk_write_bytes(counters.disk_write());
                let checked = handle.service_health();
                let mut health = vm
                    .reborrow()
                    .init_health(u32::try_from(checked.len()).unwrap_or(u32::MAX));
                for (index, service) in (0..).zip(&checked) {
                    let mut out = health.reborrow().get(index);
                    out.set_service(service.service());
                    out.set_status(service.status());
                    out.set_failures(service.failures());
                    out.set_checked_at(service.checked_at());
                    out.set_output(service.output());
                }
                let counted = handle.requests();
                let mut requests =
                    vm.init_requests(u32::try_from(counted.len()).unwrap_or(u32::MAX));
                for (index, (path, stats)) in (0..).zip(&counted) {
                    let mut out = requests.reborrow().get(index);
                    out.set_path(path);
                    out.set_requests(stats.requests());
                    out.set_client_errors(stats.client_errors());
                    out.set_server_errors(stats.server_errors());
                    out.set_latency_ms_sum(stats.latency_ms_sum());
                    out.set_latency_ms_max(stats.latency_ms_max());
                }
            }
            Ok(())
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
            let limit = usize::try_from(params.get_limit().clamp(1, MAX_LOG_PAGE)).unwrap_or(1);
            let vms = state.get().await;
            let vm = vms
                .get(id)
                .ok_or_else(|| capnp::Error::failed(format!("unknown vm: {id}")))?;
            vm.with_logs(after, limit, |page| {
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
