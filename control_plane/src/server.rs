//! Central point of communication. Talks to workers and receives requests from the cli.
//!
//! Each `Master` handler is thin translation: extract owned values from the
//! Cap'n Proto readers, forward a domain event over the node channel, and map
//! the typed reply back onto the wire. Content rejections (bad ids, deferred
//! payloads) answer through the `Result` union; only broken framing or a lost
//! node channel becomes a `Promise` failure.
//!
//! `getClusterStatus` writes the node's snapshot: every worker with its host
//! and every VM a worker should run or reports. The history calls
//! (`getGenerations`, `getEvents`, `getWorkerSeries`, `getVmSeries`) read the
//! metrics store directly, not through the node, and answer err when there
//! is none. `register` keeps a worker's `Worker` capability as its session
//! (`directory`) for as long as its connection lives; `getWorker` answers
//! with it. `heartbeat` keeps the worker's runtime status in the node.

use std::{net::SocketAddr, rc::Rc};

use capnp::message::ReaderOptions;
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use futures::AsyncReadExt;
use tracing::{debug, info, instrument};

use crate::metrics::{EndpointSample, HealthSample, HostSample, Store, VmSample};
use crate::{
    directory::{Connection, Sessions},
    dto::{
        ClusterSnapshot, NodeEvent, NodeMessenger, NodeReply, ObservedReport, RequestError,
        WorkerStatusView,
    },
    msglog::{Endpoint, Msg},
    registry::WorkerId,
    store::{DesiredEntry, Generation, VmKey},
};

pub struct Server<T> {
    messenger: NodeMessenger,
    /// The workers' registered capabilities, shared by every connection.
    directory: Rc<Sessions>,
    /// The metrics module's history; none when the config keeps none.
    history: Option<Store>,
    /// Remote address of the connection this bootstrap capability serves,
    /// used as `client:<addr>` in message lines.
    peer: Option<SocketAddr>,
    /// The connection this bootstrap capability serves.
    connection: Option<Connection>,
    _phantom: std::marker::PhantomData<T>,
}

// Manual impl: a derive would require `T: Clone`, which backend markers
// don't implement.
impl<T> Clone for Server<T> {
    fn clone(&self) -> Self {
        Self {
            messenger: self.messenger.clone(),
            directory: Rc::clone(&self.directory),
            history: self.history.clone(),
            peer: self.peer,
            connection: self.connection,
            _phantom: std::marker::PhantomData,
        }
    }
}

impl<T: capnp::traits::Owned + 'static> Server<T> {
    pub fn new(messenger: impl Into<NodeMessenger>) -> Self {
        Server {
            messenger: messenger.into(),
            directory: Rc::new(Sessions::default()),
            history: None,
            peer: None,
            connection: None,
            _phantom: std::marker::PhantomData,
        }
    }

    /// Answers the history calls from `store`.
    #[must_use]
    pub fn with_history(mut self, store: Option<Store>) -> Self {
        self.history = store;
        self
    }

    fn caller(&self) -> Endpoint {
        Endpoint::Client(self.peer)
    }

    #[instrument(skip(self))]
    pub async fn serve(self, addr: SocketAddr) -> Result<(), Box<dyn std::error::Error>> {
        info!(addr = %addr, "Starting server");
        let listener = tokio::net::TcpListener::bind(&addr).await?;
        self.serve_on(listener).await
    }

    /// Serves on a listener that is already bound.
    /// Why: an embedding process binds first, so a taken port is a startup
    /// error there instead of a log line on another thread.
    pub async fn serve_on(
        self,
        listener: tokio::net::TcpListener,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for number in 0_u64.. {
            let (stream, peer_addr) = listener.accept().await?;
            // One bootstrap capability per connection so handlers know
            // which peer and connection they serve.
            let id = Connection::new(number);
            let mut connection = self.clone();
            connection.peer = Some(peer_addr);
            connection.connection = Some(id);
            let client: commands::master_capnp::master::Client<T> =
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
            let sessions = Rc::clone(&self.directory);
            tokio::task::spawn_local(async move {
                if let Err(error) = rpc_system.await {
                    debug!(peer_addr = %peer_addr, %error, "Connection closed");
                }
                // Why: a worker's session lives as long as its connection.
                sessions.disconnect(id);
            });
        }
        Ok(())
    }
}

/// Maps a lost node channel to a Cap'n Proto transport failure.
fn transport_error(err: RequestError) -> capnp::Error {
    capnp::Error::failed(format!("{err}"))
}

/// Reads a text field, mapping non-UTF8 to a Cap'n Proto failure.
fn read_text(reader: capnp::text::Reader<'_>) -> Result<String, capnp::Error> {
    reader
        .to_str()
        .map(str::to_owned)
        .map_err(|err| capnp::Error::failed(format!("invalid utf-8 text field: {err}")))
}

fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Writes the snapshot as `getClusterStatus` answers it: each worker with
/// its host, and every VM a worker should run or reports.
fn write_cluster(
    snapshot: &ClusterSnapshot,
    mut out: commands::common_capnp::cluster_status::Builder<'_>,
) {
    out.set_active_generation(snapshot.generation().map_or(0, Generation::value));
    out.set_active_commit(snapshot.commit());
    out.set_active_intent(snapshot.intent_hash());
    out.set_convergence_percent(snapshot.convergence_percent());
    if let Some((repo, run)) = snapshot.origin() {
        out.set_repo(repo);
        out.set_run(run);
    }
    let views = snapshot.workers();
    let rows: usize = views.iter().map(vm_rows).sum();
    let mut vms = out.reborrow().init_vms(count(rows));
    let mut row = 0;
    for view in views {
        row = write_vms(view, &mut vms, row);
    }
    let mut workers = out.init_workers(count(views.len()));
    for (index, view) in (0..).zip(views) {
        write_worker(view, workers.reborrow().get(index));
    }
}

fn write_worker(
    view: &WorkerStatusView,
    mut out: commands::common_capnp::worker_status::Builder<'_>,
) {
    out.set_id(view.worker_id().as_str());
    out.set_up_to_date(view.is_up_to_date());
    let reported = view.reported();
    out.set_healthy(reported.is_some_and(ObservedReport::is_healthy));
    out.set_generation(reported.map_or(0, ObservedReport::observed_generation));
    out.set_running_vms(reported.map_or(0, |report| count(report.running().len())));
    if let Some(report) = reported {
        let host = report.host();
        let mut metrics = out.init_metrics();
        metrics.set_available_memory(host.mem_available());
        metrics.set_mem_total(host.mem_total());
        metrics.set_mem_available(host.mem_available());
        metrics.set_load1(host.load1());
        metrics.set_cpus(host.cpus());
    }
}

