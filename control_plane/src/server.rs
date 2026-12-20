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

use std::{net::SocketAddr, rc::Rc, sync::Arc};

use capnp::message::ReaderOptions;
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use futures::AsyncReadExt;
use tokio::sync::mpsc::UnboundedReceiver;
use tracing::{debug, info, instrument, warn};

use crate::metrics::{EndpointSample, HostSample, Store, VmSample};
use crate::{
    deployments::{DeployError, Deployments, Published},
    directory::{Connection, Inventory, Sessions},
    dto::{
        ClusterSnapshot, NodeEvent, NodeMessenger, NodeReply, ObservedReport, RequestError,
        WorkerStatusView,
    },
    msglog::{Endpoint, Msg},
    people::{Directory, write_directory},
    reconcile::{Dispatch, Outcome, call, run_executor},
    registry::WorkerId,
    store::{StoreError, VmKey},
};

pub struct Server<T> {
    messenger: NodeMessenger,
    /// The workers' registered capabilities, shared by every connection.
    directory: Rc<Sessions>,
    /// The metrics module's history; none when the config keeps none.
    history: Option<Store>,
    /// Every scope's generations; none when the config has no
    /// `[deployments]`. Why a mutex: publishes and rollbacks change
    /// profiles one at a time, and the monolith's publisher shares it.
    deployments: Option<Arc<tokio::sync::Mutex<Deployments>>>,
    /// Remote address of the connection this bootstrap capability serves,
    /// used as `client:<addr>` in message lines.
    peer: Option<SocketAddr>,
    /// The connection this bootstrap capability serves.
    connection: Option<Connection>,
    /// The reconciler's dispatched commands, taken by `serve_on` to run
    /// the executor; none on per-connection copies.
    dispatched: Option<UnboundedReceiver<Dispatch>>,
    /// How often each session's samples are pulled; none on per-connection
    /// copies and when nothing pulls.
    pull_every: Option<std::time::Duration>,
    /// The history's finest tier, in seconds, checked against each
    /// worker's collect interval.
    finest_tier: Option<u64>,
    /// Users, groups and on-call from platform config; read only.
    people: Rc<Directory>,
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
            deployments: self.deployments.clone(),
            peer: self.peer,
            connection: self.connection,
            dispatched: None,
            pull_every: None,
            finest_tier: self.finest_tier,
            people: Rc::clone(&self.people),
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
            deployments: None,
            peer: None,
            connection: None,
            dispatched: None,
            pull_every: None,
            finest_tier: None,
            people: Rc::new(Directory::default()),
            _phantom: std::marker::PhantomData,
        }
    }

    /// Pulls each registered worker's samples `every`; `finest_tier` is the
    /// history's finest resolution, if it keeps one.
    #[must_use]
    pub fn with_pull(mut self, every: std::time::Duration, finest_tier: Option<u64>) -> Self {
        self.pull_every = Some(every);
        self.finest_tier = finest_tier;
        self
    }

    /// Answers the history calls from `store`.
    #[must_use]
    pub fn with_history(mut self, store: Option<Store>) -> Self {
        self.history = store;
        self
    }

    /// Calls the reconciler's `dispatched` commands on the workers' sessions.
    #[must_use]
    pub fn with_executor(mut self, dispatched: Option<UnboundedReceiver<Dispatch>>) -> Self {
        self.dispatched = dispatched;
        self
    }

    /// Publishes and reads generations through `deployments`.
    #[must_use]
    pub fn with_deployments(
        mut self,
        deployments: Option<Arc<tokio::sync::Mutex<Deployments>>>,
    ) -> Self {
        self.deployments = deployments;
        self
    }

    /// Answers `getDirectory` from `directory`.
    #[must_use]
    pub fn with_directory(mut self, directory: Directory) -> Self {
        self.people = Rc::new(directory);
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
        mut self,
        listener: tokio::net::TcpListener,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(dispatched) = self.dispatched.take() {
            tokio::task::spawn_local(run_executor(
                dispatched,
                Rc::clone(&self.directory),
                self.messenger.clone(),
            ));
        }
        if let Some(every) = self.pull_every.take() {
            tokio::task::spawn_local(crate::pull::run(
                Rc::clone(&self.directory),
                self.messenger.clone(),
                self.deployments.clone(),
                every,
            ));
        }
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
            let messenger = self.messenger.clone();
            tokio::task::spawn_local(async move {
                if let Err(error) = rpc_system.await {
                    debug!(peer_addr = %peer_addr, %error, "Connection closed");
                }
                // Why: a worker's session lives as long as its connection.
                for worker_id in sessions.disconnect(id) {
                    if let Err(error) = messenger
                        .request(NodeEvent::Disconnected { worker_id })
                        .await
                    {
                        warn!(%error, "node gone; disconnect not recorded");
                    }
                }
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
    out.set_convergence_percent(snapshot.convergence_percent());
    let deployments = snapshot.deployments();
    let mut list = out.reborrow().init_deployments(count(deployments.len()));
    for (index, view) in (0..).zip(deployments) {
        let mut row = list.reborrow().get(index);
        row.set_project(view.project());
        row.set_environment(view.environment());
        row.set_generation(view.generation());
        row.set_revision(view.revision());
        row.set_store_path(view.path());
        row.set_vms(view.vms());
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
    out.set_running_vms(reported.map_or(0, |report| count(report.running().len())));
    if let Some(report) = reported {
        let host = report.host();
        let mut metrics = out.init_metrics();
        metrics.set_available_memory(host.mem_available());
        metrics.set_mem_total(host.mem_total());
        metrics.set_mem_available(host.mem_available());
        metrics.set_load1(host.load1());
        metrics.set_cpus(host.cpus());
        metrics.set_cpu_busy(host.cpu_busy());
        metrics.set_disk_usage(host.disk_used());
        metrics.set_disk_total(host.disk_total());
        metrics.set_uptime(host.uptime_s());
        metrics.set_power_watts(host.power_watts().unwrap_or(-1.0));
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
    let latest = reported
        .and_then(ObservedReport::latest)
        .and_then(|mut bytes| {
            capnp::serialize::read_message_from_flat_slice(&mut bytes, ReaderOptions::new()).ok()
        });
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
                if let Err(error) = write_measured(latest.as_ref(), key.as_str(), &mut vm) {
                    warn!(vm = key.as_str(), %error, "sample unreadable; status without services");
                }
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

/// What `heartbeat` says runs on `worker`, with the IPs of its inventory,
/// pulled again over its session when its version changed. What the VMs
/// use comes from the metrics pulls (`pull`). The inner error is a blank
/// VM id.
async fn observe(
    worker: WorkerId,
    heartbeat: commands::common_capnp::heartbeat::Reader<'_>,
    sessions: &Sessions,
) -> Result<Result<(ObservedReport, Option<Vec<u8>>), StoreError>, capnp::Error> {
    let client = sessions.lookup(&worker).ok();
    let mut pulled = None;
    if let Some(client) = &client
        && sessions.inventory_version(&worker) != Some(heartbeat.get_inventory_version())
    {
        match pull_inventory(client).await {
            Ok((inventory, bytes)) => {
                sessions.remember(&worker, inventory);
                pulled = Some(bytes);
            }
            Err(error) => warn!(%worker, %error, "inventory pull failed"),
        }
    }

    let vms = heartbeat.get_vms()?;
    let mut running = Vec::with_capacity(vms.len() as usize);
    let mut samples = Vec::with_capacity(vms.len() as usize);
    for vm in vms {
        let id = read_text(vm.get_id()?)?;
        let status = match vm.get_state() {
            Ok(commands::common_capnp::VmState::Running) => "running",
            Ok(commands::common_capnp::VmState::Paused) => "paused",
            Ok(commands::common_capnp::VmState::Failed) | Err(_) => "failed",
        };
        let ip = sessions.ip(&worker, &id).unwrap_or_default();
        samples.push(VmSample::new(id.clone(), String::from(status), ip));
        match VmKey::new(id) {
            Ok(key) => running.push(key),
            Err(error) => return Ok(Err(error)),
        }
    }
    let host = HostSample::default();
    // `healthy` means "sent a heartbeat": liveness only.
    Ok(Ok((
        ObservedReport::new(worker, running, true).with_samples(samples, host),
        pulled,
    )))
}

/// The worker's inventory: each VM's IP, at its version, and the whole
/// inventory as one message for the node's topology.
async fn pull_inventory(
    client: &commands::worker_capnp::worker::Client<capnp::any_pointer::Owned>,
) -> Result<(Inventory, Vec<u8>), capnp::Error> {
    let response = client.inventory_request().send().promise.await?;
    let inventory = response.get()?.get_inventory()?;
    let vms = inventory.get_vms()?;
    let mut ips = Vec::with_capacity(vms.len() as usize);
    for vm in vms {
        ips.push((read_text(vm.get_id()?)?, read_text(vm.get_ip()?)?));
    }
    let bytes = serialize::<commands::common_capnp::inventory::Owned>(inventory)?;
    Ok((Inventory::new(inventory.get_version(), ips), bytes))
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
        out.set_first_pass_ms(service.first_pass_ms());
    }
    write_endpoints(
        sample.requests(),
        vm.reborrow().init_requests(count(sample.requests().len())),
    );
    write_endpoints(
        sample.spans(),
        vm.reborrow().init_spans(count(sample.spans().len())),
    );
    let mut flows = vm.reborrow().init_flows(count(sample.flows().len()));
    for (index, flow) in (0..).zip(sample.flows()) {
        flow.write(flows.reborrow().get(index));
    }
}

/// Counters per key, with their latency histograms.
fn write_endpoints(
    samples: &[EndpointSample],
    mut list: capnp::struct_list::Builder<'_, commands::common_capnp::endpoint_stats::Owned>,
) {
    for (index, path) in (0..).zip(samples) {
        let mut out = list.reborrow().get(index);
        out.set_path(path.path());
        out.set_requests(path.requests());
        out.set_client_errors(path.client_errors());
        out.set_server_errors(path.server_errors());
        out.set_latency_ms_sum(path.latency_ms_sum());
        out.set_latency_ms_max(path.latency_ms_max());
        let mut buckets = out.init_latency_buckets(count(path.buckets().len()));
        for (at, value) in (0..).zip(path.buckets()) {
            buckets.set(at, *value);
        }
    }
}

/// Copies the services, TAP and startup of VM `id` from the worker's
/// latest pulled sample.
fn write_measured(
    latest: Option<&capnp::message::Reader<capnp::serialize::BufferSegments<&[u8]>>>,
    id: &str,
    vm: &mut commands::common_capnp::vm_status::Builder<'_>,
) -> Result<(), capnp::Error> {
    let Some(latest) = latest else {
        return Ok(());
    };
    let sample: commands::common_capnp::metrics_sample::Reader<'_> = latest.get_root()?;
    for measured in sample.get_vms()? {
        if measured.get_id()? == id {
            vm.set_services(measured.get_services()?)?;
            vm.set_tap(measured.get_tap()?)?;
            vm.set_startup(measured.get_startup()?)?;
            break;
        }
    }
    Ok(())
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

/// The answer when the config has no `[deployments]`.
const NO_DEPLOYMENTS: &str =
    "no [deployments] in the control plane config: publishing and generations are off";

/// Writes what a publish or rollback made current into `result`.
fn write_published(
    published: Result<Published, DeployError>,
    mut result: commands::common_capnp::result::Builder<
        '_,
        commands::master_capnp::published::Owned,
        capnp::text::Owned,
    >,
    msg: &mut Msg,
) -> Result<(), capnp::Error> {
    match published {
        Ok(published) => {
            msg.set_generation(published.generation());
            msg.ok();
            let mut out = result.init_ok();
            out.set_project(published.project());
            out.set_environment(published.environment());
            out.set_generation(published.generation());
            out.set_changed(published.changed());
        }
        Err(error) => {
            warn!(%error, "publish refused");
            msg.rejected(&error);
            result.set_err(error.to_string().as_str())?;
        }
    }
    Ok(())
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
    fn publish(
        &mut self,
        params: commands::master_capnp::master::PublishParams<T>,
        mut results: commands::master_capnp::master::PublishResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let deployments = self.deployments.clone();
        let mut msg = Msg::start("publish", "publish", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let path = params.get()?.get_store_path()?.to_str()?;
            info!(path, "Publish request");
            let mut result = results.get().init_result();
            let Some(deployments) = deployments else {
                result.set_err(NO_DEPLOYMENTS)?;
                msg.rejected(NO_DEPLOYMENTS);
                return Ok(());
            };
            let published = deployments.lock().await.publish(path).await;
            write_published(published, result, &mut msg)
        })
    }

    fn rollback(
        &mut self,
        params: commands::master_capnp::master::RollbackParams<T>,
        mut results: commands::master_capnp::master::RollbackResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let deployments = self.deployments.clone();
        let mut msg = Msg::start("publish", "rollback", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let project = params.get_project()?.to_str()?;
            let environment = params.get_environment()?.to_str()?;
            let generation = params.get_generation();
            info!(project, environment, generation, "Rollback request");
            let mut result = results.get().init_result();
            let Some(deployments) = deployments else {
                result.set_err(NO_DEPLOYMENTS)?;
                msg.rejected(NO_DEPLOYMENTS);
                return Ok(());
            };
            let published = deployments
                .lock()
                .await
                .rollback(project, environment, generation)
                .await;
            write_published(published, result, &mut msg)
        })
    }

    fn list_generations(
        &mut self,
        params: commands::master_capnp::master::ListGenerationsParams<T>,
        mut results: commands::master_capnp::master::ListGenerationsResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let deployments = self.deployments.clone();
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let project = params.get_project()?.to_str()?;
            let environment = params.get_environment()?.to_str()?;
            let mut result = results.get().init_result();
            let Some(deployments) = deployments else {
                result.set_err(NO_DEPLOYMENTS)?;
                return Ok(());
            };
            let generations = deployments
                .lock()
                .await
                .generations(project, environment)
                .await;
            match generations {
                Ok(generations) => {
                    let mut list = result.initn_ok(count(generations.len()));
                    for (index, info) in (0..).zip(&generations) {
                        let mut out = list.reborrow().get(index);
                        out.set_number(info.link().number());
                        out.set_store_path(info.link().path());
                        out.set_revision(info.revision());
                        out.set_current(info.current());
                        out.set_created_at(info.link().created_at());
                    }
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_deployment(
        &mut self,
        params: commands::master_capnp::master::GetDeploymentParams<T>,
        mut results: commands::master_capnp::master::GetDeploymentResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let deployments = self.deployments.clone();
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let project = params.get_project()?.to_str()?;
            let environment = params.get_environment()?.to_str()?;
            let generation = params.get_generation();
            let mut result = results.get().init_result();
            let Some(deployments) = deployments else {
                result.set_err(NO_DEPLOYMENTS)?;
                return Ok(());
            };
            let file = deployments
                .lock()
                .await
                .file(project, environment, generation)
                .await;
            match file {
                Ok(file) => {
                    let mut out = result.init_ok();
                    out.set_generation(file.link().number());
                    out.set_store_path(file.link().path());
                    out.set_revision(file.revision());
                    out.set_file(file.file());
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_diff(
        &mut self,
        params: commands::master_capnp::master::GetDiffParams<T>,
        mut results: commands::master_capnp::master::GetDiffResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let deployments = self.deployments.clone();
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let project = params.get_project()?.to_str()?;
            let environment = params.get_environment()?.to_str()?;
            let (from, to) = (params.get_from(), params.get_to());
            let mut result = results.get().init_result();
            let Some(deployments) = deployments else {
                result.set_err(NO_DEPLOYMENTS)?;
                return Ok(());
            };
            let diff = deployments
                .lock()
                .await
                .diff(project, environment, from, to)
                .await;
            match diff {
                Ok(text) => result.set_ok(text.as_str())?,
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_plan(
        &mut self,
        params: commands::master_capnp::master::GetPlanParams<T>,
        mut results: commands::master_capnp::master::GetPlanResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let deployments = self.deployments.clone();
        ::capnp::capability::Promise::from_future(async move {
            let path = params.get()?.get_store_path()?.to_str()?;
            let mut result = results.get().init_result();
            let Some(deployments) = deployments else {
                result.set_err(NO_DEPLOYMENTS)?;
                return Ok(());
            };
            let plan = deployments.lock().await.plan(path).await;
            match plan {
                Ok(text) => result.set_ok(text.as_str())?,
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn get_directory(
        &mut self,
        _: commands::master_capnp::master::GetDirectoryParams<T>,
        mut results: commands::master_capnp::master::GetDirectoryResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        match write_directory(
            &self.people,
            u64::try_from(now()).unwrap_or(0),
            results.get().init_directory(),
        ) {
            Ok(()) => ::capnp::capability::Promise::ok(()),
            Err(error) => ::capnp::capability::Promise::err(error),
        }
    }

    fn get_label(
        &mut self,
        params: commands::master_capnp::master::GetLabelParams<T>,
        mut results: commands::master_capnp::master::GetLabelResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let deployments = self.deployments.clone();
        ::capnp::capability::Promise::from_future(async move {
            let path = params.get()?.get_store_path()?.to_str()?;
            let mut result = results.get().init_result();
            let Some(deployments) = deployments else {
                result.set_err(NO_DEPLOYMENTS)?;
                return Ok(());
            };
            let deployments = deployments.lock().await;
            match deployments.label(path) {
                Some(label) => {
                    let mut out = result.init_ok();
                    out.set_project(label.project());
                    out.set_environment(label.environment());
                    out.set_generation(label.generation());
                    out.set_revision(label.revision());
                }
                None => result.set_err(format!("no kept generation names {path}").as_str())?,
            }
            Ok(())
        })
    }

    /// One trace's spans from every connected worker, oldest first. A worker
    /// that fails to answer adds none.
    fn get_trace(
        &mut self,
        params: commands::master_capnp::master::GetTraceParams<T>,
        mut results: commands::master_capnp::master::GetTraceResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let pulls = self.directory.pulls();
        let mut msg = Msg::start("status", "getTrace", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let trace_id = text(params.get_trace_id()?)?;
            let asked = pulls.iter().map(|pull| {
                let mut request = pull.client().trace_request();
                request.get().set_trace_id(trace_id);
                request.send().promise
            });
            let replies = futures::future::join_all(asked).await;
            let mut spans = Vec::new();
            for reply in replies.iter().flatten() {
                if let Ok(list) = reply
                    .get()
                    .and_then(commands::worker_capnp::worker::trace_results::Reader::get_spans)
                {
                    spans.extend(list.iter());
                }
            }
            spans.sort_by_key(|span| span.get_start_unix_ms());
            let mut list = results.get().init_result().initn_ok(count(spans.len()));
            for (index, span) in (0..).zip(&spans) {
                list.set_with_caveats(index, *span)?;
            }
            msg.set_count(spans.len());
            msg.ok();
            Ok(())
        })
    }

    fn get_topology(
        &mut self,
        _: commands::master_capnp::master::GetTopologyParams<T>,
        mut results: commands::master_capnp::master::GetTopologyResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("status", "getTopology", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let reply = messenger
                .request(NodeEvent::GetTopology)
                .await
                .map_err(transport_error)?;
            let bytes = match reply {
                Ok(NodeReply::Topology(bytes)) => bytes,
                Err(node_err) => return Err(capnp::Error::failed(node_err.to_string())),
                Ok(unexpected) => {
                    return Err(capnp::Error::failed(format!(
                        "unexpected node reply: {unexpected:?}"
                    )));
                }
            };
            let message = capnp::serialize::read_message_from_flat_slice(
                &mut &bytes[..],
                capnp::message::ReaderOptions::new(),
            )?;
            results.get().set_topology(
                message.get_root::<commands::master_capnp::topology::Reader<'_>>()?,
            )?;
            msg.ok();
            Ok(())
        })
    }

    /// Where a called service runs, for a worker forwarding a call to it.
    fn locate(
        &mut self,
        params: commands::master_capnp::master::LocateParams<T>,
        mut results: commands::master_capnp::master::LocateResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("rpc", "locate", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let host = text(params.get()?.get_host()?)?.to_owned();
            let reply = messenger
                .request(NodeEvent::Locate { host })
                .await
                .map_err(transport_error)?;
            let mut result = results.get().init_result();
            match reply {
                Ok(NodeReply::Location { worker, ingress }) => {
                    let mut out = result.init_ok();
                    out.set_worker(worker.as_str());
                    out.set_ingress(ingress.as_str());
                    msg.set_worker(&worker);
                    msg.ok();
                }
                Err(node_err) => {
                    let reason = node_err.to_string();
                    result.set_err(reason.as_str())?;
                    msg.rejected(reason);
                }
                Ok(unexpected) => {
                    return Err(capnp::Error::failed(format!(
                        "unexpected node reply: {unexpected:?}"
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
        let finest_tier = self.finest_tier;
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
            crate::pull::check_tiers(
                worker_id.as_str(),
                registration.get_collect_interval_ms(),
                finest_tier,
            );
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
        let sessions = Rc::clone(&self.directory);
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
            let (report, inventory) = match observe(worker_id.clone(), heartbeat, &sessions).await?
            {
                Ok(observed) => observed,
                Err(error) => {
                    results
                        .get()
                        .get_result()?
                        .set_err(error.to_string().as_str())?;
                    msg.rejected(&error);
                    return Ok(());
                }
            };
            let event = NodeEvent::Heartbeat {
                worker_id,
                heartbeat: serialize::<commands::common_capnp::heartbeat::Owned>(heartbeat)?,
                report,
                inventory,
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

    fn get_incidents(
        &mut self,
        params: commands::master_capnp::master::GetIncidentsParams<T>,
        mut results: commands::master_capnp::master::GetIncidentsResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let (history, people) = (self.history.clone(), Rc::clone(&self.people));
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let (open_only, since) = (params.get_open_only(), params.get_since());
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.incidents(open_only, since).await {
                Ok(rows) => {
                    let mut items = result.init_ok().init_items(count(rows.len()));
                    for (index, row) in (0..).zip(&rows) {
                        let mut item = items.reborrow().get(index);
                        row.write(item.reborrow());
                        let owner = row.incident().owner();
                        let Some(group) = people.groups().iter().find(|g| g.id() == owner) else {
                            continue;
                        };
                        let at = u64::try_from(row.opened_at()).unwrap_or(0);
                        let on_call = group.on_call_at(at);
                        let mut list = item.reborrow().init_on_call(count(on_call.len()));
                        for (at, user) in (0..).zip(on_call) {
                            list.set(at, user);
                        }
                        let runbooks = group.runbooks();
                        let mut list = item.init_runbooks(count(runbooks.len()));
                        for (at, runbook) in (0..).zip(runbooks) {
                            list.set(at, runbook.url());
                        }
                    }
                }
                Err(error) => result.set_err(error.to_string().as_str())?,
            }
            Ok(())
        })
    }

    fn cordon(
        &mut self,
        params: commands::master_capnp::master::CordonParams<T>,
        mut results: commands::master_capnp::master::CordonResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("rpc", "cordon", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let cordoned = params.get_cordoned();
            let done = match WorkerId::new(read_text(params.get_worker_id()?)?) {
                Ok(worker_id) => {
                    operated(
                        &messenger,
                        NodeEvent::Cordon {
                            worker_id,
                            cordoned,
                        },
                    )
                    .await
                }
                Err(error) => Err(error.to_string()),
            };
            write_outcome(results.get().init_result(), done, &mut msg)
        })
    }

    fn drain(
        &mut self,
        params: commands::master_capnp::master::DrainParams<T>,
        mut results: commands::master_capnp::master::DrainResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let mut msg = Msg::start("rpc", "drain", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let done = match WorkerId::new(read_text(params.get()?.get_worker_id()?)?) {
                Ok(worker_id) => operated(&messenger, NodeEvent::Drain { worker_id }).await,
                Err(error) => Err(error.to_string()),
            };
            write_outcome(results.get().init_result(), done, &mut msg)
        })
    }

    fn pause_scope(
        &mut self,
        params: commands::master_capnp::master::PauseScopeParams<T>,
        mut results: commands::master_capnp::master::PauseScopeResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let directory = self.directory.clone();
        let mut msg = Msg::start("rpc", "pauseScope", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let paused = params.get_paused();
            let event = NodeEvent::ScopeVms {
                project: read_text(params.get_project()?)?,
                environment: read_text(params.get_environment()?)?,
            };
            let done = match messenger.request(event).await {
                Ok(Ok(NodeReply::Vms(vms))) => Ok(pause_all(&directory, &vms, paused).await),
                Ok(Ok(other)) => Err(format!("unexpected reply {other:?}")),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            write_outcome(results.get().init_result(), done, &mut msg)
        })
    }

    fn restart_service(
        &mut self,
        params: commands::master_capnp::master::RestartServiceParams<T>,
        mut results: commands::master_capnp::master::RestartServiceResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let directory = self.directory.clone();
        let mut msg = Msg::start("rpc", "restartService", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let service = read_text(params.get_service()?)?;
            let vm = read_text(params.get_vm()?)?;
            let project = read_text(params.get_project()?)?;
            let environment = read_text(params.get_environment()?)?;
            let named = format!("{service} on {vm}.{environment}.{project}");
            let event = NodeEvent::Operate {
                project,
                environment,
                vm,
                service: Some(service),
            };
            let done = run_operation(&messenger, &directory, event)
                .await
                .map(|worker| format!("{named} restarted ({worker})"));
            write_outcome(results.get().init_result(), done, &mut msg)
        })
    }

    fn recreate_vm(
        &mut self,
        params: commands::master_capnp::master::RecreateVmParams<T>,
        mut results: commands::master_capnp::master::RecreateVmResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let messenger = self.messenger.clone();
        let directory = self.directory.clone();
        let mut msg = Msg::start("rpc", "recreateVm", self.caller(), Endpoint::Myself);
        ::capnp::capability::Promise::from_future(async move {
            let params = params.get()?;
            let vm = read_text(params.get_vm()?)?;
            let project = read_text(params.get_project()?)?;
            let environment = read_text(params.get_environment()?)?;
            let named = format!("{vm}.{environment}.{project}");
            let event = NodeEvent::Operate {
                project,
                environment,
                vm,
                service: None,
            };
            let done = run_operation(&messenger, &directory, event)
                .await
                .map(|worker| {
                    format!("{named} deleted on {worker}; the reconciler creates it again")
                });
            write_outcome(results.get().init_result(), done, &mut msg)
        })
    }

    fn get_device_series(
        &mut self,
        params: commands::master_capnp::master::GetDeviceSeriesParams<T>,
        mut results: commands::master_capnp::master::GetDeviceSeriesResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let history = self.history.clone();
        ::capnp::capability::Promise::from_future(async move {
            let since = params.get()?.get_since();
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.device_series(since, now()).await {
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

    fn get_flow_series(
        &mut self,
        params: commands::master_capnp::master::GetFlowSeriesParams<T>,
        mut results: commands::master_capnp::master::GetFlowSeriesResults<T>,
    ) -> ::capnp::capability::Promise<(), ::capnp::Error> {
        let history = self.history.clone();
        ::capnp::capability::Promise::from_future(async move {
            let since = params.get()?.get_since();
            let mut result = results.get().init_result();
            let Some(store) = history else {
                result.set_err(NO_HISTORY)?;
                return Ok(());
            };
            match store.flow_series(since, now()).await {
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
            match store
                .request_series((worker, vm, text(params.get_key()?)?), since, now())
                .await
            {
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

/// Asks the node for an operator command's text.
async fn operated(messenger: &NodeMessenger, event: NodeEvent) -> Result<String, String> {
    match messenger.request(event).await {
        Ok(Ok(NodeReply::Operated(text))) => Ok(text),
        Ok(Ok(other)) => Err(format!("unexpected reply {other:?}")),
        Ok(Err(error)) => Err(error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// Has the node encode an operator command, then calls it on the session
/// of the worker it names; returns that worker.
async fn run_operation(
    messenger: &NodeMessenger,
    directory: &Sessions,
    event: NodeEvent,
) -> Result<String, String> {
    let (worker, command) = match messenger.request(event).await {
        Ok(Ok(NodeReply::Command { worker, command })) => (worker, command),
        Ok(Ok(other)) => return Err(format!("unexpected reply {other:?}")),
        Ok(Err(error)) => return Err(error.to_string()),
        Err(error) => return Err(error.to_string()),
    };
    let client = WorkerId::new(worker.clone())
        .map_err(|error| error.to_string())
        .and_then(|id| directory.lookup(&id).map_err(|error| error.to_string()))?;
    match call(&client, &command).await {
        Outcome::Applied => Ok(worker),
        Outcome::Failed(why) => Err(format!("{worker}: {why}")),
        Outcome::Busy => Err(format!("{worker} is busy with that VM; try again")),
        Outcome::Lost(why) => Err(format!("{worker} did not answer: {why}")),
    }
}

/// Pauses (or resumes) each `(worker, VM key)`; says how many and which
/// failed.
async fn pause_all(directory: &Sessions, vms: &[(String, String)], paused: bool) -> String {
    let mut failed = Vec::new();
    for (worker, key) in vms {
        let client = match WorkerId::new(worker.clone())
            .map_err(|error| error.to_string())
            .and_then(|id| directory.lookup(&id).map_err(|error| error.to_string()))
        {
            Ok(client) => client,
            Err(error) => {
                failed.push(format!("{key}: {error}"));
                continue;
            }
        };
        let sent = if paused {
            let mut request = client.pause_vm_request();
            request.get().set_id(key.as_str());
            request.send().promise.await.map(drop)
        } else {
            let mut request = client.resume_vm_request();
            request.get().set_id(key.as_str());
            request.send().promise.await.map(drop)
        };
        if let Err(error) = sent {
            failed.push(format!("{key}: {error}"));
        }
    }
    let verb = if paused { "paused" } else { "resumed" };
    let done = vms.len() - failed.len();
    if failed.is_empty() {
        format!("{verb} {done} of {} VMs", vms.len())
    } else {
        format!(
            "{verb} {done} of {} VMs; not: {}",
            vms.len(),
            failed.join("; ")
        )
    }
}

/// Writes an operator command's outcome into its `Result(Text, Text)`.
fn write_outcome(
    mut result: commands::common_capnp::result::Builder<'_, capnp::text::Owned, capnp::text::Owned>,
    done: Result<String, String>,
    msg: &mut Msg,
) -> Result<(), capnp::Error> {
    match done {
        Ok(text) => {
            info!(outcome = %text, "operator command");
            msg.ok();
            result.set_ok(text.as_str())
        }
        Err(text) => {
            msg.rejected(&text);
            result.set_err(text.as_str())
        }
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

    /// A heartbeat from `worker` running `ids`, unlabelled.
    async fn beat<T>(client: &master::Client<T>, worker: &str, ids: &[&str]) -> Result<(), String>
    where
        T: capnp::traits::Owned + Unpin + 'static,
    {
        let mut request = client.heartbeat_request();
        let mut heartbeat = request.get().init_heartbeat();
        heartbeat.set_worker_id(worker);
        let mut vms = heartbeat.init_vms(u32::try_from(ids.len()).unwrap());
        for (index, id) in (0..).zip(ids) {
            let mut vm = vms.reborrow().get(index);
            vm.set_id(id);
            vm.set_state(commands::common_capnp::VmState::Running);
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

                // No [deployments]: publishing answers err, not a failure.
                let mut request = client.publish_request();
                request
                    .get()
                    .set_store_path("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-d.json");
                let response = request.send().promise.await.expect("publish rpc");
                match response
                    .get()
                    .unwrap()
                    .get_result()
                    .unwrap()
                    .which()
                    .unwrap()
                {
                    commands::common_capnp::result::Which::Err(message) => assert!(
                        message
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .contains("no [deployments]"),
                        "unexpected message"
                    ),
                    commands::common_capnp::result::Which::Ok(_) => {
                        panic!("publish without deployments must answer err")
                    }
                }

                beat(&client, "w2", &["vm-a"]).await.expect("heartbeat");

                // Blank running-vm ids fail loudly instead of poisoning keys.
                let err = beat(&client, "w2", &[""])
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
                assert_eq!(status.get_deployments().expect("deployments").len(), 0);
                assert_eq!(
                    status
                        .get_workers()
                        .map_err(rpc_text)
                        .expect("workers")
                        .len(),
                    2
                );
                // vm-a is reported on w2 without being desired anywhere.
                let vms = status.get_vms().map_err(rpc_text).expect("vms");
                assert_eq!(vms.len(), 1);
                let vm = vms.get(0);
                assert_eq!(vm.get_id().unwrap().to_str().unwrap(), "vm-a");
                assert_eq!(vm.get_worker_id().unwrap().to_str().unwrap(), "w2");
                assert_eq!(vm.get_status().unwrap().to_str().unwrap(), "running");
                assert!(!vm.get_desired());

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
        // Simulates bytes from before the reconciler: a VmSpec written without ever touching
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
    }
}
