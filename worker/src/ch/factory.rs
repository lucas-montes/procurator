use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use tokio::process::{Child, Command};
use tracing::{debug, error, info, warn};

use crate::ch::dtos::{NetConfigRef, Runtime};
use crate::ch::tap::Tap;
use crate::guest::GuestChannel;
use crate::ingress::IngressRoute;
use crate::vmm::{
    Ceiling, CreateCommand, Error as VmError, Factory as VmFactory, Labels, Ready, Spec as _,
    Subnet,
};

use super::{
    client::Client, dtos::CreateVmSpecRef, handle::Handle, ip_allocator::IpAllocator, ready,
};

/// Mode of a volume file: read and write for the worker only.
const VOLUME_MODE: u32 = 0o600;
/// Mode of the VM's vsock socket: whoever opens it drives the guest's
/// systemd as root, so only the worker may.
const VSOCK_MODE: u32 = 0o600;
/// The store every VM shares, read-only.
const STORE: &str = "/nix/store";

/// Creates cloud-hypervisor VMs: one `cloud-hypervisor` and one
/// `virtiofsd` process per VM, a TAP on the bridge, a leased IP.
#[derive(Debug, Clone)]
pub struct Factory {
    runtime_dir: PathBuf,
    state_dir: PathBuf,
    ch_binary: PathBuf,
    virtiofsd_binary: PathBuf,
    /// The bridge TAPs join; its gateway is pushed into the guest via the
    /// `procurator.gw=` cmdline token and must be the address the bridge
    /// carries.
    subnet: Subnet,
    ip_allocator: IpAllocator,
    guest_log_bytes: usize,
    guest_spans_kept: usize,
    ceiling: Ceiling,
}

impl Factory {
    /// The VM's TAP on the bridge, its `virtiofsd` and its
    /// `cloud-hypervisor`; nothing is left behind when one fails.
    async fn processes(
        &self,
        vm_id: &str,
        vm_dir: &VmDir,
        fs_socket: &Path,
    ) -> Result<(Tap<crate::ch::tap::Persisted>, Child, Child), VmError> {
        let tap = Tap::new(None)
            .map_err(Error::from)?
            .persist()
            .map_err(Error::from)?
            .attach_to_bridge(String::from(self.subnet.bridge()))
            .await
            .map_err(Error::from)?;
        debug!(vm_id, tap = %tap.name(), "tap created and attached to bridge");
        let spawned = async {
            let virtiofsd =
                spawn_virtiofsd(&vm_dir.vm_dir, fs_socket, &self.virtiofsd_binary).await?;
            let child = spawn_cloud_hypervisor(vm_id, vm_dir, &self.ch_binary).await?;
            Ok::<_, VmError>((virtiofsd, child))
        };
        match spawned.await {
            Ok((virtiofsd, child)) => Ok((tap, virtiofsd, child)),
            Err(error) => {
                let _ = tap.delete().await;
                Err(error)
            }
        }
    }

    pub fn new(config: Config, db: crate::database::Database) -> Self {
        let ip_allocator = IpAllocator::new(
            db,
            config.ip_pool_start,
            config.ip_pool_end,
            config.ip_netmask,
        );

        Self {
            runtime_dir: config.runtime_dir,
            state_dir: config.state_dir,
            ch_binary: config.binary_path,
            virtiofsd_binary: config.virtiofsd_path,
            subnet: Subnet::new(
                config.bridge_name,
                config.bridge_gateway,
                (config.ip_pool_start, config.ip_pool_end),
                config.ip_netmask,
            ),
            ip_allocator,
            guest_log_bytes: config.guest_log_bytes,
            guest_spans_kept: config.guest_spans_kept,
            ceiling: Ceiling::new(config.hotplug_cpus, config.hotplug_memory_mib),
        }
    }

    /// Listens for the guest of a VM whose vsock device uses `vsock_socket`.
    fn guest(&self, vsock_socket: &Path) -> std::io::Result<GuestChannel> {
        GuestChannel::listen(vsock_socket, self.guest_log_bytes, self.guest_spans_kept)
    }

    /// Frees every IP lease: at startup no VM of an earlier run is left
    /// (they ran in the worker's cgroup), and restored ones lease again.
    pub async fn release_leases(&self) -> Result<(), sqlx::Error> {
        self.ip_allocator.release_all().await
    }
}

