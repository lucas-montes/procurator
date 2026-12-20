//! Worker heartbeat: every interval, the runtime status (`heartbeat`) on the
//! connection the worker opens, after `register` handed over its capability.
//! Each VM is `running` or `failed` from `health()`, with its labels and the
//! state of each service unit its guest's systemd has loaded. Samples (host, VM
//! counters, health results, proxy counters) are not sent here: the control
//! plane pulls them with `metrics` (deployment pipeline P8).
//!
//! Thread-local like the RPC server (capability clients are not `Send`), so
//! [`PushClient`] carries no `Send`/`Sync` bounds.

use std::{net::SocketAddr, time::Duration};

use commands::common_capnp::UnitState;
use service_runtime::ServiceRuntime as _;
use tokio::time::sleep;

use super::{
    hardware::Hardware,
    metrics,
    msglog::{Endpoint, Msg},
    observe::Observer,
    server::Server,
    session,
    vmm::{Factory, Handle, Labels, Reader, Registry},
};

/// Upper bound for backoff between retries.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Who this worker is, where the control plane is, and how often to beat.
#[derive(Debug, Clone)]
pub struct HeartbeatConfig {
    /// This worker's id, as the control plane declares it.
    worker_id: String,
    /// Control-plane address the worker dials.
    master_addr: SocketAddr,
    /// Interval between heartbeats.
    interval: Duration,
    /// How often metrics are sampled, told to the control plane at `register`.
    collect_interval: Duration,
    /// Where other workers reach this worker's ingress, told at `register`.
    ingress: Option<String>,
}

impl HeartbeatConfig {
    #[must_use]
    pub fn new(
        worker_id: String,
        master_addr: SocketAddr,
        interval: Duration,
        collect_interval: Duration,
    ) -> Self {
        Self {
            worker_id,
            master_addr,
            interval,
            collect_interval,
            ingress: None,
        }
    }
    /// Registers `ingress` as where other workers reach this one's ingress.
    #[must_use]
    pub fn with_ingress(mut self, ingress: Option<String>) -> Self {
        self.ingress = ingress;
        self
    }
    #[must_use]
    pub fn master_addr(&self) -> SocketAddr {
        self.master_addr
    }
    #[must_use]
    pub fn worker_id(&self) -> &str {
        &self.worker_id
    }
    #[must_use]
    pub fn interval(&self) -> Duration {
        self.interval
    }
}

/// One VM as observed locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningVmView {
    /// Registry id.
    id: String,
    /// Whether its last health check passed.
    healthy: bool,
    /// Whether an operator paused it.
    paused: bool,
    /// Its identity; none for a backend without labels.
    labels: Option<Labels>,
    /// Each loaded service unit, by service name.
    units: Vec<(String, UnitState)>,
}

impl RunningVmView {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
    #[must_use]
    pub fn healthy(&self) -> bool {
        self.healthy
    }
    #[must_use]
    pub fn paused(&self) -> bool {
        self.paused
    }
    #[must_use]
    pub fn labels(&self) -> Option<&Labels> {
        self.labels.as_ref()
    }
    #[must_use]
    pub fn units(&self) -> &[(String, UnitState)] {
        &self.units
    }
}

/// One heartbeat: this worker and its VMs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatReport {
    /// This worker's id.
    worker_id: String,
    /// Currently registered VMs, sorted by id for stable payloads.
    running: Vec<RunningVmView>,
    /// Changes whenever `inventory()` would answer differently.
    inventory_version: u64,
}

impl HeartbeatReport {
    #[must_use]
    pub fn worker_id(&self) -> &str {
        &self.worker_id
    }
    #[must_use]
    pub fn running(&self) -> &[RunningVmView] {
        &self.running
    }
    #[must_use]
    pub fn inventory_version(&self) -> u64 {
        self.inventory_version
    }
}

/// Call failures: broken transport (redial) vs refusal (back off, keep the
/// connection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushError {
    /// Dial, framing, or connection loss.
    Transport(String),
    /// The control plane refused (mapped from the `Result` union).
    Rejected(String),
}

impl std::fmt::Display for PushError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(reason) => write!(f, "master transport failed: {reason}"),
            Self::Rejected(message) => write!(f, "master rejected heartbeat: {message}"),
        }
    }
}

