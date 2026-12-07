//! The control plane inside another process: the monolith runs the node and
//! its Cap'n Proto server on a thread of their own and deploys through a
//! [`Publisher`].
//! Why: the server is single-threaded (`LocalSet`, `!Send` capabilities)
//! while the monolith is not; the node's channel is all they share.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use tokio::sync::mpsc::channel;

use crate::config::Config;
use crate::dto::{NodeEvent, NodeMessenger, NodeReply};
use crate::metrics::{Recorder, Store};
use crate::node::Node;
use crate::registry::WorkerId;
use crate::server::Server;
use crate::store::{DesiredEntry, VmKey};

/// Messages queued between the publisher, the server and the node.
const CHANNEL: usize = 100;
/// The worker overwrites the disk path and serial; these only satisfy CH.
// Why "Raw": the variant name Cloud Hypervisor's API takes.
const DISK_TYPE: &str = "Raw";
const CONSOLE_OFF: &str = "Off";

/// Why a deployment was not published.
#[derive(Debug)]
pub struct PublishError(String);

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for PublishError {}

/// One disk of a release VM (format 2), as the worker prepares it
/// (`DiskConfig` in `ch.capnp`).
#[derive(Debug, Clone, Copy)]
pub struct ImageDisk<'a> {
    role: &'a str,
    path: &'a str,
    readonly: bool,
    serial: &'a str,
    size_mib: u64,
}

impl<'a> ImageDisk<'a> {
    /// `role` is `store` (attached in place, read-only), `root` (copied) or
    /// `volume` (kept by the worker, found by `serial`, `size_mib` when new).
    #[must_use]
    pub fn new(
        role: &'a str,
        path: &'a str,
        readonly: bool,
        serial: &'a str,
        size_mib: u64,
    ) -> Self {
        Self {
            role,
            path,
            readonly,
            serial,
            size_mib,
        }
    }
}

/// The disks of a VM image.
#[derive(Debug, Clone, Copy)]
enum Disks<'a> {
    /// Format 1: a raw image the worker copies.
    Root(&'a str),
    /// Format 2: a store image and volumes.
    Listed(&'a [ImageDisk<'a>]),
}

/// What a worker boots for one VM: Cloud Hypervisor direct kernel boot from
/// store paths the worker has locally.
#[derive(Debug, Clone, Copy)]
pub struct VmImage<'a> {
    kernel: &'a str,
    initramfs: &'a str,
    cmdline: &'a str,
    disks: Disks<'a>,
    cpus: u32,
    memory_bytes: u64,
    routes: &'a [IngressRoute<'a>],
}

/// One route of the worker's ingress to a VM: requests for
/// `<host>.<ingress domain>` go to `port` on the VM, counted for `service`.
#[derive(Debug, Clone, Copy)]
pub struct IngressRoute<'a> {
    host: &'a str,
    service: &'a str,
    port: u16,
}

impl<'a> IngressRoute<'a> {
    #[must_use]
    pub fn new(host: &'a str, service: &'a str, port: u16) -> Self {
        Self {
            host,
            service,
            port,
        }
    }
}

impl<'a> VmImage<'a> {
    /// A one-CPU, 1 GiB VM booting `kernel` and `initramfs` with
    /// `cmdline`, whose root disk is a copy of the raw image `disk`.
    #[must_use]
    pub fn new(kernel: &'a str, initramfs: &'a str, cmdline: &'a str, disk: &'a str) -> Self {
        Self {
            kernel,
            initramfs,
            cmdline,
            disks: Disks::Root(disk),
            cpus: 1,
            memory_bytes: 1 << 30,
            routes: &[],
        }
    }