#[derive(Debug)]
enum Error {
    ArtifactsMissing(String),
    InvalidPathUtf8 {
        field: &'static str,
        path: String,
    },
    /// Errors originating from TAP management code.
    Tap(crate::ch::tap::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::ArtifactsMissing(message) => write!(f, "{message}"),
            Error::InvalidPathUtf8 { field, path } => {
                write!(f, "{field} contains non-UTF8 path: {path}")
            }
            Error::Tap(e) => write!(f, "tap error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for VmError {
    fn from(value: Error) -> Self {
        VmError::Internal(value.to_string())
    }
}

impl From<crate::ch::tap::Error> for Error {
    fn from(e: crate::ch::tap::Error) -> Self {
        Error::Tap(e)
    }
}

impl VmFactory for Factory {
    type VmHandle = Handle;
    type Config = Config;
    type BackendConfig = commands::ch_capnp::vm_config::Owned;
    type CreateVmSpec<'a> = CreateVmSpecRef<'a>;

    fn ceiling(&self) -> Ceiling {
        self.ceiling
    }

    fn subnet(&self) -> Option<&Subnet> {
        Some(&self.subnet)
    }

    fn resize_spec(
        spec: commands::ch_capnp::vm_config::Builder<'_>,
        cpus: u32,
        memory_mib: u64,
    ) -> capnp::Result<()> {
        let mut spec = spec;
        let mut boot = spec.reborrow().get_cpus()?;
        boot.set_boot_vcpus(cpus);
        boot.set_max_vcpus(cpus);
        spec.get_memory()?.set_size(memory_mib * 1024 * 1024);
        Ok(())
    }

    async fn create_vm(
        &self,
        spec: Self::CreateVmSpec<'_>,
    ) -> Result<(CreateCommand<Self>, Ready), VmError> {
        let vm_id = spec.id();
        if !valid_key(vm_id) {
            return Err(VmError::Internal(format!(
                "VM key {vm_id:?} can't name a directory"
            )));
        }
        info!(vm_id, volumes = spec.disks().len(), "starting VM creation");
        for path in spec.store_paths() {
            verify(Path::new(path))?;
        }

        let vm_dir = create_vm_dir(&self.runtime_dir, vm_id).await?;
        let cleanup = VmDirCleanup::new(&vm_dir.vm_dir);
        let volume_paths = prepare_volumes(
            &self.state_dir.join("volumes"),
            vm_id,
            spec.disks()
                .iter()
                .map(|disk| (disk.serial(), disk.size_mib())),
        )
        .await?;
        let serial_log = utf8(vm_dir.vm_dir.join("serial.log"), "serial_log")?;

        let fs_socket = vm_dir.vm_dir.join("fs.sock");
        let (tap, virtiofsd, child) = self.processes(vm_id, &vm_dir, &fs_socket).await?;
        let tap_name = tap.name();

        let lease = self
            .ip_allocator
            .reserve(vm_id)
            .await
            .map_err(|err| VmError::Internal(err.to_string()))?;
        debug!(vm_id, ip = %lease.ip(), mac = %lease.mac(), "static IP lease reserved");

        let routes = spec
            .routes()
            .iter()
            .map(|route| IngressRoute::new(route.host(), route.service(), route.port()))
            .collect();
        let labels = spec.labels();
        let labels = Labels::new(
            labels.project().to_owned(),
            labels.environment().to_owned(),
            labels.vm().to_owned(),
        );

        // The guest agent's logs and health checks. A VM without one still runs.
        let vsock_socket = vm_dir.vm_dir.join("vsock.sock");
        let guest = match self.guest(&vsock_socket) {
            Ok(guest) => Some(guest),
            Err(err) => {
                warn!(vm_id, error = %err, "guest channel unavailable: no logs or health checks");
                None
            }
        };
        let (ready, notify) = ready::listen(&vsock_socket)
            .map_err(|e| VmError::Internal(format!("ready listener: {e}")))?;
        let vsock = utf8(vsock_socket.clone(), "vsock_socket")?;
        let fs = utf8(fs_socket, "fs_socket")?;

        let vm_config = spec.vm_config().finalize_for_runtime(Runtime::new(
            *lease.ip(),
            self.subnet.gateway(),
            *lease.mask(),
            &volume_paths,
            &serial_log,
            &vsock,
            &fs,
            NetConfigRef::new(&tap_name, lease.mac()),
            self.ceiling,
        ));

        let client = Client::new(vm_dir.socket_path, vm_id);
        if let Err(e) = client.create(&vm_config).await {
            error!(vm_id, ?e, "vm.create API call failed");
            notify.abort();
            let _ = tap.delete().await;
            let _ = self.ip_allocator.release(vm_id).await;
            return Err(VmError::ProcessFailed(format!(
                "vm.create API call failed: {e}"
            )));
        }
        // Why after vm.create: cloud-hypervisor creates the socket then.
        restrict_vsock(vm_id, &vsock_socket);
        info!(vm_id, "vm.create succeeded — VM is ready to boot");

        cleanup.disarm();
        let handle = Handle::new(
            client,
            child,
            virtiofsd,
            (vm_dir.vm_dir, volume_paths, self.state_dir.join("backups")),
            tap,
            (
                tap_name,
                lease.mac().to_owned(),
                String::from(self.subnet.bridge()),
            ),
            vm_id.to_owned(),
            (self.ip_allocator.clone(), lease.ip().to_string()),
            (guest, notify),
            routes,
            labels,
        );
        Ok((CreateCommand::new(handle, vm_id.to_owned()), ready))
    }
}

/// Makes the guest's vsock socket owner-only.
fn restrict_vsock(vm_id: &str, socket: &Path) {
    if let Err(e) = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(VSOCK_MODE)) {
        warn!(vm_id, error = %e, "cannot restrict the vsock socket");
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    binary_path: PathBuf,
    /// Serves the store to each VM.
    virtiofsd_path: PathBuf,
    runtime_dir: PathBuf,
    state_dir: PathBuf,
    bridge_name: String,
    /// Address of the host bridge. Pushed into every guest as the default
    /// gateway via the `procurator.gw=` cmdline token (parsed in stage 2 by
    /// the `procurator-netcfg` systemd unit baked into the image). Must match
    /// the IP actually assigned to `bridge_name` on the host (see
    /// `nix/modules/worker/vmm.nix`).
    bridge_gateway: Ipv4Addr,
    ip_pool_start: Ipv4Addr,
    ip_pool_end: Ipv4Addr,
    ip_netmask: Ipv4Addr,
    /// How much of each VM's journal is kept for `readLogs`, in bytes.
    guest_log_bytes: usize,
    /// How many request spans each service of a VM keeps for traces.
    guest_spans_kept: usize,
    /// Most vCPUs a VM may grow to live.
    hotplug_cpus: u32,
    /// Most memory a VM may grow to live, in MiB.
    hotplug_memory_mib: u64,
}

impl Config {
    pub fn state_db_path(&self) -> std::path::PathBuf {
        self.state_dir.join("worker.sqlite")
    }

    /// Where the worker keeps the specs it applied.
    pub fn applied_dir(&self) -> std::path::PathBuf {
        self.state_dir.join("applied")
    }
}

struct VmDir {
    vm_dir: PathBuf,
    socket_path: PathBuf,
}

/// Removes a VM directory when dropped armed: on every failure between
/// creating it and handing it to the VM's handle. Errors are only logged;
/// the creation error is what the caller reports.
struct VmDirCleanup<'a> {
    vm_dir: Option<&'a Path>,
}

impl<'a> VmDirCleanup<'a> {
    fn new(vm_dir: &'a Path) -> Self {
        Self {
            vm_dir: Some(vm_dir),
        }
    }