impl std::error::Error for PushError {}

/// Heartbeat sink of [`heartbeat_loop`]. Mocked in tests; the production
/// impl is the `Master` client (`session.rs`).
pub trait PushClient {
    /// Sends one heartbeat.
    ///
    /// # Errors
    ///
    /// Returns [`PushError`] on transport loss or refusal.
    fn push(&self, report: &HeartbeatReport) -> impl Future<Output = Result<(), PushError>>;
}

/// Signal returned when the connection is lost (the caller redials).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportLost;

/// Exponential backoff from `base`, capped at [`MAX_BACKOFF`].
fn backoff_delay(failures: u32, base: Duration) -> Duration {
    base.saturating_mul(1_u32 << failures.min(5))
        .min(MAX_BACKOFF)
}

/// Builds a heartbeat from current registry contents.
/// `hardware_version` adds to the VMs' part of the inventory version.
async fn build_report<F: Factory>(
    worker_id: &str,
    registry: &Registry<F, Reader>,
    hardware_version: u64,
) -> HeartbeatReport {
    let guard = registry.get().await;
    let mut running = Vec::with_capacity(guard.len());
    for (id, handle) in guard.iter() {
        let healthy = handle.health().await.is_ok();
        let paused = handle.paused();
        running.push(RunningVmView {
            id: id.clone(),
            healthy,
            paused,
            labels: handle.labels().cloned(),
            // Why not while paused: its guest cannot answer.
            units: if healthy && !paused {
                units(handle).await
            } else {
                Vec::new()
            },
        });
    }
    running.sort_by(|left, right| left.id.cmp(&right.id));
    HeartbeatReport {
        worker_id: worker_id.to_owned(),
        running,
        inventory_version: session::inventory_version(guard.iter()).wrapping_add(hardware_version),
    }
}

/// The service units the VM's systemd has loaded; none while its guest is
/// unreachable (booting, or a backend without one).
async fn units<H: Handle>(handle: &H) -> Vec<(String, UnitState)> {
    let Ok(systemd) = handle.services().await else {
        return Vec::new();
    };
    let Ok(units) = systemd.units().await else {
        return Vec::new();
    };
    units
        .iter()
        .map(|unit| {
            let service = unit.name().strip_suffix(".service").unwrap_or(unit.name());
            let state = crate::observe::unit_state(unit.active());
            (service.to_owned(), state)
        })
        .collect()
}

/// Sends heartbeats until the connection breaks, backing off on refusals.
/// A missed control plane never crashes anything: errors stay in this loop.
async fn heartbeat_loop<S, F>(
    sink: &S,
    worker_id: &str,
    interval: Duration,
    (registry, observer): (&Registry<F, Reader>, &Observer),
) -> TransportLost
where
    S: PushClient,
    F: Factory,
{
    let mut failures: u32 = 0;
    loop {
        let report = build_report(
            worker_id,
            registry,
            observer.with_hardware(Hardware::version),
        )
        .await;
        // The control plane logs every heartbeat it receives; this side only
        // logs the ones lost in transport.
        let mut msg = Msg::start(
            "heartbeat",
            "heartbeat",
            Endpoint::Myself,
            Endpoint::ControlPlane,
        )
        .worker(worker_id);
        match sink.push(&report).await {
            Ok(()) => {
                msg.discard();
                failures = 0;
                tracing::debug!(
                    worker = worker_id,
                    vms = report.running.len(),
                    "Heartbeat sent"
                );
            }
            Err(PushError::Rejected(message)) => {
                msg.discard();
                failures += 1;
                tracing::warn!(worker = worker_id, %message, "Heartbeat rejected");
                sleep(backoff_delay(failures, interval)).await;
                continue;
            }
            Err(PushError::Transport(reason)) => {
                msg.error(&reason);
                drop(msg);
                tracing::warn!(worker = worker_id, %reason, "Master connection lost");
                return TransportLost;
            }
        }
        sleep(interval).await;
    }
}