    /// A one-CPU, 1 GiB release VM (format 2) booting `kernel` and
    /// `initramfs` with `cmdline`, from a store image and volumes.
    #[must_use]
    pub fn with_disks(
        kernel: &'a str,
        initramfs: &'a str,
        cmdline: &'a str,
        disks: &'a [ImageDisk<'a>],
    ) -> Self {
        Self {
            kernel,
            initramfs,
            cmdline,
            disks: Disks::Listed(disks),
            cpus: 1,
            memory_bytes: 1 << 30,
            routes: &[],
        }
    }

    /// The same image with `cpus` vCPUs and `memory_bytes` of memory.
    #[must_use]
    pub fn with_resources(mut self, cpus: u32, memory_bytes: u64) -> Self {
        self.cpus = cpus;
        self.memory_bytes = memory_bytes;
        self
    }

    /// The same image, reachable through the worker's ingress at `routes`.
    #[must_use]
    pub fn with_routes(mut self, routes: &'a [IngressRoute<'a>]) -> Self {
        self.routes = routes;
        self
    }
}

/// One VM of a deployment, pinned to a worker.
#[derive(Debug)]
pub struct DesiredVm(DesiredEntry);

impl DesiredVm {
    /// VM `id` on `worker`, booting `image`.
    ///
    /// # Errors
    ///
    /// When `id` or `worker` is blank, or the spec cannot be encoded.
    pub fn new(id: &str, worker: &str, image: &VmImage<'_>) -> Result<Self, PublishError> {
        let key = VmKey::new(id).map_err(|e| PublishError(e.to_string()))?;
        let target = WorkerId::new(worker).map_err(|e| PublishError(e.to_string()))?;
        let spec = encode(id, worker, image).map_err(|e| PublishError(format!("{id}: {e}")))?;
        Ok(Self(DesiredEntry::new(key, target).with_spec(spec)))
    }

    /// The encoded `VmSpec` the worker decodes.
    #[must_use]
    pub fn spec(&self) -> &[u8] {
        self.0.spec()
    }
}

/// The bytes the worker decodes: a `VmSpec(ch.VmConfig)` message, as
/// `publishState` stores them.
fn encode(id: &str, worker: &str, image: &VmImage<'_>) -> Result<Vec<u8>, capnp::Error> {
    let mut message = capnp::message::Builder::new_default();
    {
        let mut root = message.init_root::<commands::common_capnp::vm_spec::Builder<
            '_,
            commands::ch_capnp::vm_config::Owned,
        >>();
        root.set_id(id);
        root.set_target_worker(worker);
        let count = u32::try_from(image.routes.len())
            .map_err(|_| capnp::Error::failed(String::from("too many routes")))?;
        let mut routes = root.reborrow().init_routes(count);
        for (index, wanted) in (0..count).zip(image.routes) {
            let mut route = routes.reborrow().get(index);
            route.set_host(wanted.host);
            route.set_service(wanted.service);
            route.set_port(wanted.port);
        }
        let mut spec = root.init_spec();
        let mut payload = spec.reborrow().init_payload();
        payload.set_kernel(image.kernel);
        payload.set_cmdline(image.cmdline);
        payload.set_initramfs(image.initramfs);
        let mut cpus = spec.reborrow().init_cpus();
        cpus.set_boot_vcpus(image.cpus);
        cpus.set_max_vcpus(image.cpus);
        spec.reborrow().init_memory().set_size(image.memory_bytes);
        match image.disks {
            Disks::Root(path) => {
                let mut disk = spec.reborrow().init_disks(1).get(0);
                disk.set_path(path);
                disk.set_image_type(DISK_TYPE);
            }
            Disks::Listed(listed) => {
                let count = u32::try_from(listed.len())
                    .map_err(|_| capnp::Error::failed(String::from("too many disks")))?;
                let mut disks = spec.reborrow().init_disks(count);
                for (index, wanted) in (0..count).zip(listed) {
                    let mut disk = disks.reborrow().get(index);
                    disk.set_path(wanted.path);
                    disk.set_image_type(DISK_TYPE);
                    disk.set_role(wanted.role);
                    disk.set_readonly(wanted.readonly);
                    disk.set_serial(wanted.serial);
                    disk.set_size_mi_b(wanted.size_mib);
                }
            }
        }
        spec.reborrow().init_console().set_mode(CONSOLE_OFF);
        spec.reborrow().init_serial().set_mode(CONSOLE_OFF);
    }
    let mut bytes = Vec::new();
    capnp::serialize::write_message(&mut bytes, &message)?;
    Ok(bytes)
}