    /// The creation succeeded: the handle owns the directory now.
    fn disarm(mut self) {
        self.vm_dir = None;
    }
}

impl Drop for VmDirCleanup<'_> {
    fn drop(&mut self) {
        if let Some(vm_dir) = self.vm_dir
            && let Err(err) = std::fs::remove_dir_all(vm_dir)
        {
            error!(vm_dir = %vm_dir.display(), ?err, "Failed removing the VM directory of a failed creation");
        }
    }
}

/// Creates the per-VM working directory `<runtime_dir>/<vm_id>/`:
///
/// ```text
/// <runtime_dir>/<vm_id>/
/// ├── ch-api.sock      cloud-hypervisor's API
/// ├── fs.sock          virtiofsd, the store
/// ├── vsock.sock       the guest's vsock (0600); `_1024` logs, `_5001` ready
/// └── serial.log
/// ```
async fn create_vm_dir(runtime_dir: &Path, vm_id: &str) -> Result<VmDir, VmError> {
    let vm_dir = runtime_dir.join(vm_id);
    // A leftover from a run that ended without cleaning up.
    let _ = tokio::fs::remove_dir_all(&vm_dir).await;
    if let Err(err) = tokio::fs::create_dir_all(&vm_dir).await {
        error!(vm_id, runtime_dir = %runtime_dir.display(), ?err, "Failed creating runtime VM directory");
        return Err(VmError::Internal(format!(
            "failed to create VM dir {}",
            vm_dir.display()
        )));
    }
    let socket_path = vm_dir.join("ch-api.sock");
    Ok(VmDir {
        vm_dir,
        socket_path,
    })
}