/// Writes the worker state lines every `interval`, independently of the
/// control-plane connection, so the console sees this worker even when the
/// control plane is down (see `context/specs/log-events.md`).
pub async fn run_state_log_loop<F: Factory>(
    worker_id: String,
    interval: Duration,
    registry: Registry<F, Reader>,
) {
    loop {
        log_state(&worker_id, &registry).await;
        sleep(interval).await;
    }
}

async fn log_state<F: Factory>(worker_id: &str, registry: &Registry<F, Reader>) {
    let host = metrics::host().await;
    let guard = registry.get().await;
    tracing::info!(
        log.schema = 1_u64,
        log.event = "state",
        scope = "worker",
        worker = worker_id,
        count = u64::try_from(guard.len()).unwrap_or(u64::MAX),
        host.mem_total = host.mem_total(),
        host.mem_available = host.mem_available(),
        host.load1 = host.load1(),
        host.cpus = host.cpus(),
        "state"
    );
    let mut vms: Vec<(&String, &F::VmHandle)> = guard.iter().collect();
    vms.sort_by(|left, right| left.0.cmp(right.0));
    for (vm, handle) in vms {
        let status = if handle.health().await.is_ok() {
            "running"
        } else {
            "failed"
        };
        let sample = handle.stats().await;
        tracing::info!(
            log.schema = 1_u64,
            log.event = "state",
            scope = "vm",
            worker = worker_id,
            vm = vm.as_str(),
            status,
            ip = handle.ip(),
            uptime_s = sample.uptime_s(),
            cpu_ms = sample.cpu_ms(),
            rss_bytes = sample.rss_bytes(),
            net_rx = sample.net_rx(),
            net_tx = sample.net_tx(),
            disk_read = sample.disk_read(),
            disk_write = sample.disk_write(),
            "state"
        );
    }
}