/// The VMs one worker should run, plus those it reports and should not.
fn vm_rows(view: &WorkerStatusView) -> usize {
    let extra = view.reported().map_or(0, |report| {
        report
            .running()
            .iter()
            .filter(|key| !view.desired().contains(key))
            .count()
    });
    view.desired().len() + extra
}

/// Writes [`vm_rows`] rows of `view` from `row` on; returns the next row.
fn write_vms(
    view: &WorkerStatusView,
    out: &mut capnp::struct_list::Builder<'_, commands::common_capnp::vm_status::Owned>,
    mut row: u32,
) -> u32 {
    let reported = view.reported();
    let sample = |key: &VmKey| {
        reported.and_then(|report| report.vms().iter().find(|vm| vm.key() == key.as_str()))
    };
    let running = |key: &VmKey| reported.is_some_and(|report| report.running().contains(key));
    let extra = reported
        .map_or(&[][..], ObservedReport::running)
        .iter()
        .filter(|key| !view.desired().contains(key));
    for (key, desired) in view
        .desired()
        .iter()
        .map(|key| (key, true))
        .chain(extra.map(|key| (key, false)))
    {
        let mut vm = out.reborrow().get(row);
        row += 1;
        vm.set_id(key.as_str());
        vm.set_worker_id(view.worker_id().as_str());
        vm.set_desired(desired);
        vm.set_drifted(!desired);
        match sample(key) {
            Some(sample) => {
                vm.set_status(sample.status());
                vm.set_ip(sample.ip());
                vm.set_uptime(sample.uptime_s());
                write_guest(sample, &mut vm);
                let mut metrics = vm.init_metrics();
                metrics.set_memory_usage(sample.rss_bytes());
                metrics.set_network_rx_bytes(sample.net_rx());
                metrics.set_network_tx_bytes(sample.net_tx());
                metrics.set_cpu_ms(sample.cpu_ms());
                metrics.set_disk_read_bytes(sample.disk_read());
                metrics.set_disk_write_bytes(sample.disk_write());
            }
            None if running(key) => vm.set_status("running"),
            None => vm.set_status("pending"),
        }
    }
    row
}

/// Borrows a text field, mapping non-UTF8 to a Cap'n Proto failure.
fn text(reader: capnp::text::Reader<'_>) -> Result<&str, capnp::Error> {
    reader
        .to_str()
        .map_err(|err| capnp::Error::failed(format!("invalid utf-8 text field: {err}")))
}

/// One VM of a heartbeat, keyed `id`.
fn read_sample(
    id: String,
    vm: commands::common_capnp::running_vm::Reader<'_>,
) -> Result<VmSample, capnp::Error> {
    let counters = vm.get_metrics()?;
    Ok(
        VmSample::new(id, read_text(vm.get_status()?)?, read_text(vm.get_ip()?)?)
            .with_counters(
                vm.get_uptime(),
                counters.get_cpu_ms(),
                counters.get_memory_usage(),
                counters.get_network_rx_bytes(),
                counters.get_network_tx_bytes(),
                counters.get_disk_read_bytes(),
                counters.get_disk_write_bytes(),
            )
            .with_guest(
                read_health(vm.get_health()?)?,
                read_requests(vm.get_requests()?)?,
            ),
    )
}

/// The health results a worker reported for one VM.
fn read_health(
    list: capnp::struct_list::Reader<'_, commands::common_capnp::service_health::Owned>,
) -> Result<Vec<HealthSample>, capnp::Error> {
    list.iter()
        .map(|health| {
            Ok(HealthSample::new(
                read_text(health.get_service()?)?,
                read_text(health.get_status()?)?,
                health.get_failures(),
                health.get_checked_at(),
                read_text(health.get_output()?)?,
            ))
        })
        .collect()
}

/// The proxy counters a worker reported for one VM.
fn read_requests(
    list: capnp::struct_list::Reader<'_, commands::common_capnp::endpoint_stats::Owned>,
) -> Result<Vec<EndpointSample>, capnp::Error> {
    list.iter()
        .map(|path| {
            Ok(EndpointSample::new(
                read_text(path.get_path()?)?,
                path.get_requests(),
                path.get_client_errors(),
                path.get_server_errors(),
                path.get_latency_ms_sum(),
                path.get_latency_ms_max(),
            ))
        })
        .collect()
}

/// Writes a VM's health results and proxy counters into its `VmStatus`.
fn write_guest(sample: &VmSample, vm: &mut commands::common_capnp::vm_status::Builder<'_>) {
    let mut health = vm.reborrow().init_health(count(sample.health().len()));
    for (index, service) in (0..).zip(sample.health()) {
        let mut out = health.reborrow().get(index);
        out.set_service(service.service());
        out.set_status(service.status());
        out.set_failures(service.failures());
        out.set_checked_at(service.checked_at());
        out.set_output(service.output());
    }
    let mut requests = vm.reborrow().init_requests(count(sample.requests().len()));
    for (index, path) in (0..).zip(sample.requests()) {
        let mut out = requests.reborrow().get(index);
        out.set_path(path.path());
        out.set_requests(path.requests());
        out.set_client_errors(path.client_errors());
        out.set_server_errors(path.server_errors());
        out.set_latency_ms_sum(path.latency_ms_sum());
        out.set_latency_ms_max(path.latency_ms_max());
    }
}

/// Seconds since the epoch.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The answer when the config keeps no history.
const NO_HISTORY: &str = "no [metrics] in the control plane config: no history is kept";
/// Most rows one history call answers.
const MAX_ROWS: u32 = 1000;

/// Serializes one borrowed spec into owned bytes for Node retention.
fn serialize_spec<T: capnp::traits::Owned>(
    spec: commands::common_capnp::vm_spec::Reader<'_, T>,
) -> Result<Vec<u8>, capnp::Error> {
    let mut message = capnp::message::Builder::new_default();
    message.set_root(spec)?;
    let mut bytes = Vec::new();
    capnp::serialize::write_message(&mut bytes, &message)?;
    Ok(bytes)
}

/// Serializes one borrowed struct into owned bytes for Node retention.
fn serialize<O: capnp::traits::Owned>(
    value: impl capnp::traits::SetterInput<O>,
) -> Result<Vec<u8>, capnp::Error> {
    let mut message = capnp::message::Builder::new_default();
    message.set_root::<O>(value)?;
    let mut bytes = Vec::new();
    capnp::serialize::write_message(&mut bytes, &message)?;
    Ok(bytes)
}