/// Fails unless `path` exists: the executor realised every store path
/// before creating the VM.
fn verify(path: &Path) -> Result<(), VmError> {
    if path.exists() {
        return Ok(());
    }
    error!(path = %path.display(), "required artifact path missing");
    Err(Error::ArtifactsMissing(format!("artifact not found locally: {}", path.display())).into())
}

/// A VM key names a directory, so it must be a plain name.
fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key != "."
        && key != ".."
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn utf8(path: PathBuf, field: &'static str) -> Result<String, VmError> {
    path.into_os_string().into_string().map_err(|path| {
        Error::InvalidPathUtf8 {
            field,
            path: PathBuf::from(path).display().to_string(),
        }
        .into()
    })
}

/// Creates the volume file at `path` with `size_mib` if it doesn't exist
/// (sparse: only what the guest writes takes space), and leaves an existing
/// one as it is: its data is the point.
async fn ensure_volume(path: &Path, size_mib: u64) -> Result<(), VmError> {
    if tokio::fs::try_exists(path).await.unwrap_or(false) {
        debug!(volume = %path.display(), "volume kept");
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| {
            VmError::Internal(format!("failed to create {}: {e}", parent.display()))
        })?;
    }
    let file = tokio::fs::File::create(path)
        .await
        .map_err(|e| VmError::Internal(format!("failed to create {}: {e}", path.display())))?;
    file.set_len(size_mib * 1024 * 1024)
        .await
        .map_err(|e| VmError::Internal(format!("failed to size {}: {e}", path.display())))?;
    tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(VOLUME_MODE))
        .await
        .map_err(|e| VmError::Internal(format!("failed to chmod {}: {e}", path.display())))?;
    info!(volume = %path.display(), size_mib, "volume created");
    Ok(())
}

/// Each volume's file, `<volumes_dir>/<vm key>/<serial>.img`, created once
/// and kept across runs of the VM.
async fn prepare_volumes(
    volumes_dir: &Path,
    key: &str,
    volumes: impl IntoIterator<Item = (&str, u64)>,
) -> Result<Vec<String>, VmError> {
    let mut paths = Vec::new();
    for (serial, size_mib) in volumes {
        let file = volumes_dir.join(key).join(format!("{serial}.img"));
        ensure_volume(&file, size_mib).await?;
        paths.push(utf8(file, "volume")?);
    }
    Ok(paths)
}