/// Deploys to an embedded control plane.
#[derive(Debug, Clone)]
pub struct Publisher {
    messenger: NodeMessenger,
}

impl Publisher {
    /// Make `vms` the whole desired state, built from `commit`, as the next
    /// generation. `intent` identifies the deployment: when it is the
    /// active one, nothing changes. Returns the active generation.
    ///
    /// # Errors
    ///
    /// When the node is gone or rejects the deployment (a worker outside
    /// its inventory, a blank commit).
    pub fn deploy(
        &self,
        repo: &str,
        run: i64,
        commit: &str,
        intent: &str,
        vms: Vec<DesiredVm>,
    ) -> impl Future<Output = Result<u64, PublishError>> + Send + '_ {
        let event = NodeEvent::Deploy {
            repo: String::from(repo),
            run,
            commit: String::from(commit),
            intent_hash: String::from(intent),
            entries: vms.into_iter().map(|vm| vm.0).collect(),
        };
        async move {
            let reply = self
                .messenger
                .request(event)
                .await
                .map_err(|e| PublishError(e.to_string()))?;
            match reply {
                Ok(NodeReply::Published(generation)) => Ok(generation.value()),
                Ok(other) => Err(PublishError(format!("unexpected reply {other:?}"))),
                Err(rejected) => Err(PublishError(rejected.to_string())),
            }
        }
    }
}

/// Start the control plane of `config` on a thread of its own, serving
/// workers on `config.addr`, and return a publisher for it. It runs until
/// the process exits.
///
/// # Errors
///
/// When the inventory is invalid, the address cannot be bound, or the
/// thread cannot start.
pub fn start(config: &Config) -> Result<Publisher, PublishError> {
    let declared = config
        .declared_workers()
        .map_err(|e| PublishError(format!("worker inventory: {e}")))?;
    let addr = config.addr();
    let listener = std::net::TcpListener::bind(addr)
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
        .map_err(|e| PublishError(format!("bind {addr}: {e}")))?;
    let interval = Duration::from_millis(config.state_log_interval_millis().get());
    let (sender, receiver) = channel(CHANNEL);
    let messenger = NodeMessenger::from(sender);
    let for_server = messenger.clone();
    let node = Node::new(receiver, Vec::new(), declared).with_state_log_interval(interval);
    let metrics = config.metrics().cloned();
    std::thread::Builder::new()
        .name(String::from("control-plane"))
        .spawn(move || {
            // Why: the server is `!Send`, so it is made on its own thread.
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::error!(%error, "control plane runtime");
                    return;
                }
            };
            let local = tokio::task::LocalSet::new();
            local.block_on(&runtime, async move {
                let store = match &metrics {
                    Some(metrics) => match Store::open(metrics).await {
                        Ok(store) => Some(store),
                        Err(error) => {
                            tracing::error!(%error, "metrics store unavailable; no history is kept");
                            None
                        }
                    },
                    None => None,
                };
                let node = match &store {
                    Some(store) => node.with_recorder(Recorder::spawn(store.clone())),
                    None => node,
                };
                tokio::task::spawn(node.run());
                let server: Server<capnp::any_pointer::Owned> =
                    Server::new(for_server).with_history(store);
                let outcome = match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => server.serve_on(listener).await,
                    Err(error) => Err(error.into()),
                };
                if let Err(error) = outcome {
                    tracing::error!(%error, "control plane server stopped");
                }
            });
        })
        .map_err(|e| PublishError(format!("control plane thread: {e}")))?;
    tracing::info!(%addr, "control plane started");
    Ok(Publisher { messenger })
}