/// Dials the control plane and heartbeats forever, redialing with backoff
/// after dial failures and pausing one interval after transport breaks.
///
/// Each connection starts with `register`, which hands over `server` as this
/// worker's capability; a refusal is logged and the heartbeats go on.
pub async fn run_heartbeat_loop<F>(
    config: HeartbeatConfig,
    registry: Registry<F, Reader>,
    server: Server<F>,
) where
    F: Factory,
    F::BackendConfig: Unpin,
{
    // Why first: the VMs this worker ran come back before the control plane
    // sees the worker, so its first plan finds them running.
    server.executor().restore().await;
    let mut failures: u32 = 0;
    loop {
        match session::connect::<F::BackendConfig>(config.master_addr).await {
            Ok(master) => {
                failures = 0;
                let capability = capnp_rpc::new_client(server.clone());
                let host = metrics::host().await;
                let factory = server.executor().factory();
                let (ceiling, subnet) = (factory.ceiling(), factory.subnet());
                let registered = session::register(
                    &master,
                    config.worker_id(),
                    capability,
                    &host,
                    ceiling,
                    config.collect_interval,
                    (subnet, config.ingress.as_deref()),
                )
                .await;
                if let Err(error) = registered {
                    tracing::warn!(worker = config.worker_id(), %error, "Registration failed");
                }
                heartbeat_loop(
                    &master,
                    config.worker_id(),
                    config.interval(),
                    (&registry, server.executor().observer()),
                )
                .await;
                sleep(config.interval()).await;
            }
            Err(err) => {
                Msg::start(
                    "heartbeat",
                    "connect",
                    Endpoint::Myself,
                    Endpoint::ControlPlane,
                )
                .worker(config.worker_id())
                .error(&err);
                failures += 1;
                tracing::warn!(
                    master = %config.master_addr,
                    %err,
                    failures,
                    "Master unreachable"
                );
                sleep(backoff_delay(failures, config.interval())).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use capnp::message::ReaderOptions;
    use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
    use futures::AsyncReadExt;
    use tokio_util::compat::TokioAsyncReadCompatExt;

    use super::{
        HeartbeatConfig, HeartbeatReport, PushClient, PushError, TransportLost, build_report,
        heartbeat_loop,
    };
    use crate::{
        test_support::{FakeFactory, FakeHandle, TempDb},
        vmm::{Reader, Registry, Writer},
    };

    async fn test_registry(names: &[(&str, bool)]) -> (Registry<FakeFactory, Reader>, TempDb) {
        let (db, guard) = TempDb::create("heartbeat").await;
        let registry = Registry::<FakeFactory, _>::new(db);
        let (reader, mut writer): (Registry<FakeFactory, Reader>, Registry<FakeFactory, Writer>) =
            registry.split();
        for (name, healthy) in names {
            let handle = if *healthy {
                FakeHandle::healthy()
            } else {
                FakeHandle::failing()
            };
            writer.insert((*name).to_string(), handle).await;
        }
        (reader, guard)
    }

    #[derive(Debug, Default)]
    struct MockSink {
        pushes: Mutex<Vec<HeartbeatReport>>,
        script: Mutex<VecDeque<Result<(), PushError>>>,
    }

    impl MockSink {
        fn scripted(script: Vec<Result<(), PushError>>) -> Self {
            Self {
                pushes: Mutex::new(Vec::new()),
                script: Mutex::new(script.into()),
            }
        }

        fn pushes(&self) -> Vec<HeartbeatReport> {
            self.pushes.lock().expect("pushes").clone()
        }
    }

    #[allow(
        unknown_lints,
        clippy::unused_async_trait_impl,
        reason = "fakes keep the trait's async shape"
    )]
    impl PushClient for MockSink {
        async fn push(&self, report: &HeartbeatReport) -> Result<(), PushError> {
            self.pushes.lock().expect("pushes").push(report.clone());
            let mut script = self.script.lock().expect("script");
            script.pop_front().unwrap_or(Ok(()))
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn build_report_shapes_registry_contents() {
        let (reader, _db) = test_registry(&[("ok-vm", true), ("bad-vm", false)]).await;

        let report = build_report::<FakeFactory>("w1", &reader, 0).await;
        assert_eq!(report.worker_id, "w1");
        assert_eq!(
            report
                .running
                .iter()
                .map(|vm| (vm.id.as_str(), vm.healthy))
                .collect::<Vec<_>>(),
            vec![("bad-vm", false), ("ok-vm", true)]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn heartbeat_loop_retries_then_succeeds() {
        let (reader, _db) = test_registry(&[("vm-a", true)]).await;
        let sink = MockSink::scripted(vec![
            Err(PushError::Rejected("busy-1".to_string())),
            Err(PushError::Rejected("busy-2".to_string())),
            Ok(()),
        ]);

        // Rejections back off and retry; the loop itself never returns.
        let outcome = tokio::time::timeout(
            Duration::from_millis(300),
            heartbeat_loop(
                &sink,
                "w1",
                Duration::from_millis(5),
                (&reader, &crate::observe::Observer::new(1024)),
            ),
        )
        .await;
        assert!(outcome.is_err(), "loop must not return on its own");

        let pushes = sink.pushes();
        assert!(pushes.len() >= 3, "unexpected pushes: {pushes:?}");
        assert!(
            pushes.iter().all(|push| push.running.len() == 1),
            "unexpected pushes: {pushes:?}"
        );
        assert_eq!(pushes.last().expect("a push").worker_id, "w1");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn heartbeat_loop_returns_on_transport_loss() {
        let (reader, _db) = test_registry(&[("vm-a", true)]).await;
        let sink = MockSink::scripted(vec![Err(PushError::Transport("down".to_string()))]);

        let result = heartbeat_loop(
            &sink,
            "w1",
            Duration::from_millis(5),
            (&reader, &crate::observe::Observer::new(1024)),
        )
        .await;
        assert_eq!(result, TransportLost);
        assert_eq!(sink.pushes().len(), 1);
    }

    /// One heartbeat as the control plane received it: each VM by id, and
    /// whether it runs.
    #[derive(Debug, PartialEq, Eq)]
    struct CapturedBeat {
        worker_id: String,
        vms: Vec<(String, bool)>,
    }

    /// Answers `heartbeat` only; every other call is unimplemented.
    #[derive(Clone)]
    struct StubMaster {
        reject: Arc<Mutex<Option<String>>>,
        beats: Arc<Mutex<Vec<CapturedBeat>>>,
    }

    fn text(reader: capnp::Result<capnp::text::Reader<'_>>) -> capnp::Result<String> {
        reader?
            .to_string()
            .map_err(|err| capnp::Error::failed(format!("utf-8: {err}")))
    }

    impl commands::master_capnp::master::Server<capnp::any_pointer::Owned> for StubMaster {
        fn heartbeat(
            &mut self,
            params: commands::master_capnp::master::HeartbeatParams<capnp::any_pointer::Owned>,
            mut results: commands::master_capnp::master::HeartbeatResults<
                capnp::any_pointer::Owned,
            >,
        ) -> capnp::capability::Promise<(), capnp::Error> {
            let beats = self.beats.clone();
            let reject = self.reject.clone();
            capnp::capability::Promise::from_future(async move {
                let beat = params.get()?.get_heartbeat()?;
                let mut vms = Vec::new();
                for vm in beat.get_vms()? {
                    vms.push((
                        text(vm.get_id())?,
                        vm.get_state()? == commands::common_capnp::VmState::Running,
                    ));
                }
                beats.lock().expect("beats").push(CapturedBeat {
                    worker_id: text(beat.get_worker_id())?,
                    vms,
                });
                if let Some(message) = reject.lock().expect("reject").as_deref() {
                    results.get().get_result()?.set_err(message)?;
                } else {
                    let _ = results.get().get_result()?.init_ok();
                }
                Ok(())
            })
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_heartbeat_reaches_the_control_plane_by_id_and_state() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let reject = Arc::new(Mutex::new(None));
                let beats = Arc::new(Mutex::new(Vec::new()));
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind");
                let addr = listener.local_addr().expect("addr");
                let stub = StubMaster {
                    reject: reject.clone(),
                    beats: beats.clone(),
                };
                let _serve_task = tokio::task::spawn_local(async move {
                    let (stream, _) = listener.accept().await.expect("accept");
                    stream.set_nodelay(true).expect("nodelay");
                    let (reader, writer) = TokioAsyncReadCompatExt::compat(stream).split();
                    let network = twoparty::VatNetwork::new(
                        futures::io::BufReader::new(reader),
                        futures::io::BufWriter::new(writer),
                        rpc_twoparty_capnp::Side::Server,
                        ReaderOptions::default(),
                    );
                    let client: commands::master_capnp::master::Client<capnp::any_pointer::Owned> =
                        capnp_rpc::new_client(stub);
                    RpcSystem::new(Box::new(network), Some(client.client))
                        .await
                        .expect("rpc system runs");
                });

                let master = crate::session::connect::<capnp::any_pointer::Owned>(addr)
                    .await
                    .expect("connect");
                let (reader, _db) = test_registry(&[("ok-vm", true), ("bad-vm", false)]).await;
                let report = build_report::<FakeFactory>("w1", &reader, 0).await;
                PushClient::push(&master, &report)
                    .await
                    .expect("heartbeat accepted");

                assert_eq!(
                    *beats.lock().expect("beats"),
                    vec![CapturedBeat {
                        worker_id: "w1".to_string(),
                        vms: vec![("bad-vm".to_string(), false), ("ok-vm".to_string(), true)],
                    }]
                );

                *reject.lock().expect("reject") = Some("unknown worker".to_string());
                match PushClient::push(&master, &report).await {
                    Err(PushError::Rejected(message)) => {
                        assert!(message.contains("unknown worker"), "unexpected: {message}");
                    }
                    other => panic!("expected rejection, got {other:?}"),
                }
            })
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_heartbeat_loop_backs_off_without_a_master() {
        // No control plane listens here: the loop must back off forever
        // without crashing. A short timeout bounds the run.
        let (reader, _db) = test_registry(&[("vm-a", true)]).await;
        let server = crate::server::Server::new(
            reader.clone(),
            crate::test_support::executor(reader.clone()),
            std::sync::Arc::from("w1"),
        );
        let outcome = tokio::time::timeout(
            Duration::from_millis(200),
            super::run_heartbeat_loop::<FakeFactory>(
                HeartbeatConfig::new(
                    "w1".to_string(),
                    "127.0.0.1:1".parse().expect("addr"),
                    Duration::from_millis(5),
                    Duration::from_millis(5),
                ),
                reader,
                server,
            ),
        )
        .await;
        assert!(outcome.is_err(), "loop must not return on its own");
    }
}
