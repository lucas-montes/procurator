//! Calls on the control plane (deployment pipeline P2), over the connection
//! the worker opens: `register`, which hands over this worker's `Worker`
//! capability, and `heartbeat`, the runtime status. The control plane calls
//! the capability back on that connection (`execute`, `inventory`,
//! `metrics`); the worker never listens for it.
//!
//! VMs are reported by id, without labels or units, until the worker runs
//! schema 3 specs (T13).

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    net::SocketAddr,
};

use capnp::message::ReaderOptions;
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use commands::master_capnp::master;
use commands::worker_capnp::worker;
use futures::AsyncReadExt;
use tokio_util::compat::TokioAsyncReadCompatExt;

use super::{
    heartbeat::{HeartbeatReport, PushClient, PushError},
    metrics::HostStats,
};

/// Dials the control plane, spawning the RPC driver on the caller's
/// `LocalSet` (the driver future is thread-local).
///
/// # Errors
/// [`PushError::Transport`] when dialing fails.
pub async fn connect<T: capnp::traits::Owned + 'static>(
    addr: SocketAddr,
) -> Result<master::Client<T>, PushError> {
    let refused = |err: std::io::Error| PushError::Transport(format!("dial {addr}: {err}"));
    let stream = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(refused)?;
    stream.set_nodelay(true).map_err(refused)?;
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
    Ok(client)
}

impl<T: capnp::traits::Owned + Unpin + 'static> PushClient for master::Client<T> {
    async fn push(&self, report: &HeartbeatReport) -> Result<(), PushError> {
        heartbeat(self, report).await
    }
}

/// Bytes per MiB.
const MIB: u64 = 1024 * 1024;

/// Registers `worker_id` with `capability` and the host's capacity.
///
/// The hotplug ceiling is zero: VMs from older specs boot without hotplug
/// room, so any resize is a replace until T13 reads the ceiling from the
/// worker config.
///
/// # Errors
/// [`PushError::Rejected`] when the control plane refuses the worker,
/// [`PushError::Transport`] when the call fails.
pub async fn register<T: capnp::traits::Owned + Unpin + 'static>(
    master: &master::Client<T>,
    worker_id: &str,
    capability: worker::Client<T>,
    host: &HostStats,
) -> Result<(), PushError> {
    let mut request = master.register_request();
    let mut registration = request.get().init_registration();
    registration.set_worker_id(worker_id);
    let mut capacity = registration.reborrow().init_capacity();
    capacity.set_cpus(u32::try_from(host.cpus()).unwrap_or(u32::MAX));
    capacity.set_memory_mi_b(host.mem_total() / MIB);
    let mut ceiling = registration.init_ceiling();
    ceiling.set_cpus(0);
    ceiling.set_memory_mi_b(0);
    request.get().set_worker(capability);
    let response = request
        .send()
        .promise
        .await
        .map_err(|error| transport(&error))?;
    answer(
        response
            .get()
            .map_err(|error| transport(&error))?
            .get_result()
            .map_err(|error| transport(&error))?,
    )
}

/// Sends the runtime status of `report`.
///
/// # Errors
/// As [`register`].
pub async fn heartbeat<T: capnp::traits::Owned + Unpin + 'static>(
    master: &master::Client<T>,
    report: &HeartbeatReport,
) -> Result<(), PushError> {
    let mut request = master.heartbeat_request();
    let mut beat = request.get().init_heartbeat();
    beat.set_worker_id(report.worker_id());
    beat.set_inventory_version(inventory_version(
        report.running().iter().map(|vm| (vm.id(), vm.ip())),
    ));
    let count = u32::try_from(report.running().len()).unwrap_or(u32::MAX);
    let mut vms = beat.init_vms(count);
    for (index, vm) in (0..).zip(report.running()) {
        let mut wire = vms.reborrow().get(index);
        wire.set_id(vm.id());
        wire.set_state(if vm.healthy() {
            commands::common_capnp::VmState::Running
        } else {
            commands::common_capnp::VmState::Failed
        });
    }
    let response = request
        .send()
        .promise
        .await
        .map_err(|error| transport(&error))?;
    answer(
        response
            .get()
            .map_err(|error| transport(&error))?
            .get_result()
            .map_err(|error| transport(&error))?,
    )
}

/// A number that changes whenever the inventory does: the VMs by id and IP,
/// in any order.
pub fn inventory_version<'a>(vms: impl Iterator<Item = (&'a str, &'a str)>) -> u64 {
    vms.fold(0, |version, vm| {
        let mut hasher = DefaultHasher::new();
        vm.hash(&mut hasher);
        version.wrapping_add(hasher.finish())
    })
}

fn answer(
    result: commands::common_capnp::result::Reader<
        '_,
        commands::common_capnp::empty::Owned,
        capnp::text::Owned,
    >,
) -> Result<(), PushError> {
    match result
        .which()
        .map_err(|_| PushError::Transport(String::from("answer not in schema")))?
    {
        commands::common_capnp::result::Which::Ok(_) => Ok(()),
        commands::common_capnp::result::Which::Err(text) => Err(PushError::Rejected(
            text.map_err(|error| transport(&error))?
                .to_str()
                .map_err(|error| PushError::Transport(error.to_string()))?
                .to_owned(),
        )),
    }
}