#[cfg(test)]
mod tests {
    use super::{DesiredVm, ImageDisk, IngressRoute, VmImage, encode, start};
    use crate::config::Config;

    fn image() -> VmImage<'static> {
        VmImage::new(
            "/nix/store/k/vmlinux",
            "/nix/store/i/initrd",
            "console=ttyS0 init=/nix/store/t/init",
            "/nix/store/d/nixos.img",
        )
        .with_resources(2, 512 << 20)
    }

    #[test]
    fn specs_decode_as_the_worker_reads_them() {
        let bytes = encode("web", "w1", &image()).unwrap();
        let message = capnp::serialize::read_message(
            &mut bytes.as_slice(),
            capnp::message::ReaderOptions::default(),
        )
        .unwrap();
        let root = message
            .get_root::<commands::common_capnp::vm_spec::Reader<'_, commands::ch_capnp::vm_config::Owned>>()
            .unwrap();
        assert_eq!(root.get_id().unwrap().to_str().unwrap(), "web");
        assert_eq!(root.get_target_worker().unwrap().to_str().unwrap(), "w1");
        let spec = root.get_spec().unwrap();
        let payload = spec.get_payload().unwrap();
        assert_eq!(
            payload.get_kernel().unwrap().to_str().unwrap(),
            "/nix/store/k/vmlinux"
        );
        assert_eq!(
            payload.get_initramfs().unwrap().to_str().unwrap(),
            "/nix/store/i/initrd"
        );
        assert_eq!(spec.get_cpus().unwrap().get_boot_vcpus(), 2);
        assert_eq!(spec.get_memory().unwrap().get_size(), 512 << 20);
        let disk = spec.get_disks().unwrap().get(0);
        assert_eq!(
            disk.get_path().unwrap().to_str().unwrap(),
            "/nix/store/d/nixos.img"
        );
        assert_eq!(disk.get_image_type().unwrap().to_str().unwrap(), "Raw");
    }

    #[test]
    fn release_disks_keep_their_role_serial_and_size() {
        let disks = [
            ImageDisk::new("store", "/nix/store/s-store.erofs", true, "", 0),
            ImageDisk::new("volume", "", false, "db-data", 512),
        ];
        let routes = [IngressRoute::new("api.prod.shop", "api", 20000)];
        let image = VmImage::with_disks(
            "/nix/store/k/vmlinux",
            "/nix/store/i/initrd",
            "init=x",
            &disks,
        )
        .with_routes(&routes);
        let bytes = encode("all", "w1", &image).unwrap();
        let message = capnp::serialize::read_message(
            &mut bytes.as_slice(),
            capnp::message::ReaderOptions::default(),
        )
        .unwrap();
        let root = message
            .get_root::<commands::common_capnp::vm_spec::Reader<'_, commands::ch_capnp::vm_config::Owned>>()
            .unwrap();
        let disks = root.get_spec().unwrap().get_disks().unwrap();
        assert_eq!(disks.len(), 2);
        let store = disks.get(0);
        assert_eq!(store.get_role().unwrap().to_str().unwrap(), "store");
        assert!(store.get_readonly());
        assert_eq!(
            store.get_path().unwrap().to_str().unwrap(),
            "/nix/store/s-store.erofs"
        );
        let volume = disks.get(1);
        assert_eq!(volume.get_role().unwrap().to_str().unwrap(), "volume");
        assert_eq!(volume.get_serial().unwrap().to_str().unwrap(), "db-data");
        assert_eq!(volume.get_size_mi_b(), 512);
        let route = root.get_routes().unwrap().get(0);
        assert_eq!(route.get_host().unwrap().to_str().unwrap(), "api.prod.shop");
        assert_eq!(route.get_service().unwrap().to_str().unwrap(), "api");
        assert_eq!(route.get_port(), 20000);
    }

    /// What a worker polling `addr` gets for `worker`: each VM's id and its
    /// routes' hosts.
    fn poll(addr: std::net::SocketAddr, worker: &str) -> Vec<(String, Vec<String>)> {
        use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
        use futures::AsyncReadExt as _;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, async move {
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let (reader, writer) =
                tokio_util::compat::TokioAsyncReadCompatExt::compat(stream).split();
            let network = twoparty::VatNetwork::new(
                futures::io::BufReader::new(reader),
                futures::io::BufWriter::new(writer),
                rpc_twoparty_capnp::Side::Client,
                capnp::message::ReaderOptions::default(),
            );
            let mut rpc = RpcSystem::new(Box::new(network), None);
            let master: commands::master_capnp::master::Client<capnp::any_pointer::Owned> =
                rpc.bootstrap(rpc_twoparty_capnp::Side::Server);
            tokio::task::spawn_local(rpc);
            let mut request = master.get_assignment_request();
            request.get().set_worker_id(worker);
            let response = request.send().promise.await.unwrap();
            let result = response.get().unwrap().get_result().unwrap();
            let commands::common_capnp::result::Which::Ok(assignment) = result.which().unwrap()
            else {
                panic!("assignment refused")
            };
            assignment
                .unwrap()
                .get_desired_vms()
                .unwrap()
                .iter()
                .map(|vm| {
                    let hosts = vm
                        .get_routes()
                        .unwrap()
                        .iter()
                        .map(|route| route.get_host().unwrap().to_string().unwrap())
                        .collect();
                    (vm.get_id().unwrap().to_string().unwrap(), hosts)
                })
                .collect()
        })
    }

    #[tokio::test]
    async fn ingress_routes_reach_the_worker() {
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .unwrap();
        let config: Config = toml::from_str(&format!(
            "hostname = \"cp\"\naddr = \"{addr}\"\nstate_log_interval_millis = 10000\n\n[[workers]]\nid = \"w1\"\nlabels = []\n"
        ))
        .unwrap();
        let publisher = start(&config).unwrap();
        let routes = [IngressRoute::new("api.prod.shop", "api", 20000)];
        let image = image().with_routes(&routes);
        publisher
            .deploy(
                "dev/shop",
                1,
                "abc",
                "/nix/store/r",
                vec![DesiredVm::new("all", "w1", &image).unwrap()],
            )
            .await
            .unwrap();
        let polled = tokio::task::spawn_blocking(move || poll(addr, "w1"))
            .await
            .unwrap();
        assert_eq!(
            polled,
            [(String::from("all"), vec![String::from("api.prod.shop")])]
        );
    }

    #[tokio::test]
    async fn deployments_reach_the_embedded_node() {
        let config: Config = toml::from_str(
            "hostname = \"cp\"\naddr = \"127.0.0.1:0\"\nstate_log_interval_millis = 10000\n\n[[workers]]\nid = \"w1\"\nlabels = []\n",
        )
        .expect("test config must parse");
        let publisher = start(&config).unwrap();
        let vms = || vec![DesiredVm::new("web", "w1", &image()).unwrap()];
        assert_eq!(
            publisher
                .deploy("lucas/app", 1, "abc", "/nix/store/x-1", vms())
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            publisher
                .deploy("lucas/app", 1, "abc", "/nix/store/x-1", vms())
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            publisher
                .deploy("lucas/app", 2, "def", "/nix/store/x-2", vms())
                .await
                .unwrap(),
            2
        );
        let ghost = vec![DesiredVm::new("web", "ghost", &image()).unwrap()];
        let error = publisher
            .deploy("lucas/app", 3, "ghi", "/nix/store/x-3", ghost)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("ghost"), "{error}");
        assert!(DesiredVm::new(" ", "w1", &image()).is_err());
    }
}