/// Hands a worker's report to the node and writes its answer into
/// `result`. Whether the node kept it.
async fn reported(
    messenger: NodeMessenger,
    event: NodeEvent,
    mut result: commands::common_capnp::result::Builder<
        '_,
        commands::common_capnp::empty::Owned,
        capnp::text::Owned,
    >,
    msg: &mut Msg,
) -> Result<bool, capnp::Error> {
    match messenger.request(event).await.map_err(transport_error)? {
        Ok(NodeReply::Reported) => {
            result.init_ok();
            msg.ok();
            Ok(true)
        }
        Err(error) => {
            result.set_err(error.to_string().as_str())?;
            msg.rejected(&error);
            Ok(false)
        }
        Ok(unexpected) => Err(capnp::Error::failed(format!(
            "node returned unexpected reply for a report: {unexpected:?}"
        ))),
    }
}

impl<T: capnp::traits::Owned + 'static> commands::master_capnp::master::Server<T> for Server<T> {
    fn publish_state(
        &mut self,
        params: commands::master_capnp::master::PublishStateParams<T>,
        mut results: commands::master_capnp::master::PublishStateResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("publish", "publishState", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let commit = read_text(params.get_commit()?)?;
            let generation = Generation::new(params.get_generation());
            let intent_hash = read_text(params.get_intent_hash()?)?;
            let wire_specs = params.get_vm_specs()?;
            msg.set_generation(generation.value());
            msg.set_count(usize::try_from(wire_specs.len()).unwrap_or(usize::MAX));

            info!(
                generation = generation.value(),
                ?commit,
                ?intent_hash,
                specs = wire_specs.len(),
                "Publish request"
            );

            // Specs carry explicit identity (id) and placement (targetWorker);
            // blank ids and unparseable targets fail loudly through the
            // Result union, and undeclared targets fail in Node. Payloads are
            // retained opaquely for getAssignment rebuilds (plan T09).
            let mut entries = Vec::new();
            for spec in wire_specs {
                let raw_id = read_text(spec.get_id()?)?;
                let key = match VmKey::new(raw_id) {
                    Ok(key) => key,
                    Err(err) => {
                        results
                            .get()
                            .get_result()?
                            .set_err(format!("{err}").as_str())?;
                        msg.rejected(&err);
                        return Ok(());
                    }
                };
                let raw_target = read_text(spec.get_target_worker()?)?;
                let target = match WorkerId::new(raw_target) {
                    Ok(target) => target,
                    Err(err) => {
                        results
                            .get()
                            .get_result()?
                            .set_err(format!("{err}").as_str())?;
                        msg.rejected(&err);
                        return Ok(());
                    }
                };
                let bytes = serialize_spec(spec)
                    .map_err(|err| capnp::Error::failed(format!("serialize spec {key}: {err}")))?;
                entries.push(DesiredEntry::new(key, target).with_spec(bytes));
            }

            let reply = messenger
                .request(NodeEvent::PublishState {
                    commit,
                    generation,
                    intent_hash,
                    entries,
                })
                .await
                .map_err(transport_error)?;
            match reply {
                Err(node_err) => {
                    results
                        .get()
                        .get_result()?
                        .set_err(format!("{node_err}").as_str())?;
                    msg.rejected(&node_err);
                    return Ok(());
                }
                Ok(NodeReply::Published(active)) => {
                    debug!(generation = active.value(), "Publish stored");
                    msg.ok();
                    let _ = results.get().get_result()?.init_ok();
                }
                Ok(unexpected) => {
                    return Err(capnp::Error::failed(format!(
                        "node returned unexpected reply for publishState: {unexpected:?}"
                    )));
                }
            }
            Ok(())
        })
    }

    fn get_assignment(
        &mut self,
        params: commands::master_capnp::master::GetAssignmentParams<T>,
        mut results: commands::master_capnp::master::GetAssignmentResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("poll", "getAssignment", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let raw_id = read_text(params.get_worker_id()?)?;
            let last_seen_generation = params.get_last_seen_generation();

            debug!(worker = %raw_id, last_seen_generation, "Getting assignment");

            let worker_id = match WorkerId::new(raw_id) {
                Ok(id) => id,
                Err(err) => {
                    results
                        .get()
                        .get_result()?
                        .set_err(format!("{err}").as_str())?;
                    msg.rejected(&err);
                    return Ok(());
                }
            };
            msg.set_caller_worker(worker_id.as_str());

            let reply = messenger
                .request(NodeEvent::GetAssignment {
                    worker_id: worker_id.clone(),
                    last_seen_generation,
                })
                .await
                .map_err(transport_error)?;
            let assignment = match reply {
                Err(node_err) => {
                    results
                        .get()
                        .get_result()?
                        .set_err(format!("{node_err}").as_str())?;
                    msg.rejected(&node_err);
                    return Ok(());
                }
                Ok(NodeReply::Assignment(assignment)) => assignment,
                Ok(unexpected) => {
                    return Err(capnp::Error::failed(format!(
                        "node returned unexpected reply for getAssignment: {unexpected:?}"
                    )));
                }
            };

            let served = assignment.generation().map_or(0, Generation::value);
            msg.set_generation(served);
            msg.set_count(assignment.vms().len());
            msg.set_unchanged(assignment.vms().is_empty() && served == last_seen_generation);
            msg.ok();

            let mut ok = results.get().get_result()?.init_ok();
            ok.set_generation(assignment.generation().map_or(0, Generation::value));
            // Rebuild each desiredVm from its retained payload: validated key
            // and requesting worker for identity (they equal the stored
            // texts by construction), opaque backend bytes for the spec.
            // Note the response list is branded any_pointer (generated
            // code), so the backend crosses via set_as.
            let vms = assignment.vms();
            let mut desired = ok.init_desired_vms(u32::try_from(vms.len()).unwrap_or(u32::MAX));
            for (index, vm) in vms.iter().enumerate() {
                let message =
                    capnp::serialize::read_message(&mut &vm.spec()[..], ReaderOptions::default())
                        .map_err(|err| {
                        capnp::Error::failed(format!("stored spec for {}: {err}", vm.key()))
                    })?;
                let stored = message
                    .get_root::<commands::common_capnp::vm_spec::Reader<T>>()
                    .map_err(|err| {
                        capnp::Error::failed(format!("stored spec for {}: {err}", vm.key()))
                    })?;
                let mut slot = desired
                    .reborrow()
                    .get(u32::try_from(index).expect("assignment index fits in u32"));
                slot.set_id(vm.key().as_str());
                slot.set_target_worker(worker_id.as_str());
                // The ingress routes travel with the spec (format 2).
                slot.set_routes(stored.get_routes()?)?;
                slot.init_spec()
                    .set_as::<T>(stored.get_spec()?)
                    .map_err(|err| {
                        capnp::Error::failed(format!("stored spec for {}: {err}", vm.key()))
                    })?;
            }
            Ok(())
        })
    }

    fn push_data(
        &mut self,
        params: commands::master_capnp::master::PushDataParams<T>,
        mut results: commands::master_capnp::master::PushDataResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("heartbeat", "pushData", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let raw_id = read_text(params.get_worker_id()?)?;
            let observed_generation = params.get_observed_generation();

            let worker_id = match WorkerId::new(raw_id) {
                Ok(id) => id,
                Err(err) => {
                    results
                        .get()
                        .get_result()?
                        .set_err(format!("{err}").as_str())?;
                    msg.rejected(&err);
                    return Ok(());
                }
            };
            msg.set_caller_worker(worker_id.as_str());

            let wire_vms = params.get_running_vms()?;
            let mut running = Vec::new();
            let mut samples = Vec::with_capacity(wire_vms.len() as usize);
            for vm in wire_vms {
                let id = read_text(vm.get_id()?)?;
                samples.push(read_sample(id.clone(), vm)?);
                match VmKey::new(id) {
                    Ok(key) => running.push(key),
                    Err(err) => {
                        results
                            .get()
                            .get_result()?
                            .set_err(format!("{err}").as_str())?;
                        msg.rejected(&err);
                        return Ok(());
                    }
                }
            }
            msg.set_generation(observed_generation);
            msg.set_count(running.len());
            let metrics = params.get_metrics()?;
            debug!(
                worker = %worker_id,
                observed_generation,
                running = running.len(),
                cpu = metrics.get_available_cpu(),
                memory = metrics.get_available_memory(),
                disk = metrics.get_disk_usage(),
                uptime = metrics.get_uptime(),
                "Worker pushing data"
            );

            // Narrowed T04: Node keeps keys plus liveness only; `healthy`
            // here means "sent a heartbeat". Metrics gain stored fields in
            // the spec follow-up.
            let host = HostSample::new(
                metrics.get_mem_total(),
                metrics.get_mem_available(),
                metrics.get_load1(),
                metrics.get_cpus(),
            );
            let report = ObservedReport::new(worker_id, observed_generation, running, true)
                .with_samples(samples, host);
            let reply = messenger
                .request(NodeEvent::PushData { report })
                .await
                .map_err(transport_error)?;
            match reply {
                Err(node_err) => {
                    results
                        .get()
                        .get_result()?
                        .set_err(format!("{node_err}").as_str())?;
                    msg.rejected(&node_err);
                }
                Ok(NodeReply::Observed) => {
                    msg.ok();
                    let _ = results.get().get_result()?.init_ok();
                }
                Ok(unexpected) => {
                    return Err(capnp::Error::failed(format!(
                        "node returned unexpected reply for pushData: {unexpected:?}"
                    )));
                }
            }
            Ok(())
        })
    }

    fn get_cluster_status(
        &mut self,
        params: commands::master_capnp::master::GetClusterStatusParams<T>,
        mut results: commands::master_capnp::master::GetClusterStatusResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start(
            "status",
            "getClusterStatus",
            self.caller(),
            Endpoint::Myself,
        );
        ::capnp::capability::Promise::from_future(async move {
            params.get()?;
            debug!("Getting cluster status");

            let reply = messenger
                .request(NodeEvent::GetClusterStatus)
                .await
                .map_err(transport_error)?;
            let snapshot = match reply {
                Err(node_err) => {
                    return Err(capnp::Error::failed(format!("{node_err}")));
                }
                Ok(NodeReply::Cluster(snapshot)) => snapshot,
                Ok(unexpected) => {
                    return Err(capnp::Error::failed(format!(
                        "node returned unexpected reply for getClusterStatus: {unexpected:?}"
                    )));
                }
            };

            msg.set_generation(snapshot.generation().map_or(0, Generation::value));
            msg.set_count(snapshot.workers().len());
            msg.ok();
            write_cluster(&snapshot, results.get().init_status());
            Ok(())
        })
    }

    fn get_worker(
        &mut self,
        params: commands::master_capnp::master::GetWorkerParams<T>,
        mut results: commands::master_capnp::master::GetWorkerResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let directory = self.directory.clone();
        let mut msg = Msg::start("status", "getWorker", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let raw_id = read_text(params.get_worker_id()?)?;
            debug!(worker = %raw_id, "Getting worker capability");

            let worker_id =
                WorkerId::new(raw_id).map_err(|err| capnp::Error::failed(format!("{err}")))?;
            msg.set_worker(worker_id.as_str());
            let reply = messenger
                .request(NodeEvent::GetWorker {
                    worker_id: worker_id.clone(),
                })
                .await
                .map_err(transport_error)?;
            let view = match reply {
                Err(node_err) => {
                    return Err(capnp::Error::failed(format!("{node_err}")));
                }
                Ok(NodeReply::Worker(view)) => view,
                Ok(unexpected) => {
                    return Err(capnp::Error::failed(format!(
                        "node returned unexpected reply for getWorker: {unexpected:?}"
                    )));
                }
            };
            if view.is_none() {
                return Err(capnp::Error::failed(format!("unknown worker: {worker_id}")));
            }
            let client = directory
                .lookup(&worker_id)
                .map_err(|err| capnp::Error::failed(format!("{err}")))?;
            results.get().set_worker(client);
            msg.ok();
            Ok(())
        })
    }

    fn register(
        &mut self,
        params: commands::master_capnp::master::RegisterParams<T>,
        mut results: commands::master_capnp::master::RegisterResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let sessions = Rc::clone(&self.directory);
        let connection = self.connection;
        let mut msg = Msg::start("register", "register", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let registration = params.get_registration()?;
            let worker_id = match deployment::Worker::read(registration)
                .map_err(|error| error.to_string())
                .and_then(|worker| WorkerId::new(worker.id()).map_err(|error| error.to_string()))
            {
                Ok(id) => id,
                Err(error) => {
                    results.get().get_result()?.set_err(error.as_str())?;
                    msg.rejected(&error);
                    return Ok(());
                }
            };
            msg.set_caller_worker(worker_id.as_str());
            let Some(connection) = connection else {
                return Err(capnp::Error::failed(String::from(
                    "register outside a served connection",
                )));
            };
            let event = NodeEvent::Register {
                worker_id: worker_id.clone(),
                registration: serialize::<commands::common_capnp::registration::Owned>(
                    registration,
                )?,
            };
            if reported(messenger, event, results.get().get_result()?, &mut msg).await? {
                // Why: capabilities are untyped on the wire; see `directory`.
                let client =
                    capnp::capability::FromClientHook::new(params.get_worker()?.client.hook);
                sessions.register(worker_id, connection, client);
            }
            Ok(())
        })
    }

    fn heartbeat(
        &mut self,
        params: commands::master_capnp::master::HeartbeatParams<T>,
        mut results: commands::master_capnp::master::HeartbeatResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("heartbeat", "heartbeat", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let heartbeat = params.get()?.get_heartbeat()?;
            let mut status = deployment::Status::new();
            let worker_id = match status
                .read(heartbeat)
                .map_err(|error| error.to_string())
                .and_then(|worker| WorkerId::new(worker).map_err(|error| error.to_string()))
            {
                Ok(id) => id,
                Err(error) => {
                    results.get().get_result()?.set_err(error.as_str())?;
                    msg.rejected(&error);
                    return Ok(());
                }
            };
            msg.set_caller_worker(worker_id.as_str());
            msg.set_count(heartbeat.get_vms()?.len() as usize);
            let event = NodeEvent::Heartbeat {
                worker_id,
                heartbeat: serialize::<commands::common_capnp::heartbeat::Owned>(heartbeat)?,
            };
            reported(messenger, event, results.get().get_result()?, &mut msg).await?;
            Ok(())
        })
    }

    fn get_generations(
        &mut self,
        params: commands::master_capnp::master::GetGenerationsParams<T>,
        mut results: commands::master_capnp::master::GetGenerationsResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let history = self.history.clone();
        ::capnp::capability::Promise::from_future(async move {
            let limit = params.get()?.get_limit().clamp(1, MAX_ROWS);
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.generations(limit).await {
                Ok(rows) => {
                    let mut items = result.init_ok().init_items(count(rows.len()));
                    for (index, row) in (0..).zip(&rows) {
                        row.write(items.reborrow().get(index));
                    }
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_events(
        &mut self,
        params: commands::master_capnp::master::GetEventsParams<T>,
        mut results: commands::master_capnp::master::GetEventsResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let history = self.history.clone();
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let since = params.get_since();
            let limit = params.get_limit().clamp(1, MAX_ROWS);
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.events(since, limit).await {
                Ok(rows) => {
                    let mut items = result.init_ok().init_items(count(rows.len()));
                    for (index, row) in (0..).zip(&rows) {
                        row.write(items.reborrow().get(index));
                    }
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_worker_series(
        &mut self,
        params: commands::master_capnp::master::GetWorkerSeriesParams<T>,
        mut results: commands::master_capnp::master::GetWorkerSeriesResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let history = self.history.clone();
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let worker = text(params.get_worker_id()?)?;
            let since = params.get_since();
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.host_series(worker, since, now()).await {
                Ok(points) => {
                    let mut items = result.init_ok().init_points(count(points.len()));
                    for (index, point) in (0..).zip(&points) {
                        point.write(items.reborrow().get(index));
                    }
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_vm_series(
        &mut self,
        params: commands::master_capnp::master::GetVmSeriesParams<T>,
        mut results: commands::master_capnp::master::GetVmSeriesResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let history = self.history.clone();
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let worker = text(params.get_worker_id()?)?;
            let vm = text(params.get_vm_id()?)?;
            let since = params.get_since();
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.vm_series(worker, vm, since, now()).await {
                Ok(points) => {
                    let mut items = result.init_ok().init_points(count(points.len()));
                    for (index, point) in (0..).zip(&points) {
                        point.write(items.reborrow().get(index));
                    }
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_request_series(
        &mut self,
        params: commands::master_capnp::master::GetRequestSeriesParams<T>,
        mut results: commands::master_capnp::master::GetRequestSeriesResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let history = self.history.clone();
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let worker = text(params.get_worker_id()?)?;
            let vm = text(params.get_vm_id()?)?;
            let since = params.get_since();
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.request_series(worker, vm, since, now()).await {
                Ok(points) => {
                    let mut items = result.init_ok().init_points(count(points.len()));
                    for (index, point) in (0..).zip(&points) {
                        point.write(items.reborrow().get(index));
                    }
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use capnp::message::ReaderOptions;
    use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
    use futures::AsyncReadExt;
    use tokio::sync::mpsc::channel;
    use tokio_util::compat::TokioAsyncReadCompatExt;

    use super::Server;
    use crate::{
        dto::NodeMessenger,
        node::Node,
        registry::{DeclaredWorker, WorkerId},
    };

    use commands::{ch_capnp::vm_config, master_capnp::master, worker_capnp::worker};

    fn declared(name: &str) -> DeclaredWorker {
        DeclaredWorker::new(WorkerId::new(name).expect("test worker id must be valid"))
    }

    /// Binds an ephemeral loopback port, serves one `Master` on it, and
    /// returns the address. Runs inside the caller's `LocalSet`.
    async fn spawn_master_server<T>(declared_workers: Vec<DeclaredWorker>) -> std::net::SocketAddr
    where
        T: capnp::traits::Owned + 'static,
    {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("probe bind");
        let addr = probe.local_addr().expect("probe addr");
        drop(probe);

        let (tx, rx) = channel(16);
        let node = Node::new(rx, Vec::new(), declared_workers);
        let _node_task = tokio::spawn(node.run());
        let server = Server::<T>::new(NodeMessenger::from(tx));
        let _serve_task = tokio::task::spawn_local(server.serve(addr));
        // Yield once so the listener binds before the client dials.
        tokio::task::yield_now().await;
        addr
    }

    async fn connect_master<T>(
        addr: std::net::SocketAddr,
    ) -> commands::master_capnp::master::Client<T>
    where
        T: capnp::traits::Owned,
    {
        let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
        stream.set_nodelay(true).expect("nodelay");
        let (reader, writer) = TokioAsyncReadCompatExt::compat(stream).split();
        let network = twoparty::VatNetwork::new(
            futures::io::BufReader::new(reader),
            futures::io::BufWriter::new(writer),
            rpc_twoparty_capnp::Side::Client,
            ReaderOptions::default(),
        );
        let mut rpc_system = RpcSystem::new(Box::new(network), None);
        let client = rpc_system.bootstrap(rpc_twoparty_capnp::Side::Server);
        tokio::task::spawn_local(rpc_system);
        client
    }

    fn rpc_text(err: impl std::fmt::Display) -> String {
        format!("rpc: {err}")
    }

    /// Decodes a `Result(Empty, Text)` union into `Ok(())` / `Err(text)`.
    fn decode_empty(
        result: commands::common_capnp::result::Reader<
            commands::common_capnp::empty::Owned,
            capnp::text::Owned,
        >,
    ) -> Result<(), String> {
        match result
            .which()
            .map_err(|_| "schema discriminant".to_string())?
        {
            commands::common_capnp::result::Which::Ok(_) => Ok(()),
            commands::common_capnp::result::Which::Err(text) => Err(text
                .map_err(rpc_text)?
                .to_str()
                .map_err(rpc_text)?
                .to_owned()),
        }
    }

    async fn publish_ch(
        client: &master::Client<vm_config::Owned>,
        commit: &str,
        generation: u64,
        specs: &[(&str, &str, &str)],
    ) -> Result<(), String> {
        let mut request = client.publish_state_request();
        {
            let mut params = request.get();
            params.set_commit(commit);
            params.set_generation(generation);
            params.set_intent_hash("intent");
            let count = u32::try_from(specs.len()).unwrap_or(u32::MAX);
            let mut wire = params.reborrow().init_vm_specs(count);
            for (index, (id, target, kernel)) in specs.iter().enumerate() {
                let index = u32::try_from(index).unwrap_or(u32::MAX);
                let mut slot = wire.reborrow().get(index);
                slot.set_id(id);
                slot.set_target_worker(target);
                let mut payload = slot.reborrow().init_spec();
                {
                    let mut payload_config = payload.reborrow().init_payload();
                    payload_config.set_kernel(kernel);
                    payload_config.set_cmdline("console=ttyS0");
                    payload_config.set_initramfs("initrd");
                }
                {
                    let mut cpus = payload.reborrow().init_cpus();
                    cpus.set_boot_vcpus(2);
                    cpus.set_max_vcpus(2);
                }
                {
                    let mut memory = payload.reborrow().init_memory();
                    memory.set_size(1024);
                }
            }
        }
        let response = request.send().promise.await.map_err(rpc_text)?;
        decode_empty(
            response
                .get()
                .map_err(rpc_text)?
                .get_result()
                .map_err(rpc_text)?,
        )
    }

    async fn assignment_ch(
        client: &master::Client<vm_config::Owned>,
        worker: &str,
        last_seen: u64,
    ) -> Result<(u64, Vec<(String, String, String)>), String> {
        fn text(reader: capnp::text::Reader<'_>) -> Result<String, String> {
            reader.to_str().map(str::to_owned).map_err(rpc_text)
        }

        let mut request = client.get_assignment_request();
        {
            let mut params = request.get();
            params.set_worker_id(worker);
            params.set_last_seen_generation(last_seen);
        }
        let response = request.send().promise.await.map_err(rpc_text)?;
        match response
            .get()
            .map_err(rpc_text)?
            .get_result()
            .map_err(rpc_text)?
            .which()
            .map_err(|_| "schema discriminant".to_string())?
        {
            commands::common_capnp::result::Which::Ok(assignment) => {
                let assignment = assignment.map_err(rpc_text)?;
                let generation = assignment.get_generation();
                let wire = assignment.get_desired_vms().map_err(rpc_text)?;
                let mut specs = Vec::new();
                for spec in wire {
                    let id = text(spec.get_id().map_err(rpc_text)?)?;
                    let target = text(spec.get_target_worker().map_err(rpc_text)?)?;
                    // Response specs are branded any_pointer (generated
                    // code); convert back to the backend struct for reads.
                    let backend: commands::ch_capnp::vm_config::Reader<'_> = spec
                        .get_spec()
                        .map_err(rpc_text)?
                        .get_as()
                        .map_err(rpc_text)?;
                    let kernel = text(
                        backend
                            .get_payload()
                            .map_err(rpc_text)?
                            .get_kernel()
                            .map_err(rpc_text)?,
                    )?;
                    specs.push((id, target, kernel));
                }
                Ok((generation, specs))
            }
            commands::common_capnp::result::Which::Err(text) => Err(text
                .map_err(rpc_text)?
                .to_str()
                .map_err(rpc_text)?
                .to_owned()),
        }
    }

    async fn push_heartbeat<T>(
        client: &commands::master_capnp::master::Client<T>,
        worker: &str,
        observed_generation: u64,
        vm_ids: &[&str],
    ) -> Result<(), String>
    where
        T: capnp::traits::Owned + Unpin + 'static,
    {
        let mut request = client.push_data_request();
        {
            let mut params = request.get();
            params.set_worker_id(worker);
            params.set_observed_generation(observed_generation);
            {
                let count = u32::try_from(vm_ids.len()).unwrap_or(u32::MAX);
                let mut vms = params.reborrow().init_running_vms(count);
                for (index, id) in vm_ids.iter().enumerate() {
                    let index = u32::try_from(index).unwrap_or(u32::MAX);
                    let mut vm = vms.reborrow().get(index);
                    vm.set_id(id);
                    vm.set_content_hash("hash-a");
                    vm.set_status("running");
                    vm.set_uptime(7);
                    let mut vm_metrics = vm.reborrow().init_metrics();
                    vm_metrics.set_cpu_usage(0.5);
                    vm_metrics.set_memory_usage(8);
                    vm_metrics.set_network_rx_bytes(1);
                    vm_metrics.set_network_tx_bytes(2);
                }
            }
            {
                let mut metrics = params.reborrow().init_metrics();
                metrics.set_available_cpu(0.5);
                metrics.set_available_memory(1024);
                metrics.set_disk_usage(2048);
                metrics.set_uptime(9);
            }
        }
        let response = request.send().promise.await.map_err(rpc_text)?;
        decode_empty(
            response
                .get()
                .map_err(rpc_text)?
                .get_result()
                .map_err(rpc_text)?,
        )
    }

    #[tokio::test(flavor = "current_thread")]
    // Roundtrip covers publish/filter/republish/heartbeat/status in one
    // flow; splitting would re-pay the loopback setup per case.
    #[allow(clippy::too_many_lines)]
    async fn master_roundtrip_serves_node_state() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let addr = spawn_master_server::<commands::ch_capnp::vm_config::Owned>(vec![
                    declared("w1"),
                    declared("w2"),
                ])
                .await;
                let client: master::Client<vm_config::Owned> = connect_master(addr).await;

                // Publish two specs for explicit workers.
                publish_ch(
                    &client,
                    "abc",
                    1,
                    &[("vm-a", "w1", "vmlinux-a"), ("vm-b", "w2", "vmlinux-b")],
                )
                .await
                .expect("publish");

                // Blank ids fail loudly instead of poisoning keys.
                let err = publish_ch(&client, "abc", 2, &[("", "w1", "vmlinux-x")])
                    .await
                    .expect_err("blank id must fail");
                assert!(err.contains("must not be empty"), "unexpected error: {err}");

                // Unknown targets fail loudly instead of dropping VMs.
                let err = publish_ch(&client, "abc", 2, &[("vm-z", "ghost", "vmlinux-x")])
                    .await
                    .expect_err("unknown target must fail");
                assert!(err.contains("undeclared worker"), "unexpected error: {err}");

                // Polls return semantically equal specs per worker.
                let (generation, specs) = assignment_ch(&client, "w1", 0).await.expect("w1 poll");
                assert_eq!(generation, 1);
                assert_eq!(
                    specs,
                    vec![(
                        "vm-a".to_string(),
                        "w1".to_string(),
                        "vmlinux-a".to_string()
                    )]
                );
                let (generation, specs) = assignment_ch(&client, "w2", 0).await.expect("w2 poll");
                assert_eq!(generation, 1);
                assert_eq!(
                    specs,
                    vec![(
                        "vm-b".to_string(),
                        "w2".to_string(),
                        "vmlinux-b".to_string()
                    )]
                );
                let (generation, specs) = assignment_ch(&client, "ghost", 0)
                    .await
                    .expect("ghost poll");
                assert_eq!(generation, 1);
                assert!(specs.is_empty(), "{specs:?}");

                // Republishing replaces wholesale: vm-a moves to w2.
                publish_ch(&client, "def", 2, &[("vm-a", "w2", "vmlinux-a")])
                    .await
                    .expect("republish");
                let (generation, specs) = assignment_ch(&client, "w1", 1).await.expect("w1 repoll");
                assert_eq!(generation, 2);
                assert!(specs.is_empty(), "{specs:?}");
                let (generation, specs) = assignment_ch(&client, "w2", 1).await.expect("w2 repoll");
                assert_eq!(generation, 2);
                assert_eq!(
                    specs,
                    vec![(
                        "vm-a".to_string(),
                        "w2".to_string(),
                        "vmlinux-a".to_string()
                    )]
                );

                // Stale generations are rejected; the active one stands.
                let err = publish_ch(&client, "abc", 1, &[])
                    .await
                    .expect_err("stale publish must fail");
                assert!(err.contains("stale"), "unexpected error: {err}");

                push_heartbeat(&client, "w2", 2, &["vm-a"])
                    .await
                    .expect("push");

                // Blank running-vm ids fail loudly instead of poisoning keys.
                let err = push_heartbeat(&client, "w2", 2, &[""])
                    .await
                    .expect_err("blank vm id must fail");
                assert!(err.contains("vm key"), "unexpected error: {err}");

                let request = client.get_cluster_status_request();
                let response = request
                    .send()
                    .promise
                    .await
                    .map_err(rpc_text)
                    .expect("status rpc");
                let status = response
                    .get()
                    .map_err(rpc_text)
                    .expect("status response")
                    .get_status()
                    .map_err(rpc_text)
                    .expect("status body");
                assert_eq!(status.get_active_generation(), 2);
                assert_eq!(
                    status
                        .get_active_commit()
                        .map_err(rpc_text)
                        .expect("commit")
                        .to_str()
                        .map_err(rpc_text)
                        .expect("commit text"),
                    "def"
                );
                assert_eq!(status.get_convergence_percent(), 50);
                assert_eq!(
                    status
                        .get_workers()
                        .map_err(rpc_text)
                        .expect("workers")
                        .len(),
                    2
                );
                // vm-a is wanted on w2 and reported there, without counters.
                let vms = status.get_vms().map_err(rpc_text).expect("vms");
                assert_eq!(vms.len(), 1);
                let vm = vms.get(0);
                assert_eq!(vm.get_id().unwrap().to_str().unwrap(), "vm-a");
                assert_eq!(vm.get_worker_id().unwrap().to_str().unwrap(), "w2");
                assert_eq!(vm.get_status().unwrap().to_str().unwrap(), "running");
                assert!(vm.get_desired());
                assert!(!vm.get_drifted());

                // No [metrics]: history calls answer err, not a failure.
                let mut request = client.get_events_request();
                request.get().set_limit(10);
                let response = request.send().promise.await.expect("events rpc");
                match response
                    .get()
                    .unwrap()
                    .get_result()
                    .unwrap()
                    .which()
                    .unwrap()
                {
                    commands::common_capnp::result::Which::Err(message) => assert!(
                        message.unwrap().to_str().unwrap().contains("no [metrics]"),
                        "unexpected message"
                    ),
                    commands::common_capnp::result::Which::Ok(_) => {
                        panic!("events without history must answer err")
                    }
                }

                // Unknown worker: capability error, not a silent empty.
                let mut request = client.get_worker_request();
                request.get().set_worker_id("ghost");
                match request.send().promise.await {
                    Err(err) => assert!(
                        format!("{err}").contains("unknown worker"),
                        "unexpected error: {err}"
                    ),
                    Ok(_) => panic!("ghost worker must fail"),
                }

                // Declared worker that never registered: clear unavailability.
                let mut request = client.get_worker_request();
                request.get().set_worker_id("w1");
                match request.send().promise.await {
                    Err(err) => assert!(
                        format!("{err}").contains("not connected"),
                        "unexpected error: {err}"
                    ),
                    Ok(_) => panic!("w1 never registered"),
                }
            })
            .await;
    }

    /// Stub `Worker` implementation backing directory Ok-path tests.
    struct StubWorkerServer;

    impl commands::worker_capnp::worker::Server<capnp::any_pointer::Owned> for StubWorkerServer {
        fn read(
            &mut self,
            _: commands::worker_capnp::worker::ReadParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::ReadResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn list_vms(
            &mut self,
            _: commands::worker_capnp::worker::ListVmsParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::ListVmsResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn create_vm(
            &mut self,
            _: commands::worker_capnp::worker::CreateVmParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::CreateVmResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn delete_vm(
            &mut self,
            _: commands::worker_capnp::worker::DeleteVmParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::DeleteVmResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn pause_vm(
            &mut self,
            _: commands::worker_capnp::worker::PauseVmParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::PauseVmResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn resume_vm(
            &mut self,
            _: commands::worker_capnp::worker::ResumeVmParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::ResumeVmResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn snapshot_vm(
            &mut self,
            _: commands::worker_capnp::worker::SnapshotVmParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::SnapshotVmResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn backup_disk(
            &mut self,
            _: commands::worker_capnp::worker::BackupDiskParams<capnp::any_pointer::Owned>,
            _: commands::worker_capnp::worker::BackupDiskResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            capnp::capability::Promise::err(capnp::Error::failed("stub".to_string()))
        }

        fn execute(
            &mut self,
            _: commands::worker_capnp::worker::ExecuteParams<capnp::any_pointer::Owned>,
            mut results: commands::worker_capnp::worker::ExecuteResults<capnp::any_pointer::Owned>,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            results.get().init_result().set_applied(());
            capnp::capability::Promise::ok(())
        }
    }

    /// Dials `addr` as a worker does; aborting the handle closes the
    /// connection.
    async fn connect_worker(
        addr: std::net::SocketAddr,
    ) -> (
        master::Client<capnp::any_pointer::Owned>,
        tokio::task::JoinHandle<Result<(), capnp::Error>>,
    ) {
        let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let (reader, writer) = TokioAsyncReadCompatExt::compat(stream).split();
        let network = twoparty::VatNetwork::new(
            futures::io::BufReader::new(reader),
            futures::io::BufWriter::new(writer),
            rpc_twoparty_capnp::Side::Client,
            ReaderOptions::default(),
        );
        let mut rpc_system = RpcSystem::new(Box::new(network), None);
        let client = rpc_system.bootstrap(rpc_twoparty_capnp::Side::Server);
        (client, tokio::task::spawn_local(rpc_system))
    }

    /// Registers `id` with a stub capability; the answer as `Ok` or the text.
    async fn register(
        client: &master::Client<capnp::any_pointer::Owned>,
        id: &str,
    ) -> Result<(), String> {
        let mut request = client.register_request();
        let mut registration = request.get().init_registration();
        registration.set_worker_id(id);
        let mut ceiling = registration.init_ceiling();
        ceiling.set_cpus(4);
        ceiling.set_memory_mi_b(4096);
        let stub: worker::Client<capnp::any_pointer::Owned> =
            capnp_rpc::new_client(StubWorkerServer);
        request.get().set_worker(stub);
        let response = request.send().promise.await.map_err(rpc_text)?;
        decode_empty(
            response
                .get()
                .map_err(rpc_text)?
                .get_result()
                .map_err(rpc_text)?,
        )
    }

    /// Runs one command on `id` through the control plane's `getWorker`.
    async fn execute_on(
        client: &master::Client<capnp::any_pointer::Owned>,
        id: &str,
    ) -> Result<(), String> {
        let mut request = client.get_worker_request();
        request.get().set_worker_id(id);
        let response = request.send().promise.await.map_err(rpc_text)?;
        let worker = response
            .get()
            .map_err(rpc_text)?
            .get_worker()
            .map_err(rpc_text)?;
        let mut request = worker.execute_request();
        request.get().init_command().init_delete_vm();
        let response = request.send().promise.await.map_err(rpc_text)?;
        match response
            .get()
            .map_err(rpc_text)?
            .get_result()
            .map_err(rpc_text)?
            .which()
            .map_err(rpc_text)?
        {
            commands::common_capnp::command_result::Which::Applied(()) => Ok(()),
            _ => Err(String::from("not applied")),
        }
    }

    /// Waits until `id` has no session (its connection closed).
    async fn until_gone(client: &master::Client<capnp::any_pointer::Owned>, id: &str) {
        for _ in 0..100 {
            if execute_on(client, id).await.is_err() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{id} kept its session");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_registered_worker_is_called_back_over_its_own_connection() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let addr =
                    spawn_master_server::<capnp::any_pointer::Owned>(vec![declared("w1")]).await;
                let operator = connect_master::<capnp::any_pointer::Owned>(addr).await;
                let (first, first_connection) = connect_worker(addr).await;
                register(&first, "w1").await.expect("w1 registers");
                execute_on(&operator, "w1").await.expect("w1 is reachable");

                // Registering again from a new connection replaces the
                // session: closing the old one keeps the worker reachable.
                let (second, second_connection) = connect_worker(addr).await;
                register(&second, "w1").await.expect("w1 registers again");
                first_connection.abort();
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                execute_on(&operator, "w1")
                    .await
                    .expect("the new session stays");

                // Closing the live connection ends the session.
                second_connection.abort();
                until_gone(&operator, "w1").await;

                // Outside the inventory, or nameless: refused.
                let (other, _other_connection) = connect_worker(addr).await;
                let refused = register(&other, "ghost").await.expect_err("ghost");
                assert!(refused.contains("not in the inventory"), "{refused}");
                let refused = register(&other, " ").await.expect_err("blank");
                assert!(refused.contains("empty"), "{refused}");
            })
            .await;
    }

    /// Sends a heartbeat from `id` with one VM labelled with `project` only
    /// when `partial`.
    async fn heartbeat(
        client: &master::Client<capnp::any_pointer::Owned>,
        id: &str,
        partial: bool,
    ) -> Result<(), String> {
        let mut request = client.heartbeat_request();
        let mut beat = request.get().init_heartbeat();
        beat.set_worker_id(id);
        beat.set_inventory_version(1);
        let mut vm = beat.init_vms(1).get(0);
        vm.set_id("hello.dev.python-server");
        let mut labels = vm.reborrow().init_labels();
        labels.set_project("python-server");
        if !partial {
            labels.set_environment("dev");
            labels.set_vm("hello");
        }
        vm.set_state(commands::common_capnp::VmState::Running);
        let response = request.send().promise.await.map_err(rpc_text)?;
        decode_empty(
            response
                .get()
                .map_err(rpc_text)?
                .get_result()
                .map_err(rpc_text)?,
        )
    }

    #[tokio::test(flavor = "current_thread")]
    async fn heartbeats_are_kept_for_declared_workers() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let addr =
                    spawn_master_server::<capnp::any_pointer::Owned>(vec![declared("w1")]).await;
                let (client, _connection) = connect_worker(addr).await;
                heartbeat(&client, "w1", false).await.expect("w1 reports");
                let refused = heartbeat(&client, "ghost", false).await.expect_err("ghost");
                assert!(refused.contains("not in the inventory"), "{refused}");
                let refused = heartbeat(&client, "w1", true)
                    .await
                    .expect_err("partial labels");
                assert!(refused.contains("partial labels"), "{refused}");
            })
            .await;
    }

    #[test]
    fn vm_spec_missing_identity_fields_default_to_empty() {
        // Simulates pre-T09 bytes: a VmSpec written without ever touching
        // the additive fields must read them as "" (forward compatibility).
        let mut message = capnp::message::Builder::new_default();
        message.init_root::<commands::common_capnp::vm_spec::Builder<commands::ch_capnp::vm_config::Owned>>();
        let mut bytes = Vec::new();
        capnp::serialize::write_message(&mut bytes, &message).expect("serialize");
        let reader = capnp::serialize::read_message(
            &mut &bytes[..],
            capnp::message::ReaderOptions::default(),
        )
        .expect("deserialize");
        let root = reader
            .get_root::<commands::common_capnp::vm_spec::Reader<commands::ch_capnp::vm_config::Owned>>(
            )
            .expect("root");
        assert_eq!(root.get_id().expect("id").to_str().expect("text"), "");
        assert_eq!(
            root.get_target_worker()
                .expect("target")
                .to_str()
                .expect("text"),
            ""
        );
    }
}