/// Spawns the VM's `virtiofsd`, sharing the store read-only, and waits for
/// its socket.
async fn spawn_virtiofsd(vm_dir: &Path, socket: &Path, binary: &Path) -> Result<Child, VmError> {
    let log = std::fs::File::create(vm_dir.join("virtiofsd.log"))
        .map_err(|e| VmError::ProcessFailed(format!("virtiofsd log: {e}")))?;
    let mut child = Command::new(binary)
        .arg("--socket-path")
        .arg(socket)
        .arg("--shared-dir")
        .arg(STORE)
        .args(["--readonly", "--sandbox=namespace", "--cache=always"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            VmError::ProcessFailed(format!("failed to spawn {}: {e}", binary.display()))
        })?;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !socket.exists() {
        if let Ok(Some(status)) = child.try_wait() {
            let said = output_tail(&vm_dir.join("virtiofsd.log"), Path::new("")).await;
            return Err(VmError::ProcessFailed(format!(
                "virtiofsd exited with {status}: {said}"
            )));
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill().await;
            return Err(VmError::ProcessFailed(String::from(
                "virtiofsd did not create its socket within 2s",
            )));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(child)
}

/// Spawns the `cloud-hypervisor` process with the given socket path and log file.
async fn spawn_cloud_hypervisor(
    vm_id: &str,
    vm_dir_setings: &VmDir,
    ch_binary: &Path,
) -> Result<Child, VmError> {
    //TODO: not sure if this log file is necessary at all or how to use it properly
    let log_file = vm_dir_setings.vm_dir.join("cloud-hypervisor.log");
    // Why: argument and startup errors go to stderr, not the log file, and the
    // VM directory is removed when creation fails; the error carries its tail.
    let stderr_file = vm_dir_setings.vm_dir.join("cloud-hypervisor.stderr");
    let stderr = std::fs::File::create(&stderr_file).map_err(|e| {
        VmError::ProcessFailed(format!("cannot create {}: {e}", stderr_file.display()))
    })?;

    debug!(
        vm_dir = %vm_dir_setings.vm_dir.display(),
        socket_path = %vm_dir_setings.socket_path.display(),
        log_file = %log_file.display(),
        ch_binary = %ch_binary.display(),
        "spawning cloud-hypervisor"
    );

    let mut child = Command::new(ch_binary)
        .arg("--api-socket")
        .arg(vm_dir_setings.socket_path.as_os_str())
        .arg("--log-file")
        .arg(log_file.as_os_str())
        .arg("-v")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(stderr)
        .spawn()
        .map_err(|e| {
            error!(ch_binary = %ch_binary.display(), ?e, "failed to spawn cloud-hypervisor");
            VmError::ProcessFailed(format!("failed to spawn {}: {e}", ch_binary.display()))
        })?;

    let pid = child.id().ok_or_else(||{
        error!( "spawned cloud-hypervisor process has no PID, it means that it finished, which shouldn't be the case");
        VmError::ProcessFailed("cloud-hypervisor process finished immediately after spawning".to_string())
        })?;

    // Wait for CH to create its API socket before returning. Without this, the
    // first vm.create call races the CH startup and fails with ENOENT.
    //
    // Bounded retry: poll every 20ms for up to 2s. If CH hasn't created the
    // socket by then, something is wrong — kill the child and fail.
    let socket_path = &vm_dir_setings.socket_path;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !socket_path.exists() {
        if std::time::Instant::now() >= deadline {
            error!(
                %vm_id,
                socket = %socket_path.display(),
                "cloud-hypervisor did not create API socket within timeout"
            );
            let _ = child.kill().await;
            return Err(VmError::ProcessFailed(format!(
                "cloud-hypervisor did not create API socket at {} within 2s",
                socket_path.display()
            )));
        }

        // Detect premature exit — if the child is gone, no point waiting.
        if let Ok(Some(status)) = child.try_wait() {
            let said = output_tail(&stderr_file, &log_file).await;
            error!(%vm_id, ?status, said, "cloud-hypervisor exited before creating API socket");
            return Err(VmError::ProcessFailed(format!(
                "cloud-hypervisor exited with {status:?} before creating API socket: {said}"
            )));
        }

        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    debug!(%vm_id, pid, "cloud-hypervisor process spawned");

    Ok(child)
}

/// The last lines cloud-hypervisor wrote to `stderr_file` and `log_file`.
async fn output_tail(stderr_file: &Path, log_file: &Path) -> String {
    /// At most this much of each file.
    const TAIL: usize = 600;
    let mut said = String::new();
    for file in [stderr_file, log_file] {
        if let Ok(text) = tokio::fs::read_to_string(file).await {
            let text = text.trim();
            let start = text.len().saturating_sub(TAIL);
            let start = (start..text.len())
                .find(|i| text.is_char_boundary(*i))
                .unwrap_or(0);
            if !text.is_empty() {
                if !said.is_empty() {
                    said.push_str(" | ");
                }
                said.push_str(&text[start..]);
            }
        }
    }
    if said.is_empty() {
        said.push_str("(no output)");
    }
    said
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use capnp::message::{Builder, HeapAllocator};

    use super::{create_vm_dir, prepare_volumes, valid_key};
    use crate::ch::dtos::CreateVmSpecRef;

    /// A spec with one volume of `serial`, keyed by its labels.
    fn spec_message(serial: &str) -> Builder<HeapAllocator> {
        let mut message = Builder::new_default();
        let mut vm_spec = message.init_root::<commands::common_capnp::vm_spec::Builder<
            '_,
            commands::ch_capnp::vm_config::Owned,
        >>();
        vm_spec.set_id("db.dev.shop");
        let mut labels = vm_spec.reborrow().init_labels();
        labels.set_project("shop");
        labels.set_environment("dev");
        labels.set_vm("db");
        let mut spec = vm_spec.init_spec();
        let mut payload = spec.reborrow().init_payload();
        payload.set_kernel("/k");
        payload.set_initramfs("/i");
        payload.set_cmdline("init=/nix/store/x-system/init");
        let mut volume = spec.init_disks(1).get(0);
        volume.set_role("volume");
        volume.set_serial(serial);
        volume.set_size_mi_b(4);
        volume.set_mount("/var/lib/db");
        message
    }

    #[tokio::test]
    async fn create_vm_dir_creates_directory_and_socket_path() {
        let runtime_dir = PathBuf::from("tests/data/tmp/sockets");
        let result = create_vm_dir(&runtime_dir, "test-vm-001").await.unwrap();
        assert_eq!(
            result.vm_dir,
            PathBuf::from("tests/data/tmp/sockets/test-vm-001")
        );
        assert_eq!(
            result.socket_path,
            PathBuf::from("tests/data/tmp/sockets/test-vm-001/ch-api.sock")
        );
        // Socket file itself is NOT created — CH will create it.
        assert!(!result.socket_path.exists());
        tokio::fs::remove_dir_all(&result.vm_dir).await.unwrap();
    }

    #[tokio::test]
    async fn volumes_live_under_the_vm_key_and_keep_their_data() {
        let volumes = PathBuf::from("tests/data/volumes-kept");
        let _ = std::fs::remove_dir_all(&volumes);

        let first = prepare_volumes(&volumes, "db.dev.shop", [("data", 4)])
            .await
            .unwrap();
        let volume = volumes.join("db.dev.shop").join("data.img");
        assert_eq!(first, [volume.to_str().unwrap()]);
        assert_eq!(std::fs::metadata(&volume).unwrap().len(), 4 * 1024 * 1024);

        // What the guest wrote survives the next start of the VM.
        std::fs::write(&volume, b"postgres data").unwrap();
        prepare_volumes(&volumes, "db.dev.shop", [("data", 4)])
            .await
            .unwrap();
        assert_eq!(std::fs::read(&volume).unwrap(), b"postgres data");

        std::fs::remove_dir_all(&volumes).unwrap();
    }

    #[test]
    fn a_vm_key_that_is_a_path_is_refused() {
        for key in ["", ".", "..", "../escape", "a/b"] {
            assert!(!valid_key(key), "key {key:?} must be refused");
        }
        assert!(valid_key("db.dev.shop"));
    }

    #[test]
    fn a_volume_serial_that_is_not_a_plain_name_is_rejected() {
        for serial in ["", "../etc", "a/b", "this-serial-is-too-long-for-virtio"] {
            let message = spec_message(serial);
            let reader: commands::common_capnp::vm_spec::Reader<
                '_,
                commands::ch_capnp::vm_config::Owned,
            > = message.get_root_as_reader().unwrap();
            assert!(
                CreateVmSpecRef::try_from(reader).is_err(),
                "serial {serial:?} must be rejected"
            );
        }
        let message = spec_message("data");
        let reader: commands::common_capnp::vm_spec::Reader<
            '_,
            commands::ch_capnp::vm_config::Owned,
        > = message.get_root_as_reader().unwrap();
        assert!(CreateVmSpecRef::try_from(reader).is_ok());
    }
}