fn transport(error: &capnp::Error) -> PushError {
    PushError::Transport(error.to_string())
}

#[cfg(test)]
mod tests {
    use commands::master_capnp::master;

    use super::{connect, inventory_version, register};
    use crate::{
        metrics,
        server::Server,
        test_support::{FakeFactory, FakeHandle, TempDb},
        vmm::{Reader, Registry, Writer},
    };

    /// A control plane on its own thread, with `w1` in its inventory.
    fn control_plane() -> std::net::SocketAddr {
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("free port");
        let config: control_plane::config::Config = toml::from_str(&format!(
            "hostname = \"cp\"\naddr = \"{addr}\"\nstate_log_interval_millis = 10000\n\n[[workers]]\nid = \"w1\"\nlabels = []\n"
        ))
        .expect("config");
        control_plane::start(&config).expect("control plane starts");
        addr
    }

    /// The registered worker's capability, as an operator gets it.
    async fn worker_through(
        master: &master::Client<capnp::any_pointer::Owned>,
    ) -> commands::worker_capnp::worker::Client<capnp::any_pointer::Owned> {
        let mut request = master.get_worker_request();
        request.get().set_worker_id("w1");
        request
            .send()
            .promise
            .await
            .expect("getWorker")
            .get()
            .expect("answer")
            .get_worker()
            .expect("capability")
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_control_plane_calls_a_registered_worker_back() {
        let addr = control_plane();
        tokio::task::LocalSet::new()
            .run_until(async {
                let (db, _guard) = TempDb::create("session").await;
                let (reader, mut writer): (
                    Registry<FakeFactory, Reader>,
                    Registry<FakeFactory, Writer>,
                ) = Registry::<FakeFactory, _>::new(db).split();
                writer
                    .insert(String::from("vm-a"), FakeHandle::healthy())
                    .await;
                let (tx, _rx) = tokio::sync::mpsc::channel(1);
                let server = Server::new(
                    reader,
                    FakeFactory,
                    tx,
                    "127.0.0.1:0".parse().expect("addr"),
                );

                let worker = connect::<capnp::any_pointer::Owned>(addr)
                    .await
                    .expect("worker dials");
                register(
                    &worker,
                    "w1",
                    capnp_rpc::new_client(server),
                    &metrics::host().await,
                )
                .await
                .expect("w1 registers");

                let operator = connect::<capnp::any_pointer::Owned>(addr)
                    .await
                    .expect("operator dials");
                let capability = worker_through(&operator).await;

                let response = capability
                    .inventory_request()
                    .send()
                    .promise
                    .await
                    .expect("inventory");
                let inventory = response.get().unwrap().get_inventory().unwrap();
                let vms = inventory.get_vms().unwrap();
                assert_eq!(vms.len(), 1);
                assert_eq!(vms.get(0).get_id().unwrap(), "vm-a");
                let ip = vms.get(0).get_ip().unwrap().to_str().unwrap();
                assert_eq!(
                    inventory.get_version(),
                    inventory_version([("vm-a", ip)].into_iter())
                );

                let mut request = capability.metrics_request();
                request.get().set_since(7);
                let response = request.send().promise.await.expect("metrics");
                let batch = response.get().unwrap().get_batch().unwrap();
                assert_eq!(batch.get_next(), 8);
                let samples = batch.get_samples().unwrap();
                assert_eq!(samples.len(), 1, "one sample, taken now");
                assert_eq!(samples.get(0).get_seq(), 8);
                let vms = samples.get(0).get_vms().unwrap();
                assert_eq!(vms.len(), 1);
                assert_eq!(vms.get(0).get_id().unwrap(), "vm-a");

                let mut request = capability.execute_request();
                request.get().init_command().init_delete_vm().set_vm("vm-a");
                let response = request.send().promise.await.expect("execute");
                match response
                    .get()
                    .unwrap()
                    .get_result()
                    .unwrap()
                    .which()
                    .unwrap()
                {
                    commands::common_capnp::command_result::Which::Failed(error) => {
                        assert!(error.unwrap().to_str().unwrap().contains("T13"));
                    }
                    _ => panic!("commands run from T13"),
                }
            })
            .await;
    }

    #[test]
    fn the_inventory_version_ignores_order_and_follows_changes() {
        let one = inventory_version([("a", "10.0.0.2"), ("b", "10.0.0.3")].into_iter());
        let other = inventory_version([("b", "10.0.0.3"), ("a", "10.0.0.2")].into_iter());
        assert_eq!(one, other);
        assert_ne!(
            one,
            inventory_version([("a", "10.0.0.2"), ("b", "10.0.0.4")].into_iter())
        );
    }
}
