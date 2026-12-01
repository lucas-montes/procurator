use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use tokio::process::{Child, Command};
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::ch::dtos::{DiskRole, NetConfigRef};
use crate::ch::tap::Tap;
use crate::guest::GuestChannel;
use crate::ingress::IngressRoute;
use crate::vmm::{CreateCommand, Error as VmError, Factory as VmFactory};

use super::{client::Client, dtos::CreateVmSpecRef, handle::Handle, ip_allocator::IpAllocator};

/// Mode of a VM's writable root disk copy: read and write for the worker only.
const WRITABLE_DISK_MODE: u32 = 0o600;

/// The structure responsible to spin up vm managed with cloud hypervisor. We need the socket and the binary to be able to call and communicate
/// with the child processes. We also need to have a bridge name to be able to attach the TAP interfaces to it. I don't really mind cloning it,
/// even if maybe using an Arc would be better? Not, sure, some path we need to modify them to add the uuid to identify each vmm/vm, but not the
/// binary path nor the `bridge_name`. Also instead of cloning them I should have a function that returns a hadnle, which whil hold the logic
/// to make the vm do stuff?
#[derive(Debug, Clone)]
pub struct Factory {
    runtime_dir: PathBuf,
    state_dir: PathBuf,
    ch_binary: PathBuf,
    bridge_name: String,
    /// Gateway IP pushed into the guest via the `procurator.gw=` cmdline
    /// token. Must be the address the host bridge (`bridge_name`) carries.
    bridge_gateway: Ipv4Addr,
    ip_allocator: IpAllocator,
    artifact_sources: Vec<String>,
    guest_log_bytes: usize,
}

impl Factory {
    pub fn new(config: Config, db: crate::database::Database) -> Self {
        //TODO: I don't like this, but as we don't have an interface and I don't really know what the interafce should look like, let it be
        // I'll make it more generic once the ArtifactsResolver thing is also generic and implemented here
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
            bridge_name: config.bridge_name,
            bridge_gateway: config.bridge_gateway,
            ip_allocator,
            artifact_sources: config.artifact_sources,
            guest_log_bytes: config.guest_log_bytes,
        }
    }
}

#[derive(Debug)]
enum Error {
    ArtifactsMissing(String),
    InvalidPathUtf8 {
        field: String,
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

    fn create_id() -> String {
        Uuid::now_v7().to_string()
    }

    async fn create_vm(
        &self,
        spec: Self::CreateVmSpec<'_>,
    ) -> Result<CreateCommand<Self>, VmError> {
        let vm_id = Self::create_id();

        info!(
            vm_id = %vm_id,
            kernel = %spec.kernel(),
            initramfs = %spec.initramfs(),
            disks = spec.disks().len(),
            runtime_dir = %self.runtime_dir.display(),
            state_dir = %self.state_dir.display(),
            ch_binary = %self.ch_binary.display(),
            bridge_name = %self.bridge_name,
            artifact_sources = self.artifact_sources.len(),
            "starting VM creation"
        );

        let vm_dir = create_vm_dir(&self.runtime_dir, &vm_id).await?;
        debug!(vm_id = %vm_id, vm_dir = %vm_dir.vm_dir.display(), "VM directory created");

        let cleanup = VmDirCleanup::new(&vm_dir.vm_dir);
        let volumes_dir = self.state_dir.join("volumes");
        let artifacts =
            prepare_artifacts::<LocalArtifactResolver>(&vm_dir.vm_dir, &volumes_dir, &spec).await?;

        debug!(
            vm_id = %vm_id,
            kernel = %spec.kernel(),
            initramfs = %spec.initramfs(),
            serial_log = %artifacts.serial_log.display(),
            disks = ?artifacts.disk_paths(),
            "artifacts prepared"
        );

        // Let the kernel assign automatically the TAP name for now and let's see what happens
        // let tap_name = tap_name_from_id(&vm_id);
        // let tap = Tap::new(Some(&tap_name))
        let tap = Tap::new(None)
            .map_err(Error::from)?
            .persist()
            .map_err(Error::from)?
            .attach_to_bridge(self.bridge_name.clone())
            .await
            .map_err(Error::from)?;

        let tap_name = tap.name();

        debug!(%vm_id, %tap_name, "tap create and attached to bridge");

        // we pass vm_id only to debug if something goes wrong
        let child = spawn_cloud_hypervisor(&vm_id, &vm_dir, &self.ch_binary).await?;

        let lease = self
            .ip_allocator
            .reserve(&vm_id)
            .await
            .map_err(|err| VmError::Internal(err.to_string()))?;

        debug!(
            vm_id = %vm_id,
            ip = %lease.ip(),
            mask = %lease.mask(),
            mac = %lease.mac(),
            "static IP lease reserved"
        );

        let vm_leased_ip = lease.ip().to_string();
        let routes = spec
            .routes()
            .iter()
            .map(|route| IngressRoute::new(route.host(), route.service(), route.port()))
            .collect();

        // The guest agent's logs and health checks. A VM without one still runs.
        let vsock_socket = vm_dir.vm_dir.join("vsock.sock");
        let guest = match GuestChannel::listen(&vsock_socket, self.guest_log_bytes) {
            Ok(guest) => Some(guest),
            Err(err) => {
                warn!(vm_id = %vm_id, error = %err, "guest channel unavailable: no logs or health checks");
                None
            }
        };
        let vsock_socket = vsock_socket.to_str().ok_or_else(|| {
            VmError::Internal(format!(
                "non UTF-8 VM directory {}",
                vm_dir.vm_dir.display()
            ))
        })?;

        // The capnp payload carries the image-specific base cmdline produced
        // by the flake's `artifacts` derivation (kernel params + `init=`
        // with the NixOS toplevel hash). `finalize_for_runtime` layers all
        // per-VM mutations on top in a single pass.
        let vm_config = spec.vm_config().finalize_for_runtime(
            *lease.ip(),
            self.bridge_gateway,
            *lease.mask(),
            artifacts.disk_paths(),
            artifacts.serial_log(),
            vsock_socket,
            NetConfigRef::new(&tap_name, lease.mac()),
        );

        let client = Client::new(vm_dir.socket_path, vm_id.as_str());

        client.create(&vm_config).await.map_err(|e| {
            error!(vm_id = %vm_id, ?e, "vm.create API call failed");
            VmError::ProcessFailed(format!("vm.create API call failed: {e}"))
        })?;

        info!(vm_id = %vm_id, "vm.create succeeded — VM is ready to boot");

        cleanup.disarm();
        let handle = Handle::new(
            client,
            child,
            vm_dir.vm_dir,
            artifacts.root_disk,
            tap,
            vm_id.clone(),
            self.ip_allocator.clone(),
            vm_leased_ip,
            guest,
            routes,
        );
        Ok(CreateCommand::new(handle, vm_id))
    }
}

#[derive(Debug, Deserialize)]
pub struct Config {
    binary_path: PathBuf,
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
    #[serde(default)]
    artifact_sources: Vec<String>, //TODO: this hsould probably come from the ArtifactsResolver or something
    /// How much of each VM's journal is kept for `readLogs`, in bytes.
    #[serde(default = "default_guest_log_bytes")]
    guest_log_bytes: usize,
}

fn default_guest_log_bytes() -> usize {
    1 << 20
}

impl Config {
    pub fn state_db_path(&self) -> std::path::PathBuf {
        self.state_dir.join("worker.sqlite")
    }
}

struct VmDir {
    vm_dir: PathBuf,
    socket_path: PathBuf,
}

/// Removes a VM directory when dropped armed: on every failure between
/// creating it and handing it to the VM's handle. Errors are only logged;
/// the creation error is what the caller reports.
/// Why: each attempt copies the root disk (GBs) into it; without this, the
/// retries of a failing creation fill the runtime dir.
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

/// Creates the per-VM working directory under `<runtime_dir>/<vm_id>/`
/// and returns `(vm_dir, socket_path)`.
///
/// The directory layout:
/// ```text
/// <runtime_dir>/<vm_id>/
/// ├── ch-api.sock   (created later by CH)
/// ├── root.img      (writable copy, created in step 2)
/// └── serial.log    (created later by CH)
/// ```
async fn create_vm_dir(runtime_dir: &Path, vm_id: &str) -> Result<VmDir, VmError> {
    let vm_dir = runtime_dir.join(vm_id);
    debug!(vm_id = %vm_id, vm_dir = %vm_dir.display(), "creating VM directory");
    if let Err(err) = tokio::fs::create_dir_all(&vm_dir).await {
        error!(
            vm_id = %vm_id,
            runtime_dir = %runtime_dir.display(),
            ?err,
            "Failed creating runtime VM directory"
        );
        return Err(VmError::Internal(format!(
            "failed to create VM dir {}",
            vm_dir.display()
        )));
    }

    let socket_path = vm_dir.join("ch-api.sock");
    debug!(vm_dir = %vm_dir.display(), socket = %socket_path.display(), "VM directory created");
    Ok(VmDir {
        vm_dir,
        socket_path,
    })
}

trait ArtifactsResolver {
    async fn fetch(source_path: &Path, destination: &Path) -> Result<(), VmError>;
    async fn verify(path: &Path) -> Result<(), VmError>;
}

// TODO: maybe only used for tests, therefor move it to the test part?
struct LocalArtifactResolver;

/// Make the store path `path` exist here, substituting it from the host's
/// substituters. Why: a deployment's boot files were built on the CI host, so
/// a worker usually has to fetch them from the cache first.
async fn substitute(path: &Path) -> Result<(), VmError> {
    // Why: boot files are paths inside a store path (`…-initrd/initrd`);
    // what can be realised is the store path itself.
    let store_path: PathBuf = path.components().take(4).collect();
    let output = Command::new("nix-store")
        .arg("--realise")
        .arg(&store_path)
        .output()
        .await
        .map_err(|e| VmError::Internal(format!("cannot run nix-store: {e}")))?;
    if output.status.success() && path.exists() {
        return Ok(());
    }
    Err(Error::ArtifactsMissing(format!(
        "cannot substitute {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    ))
    .into())
}

impl ArtifactsResolver for LocalArtifactResolver {
    async fn fetch(source_path: &Path, destination: &Path) -> Result<(), VmError> {
        if !source_path.exists() && source_path.starts_with("/nix/store") {
            substitute(source_path).await?;
        }
        if !source_path.exists() {
            error!(
                source = %source_path.display(),
                destination = %destination.display(),
                "artifact source missing during fetch"
            );
            return Err(Error::ArtifactsMissing(format!(
                "artifact not found locally: {}",
                source_path.display()
            ))
            .into());
        }

        debug!(
            source = %source_path.display(),
            destination = %destination.display(),
            "copying artifact"
        );

        tokio::fs::copy(source_path, destination)
            .await
            .map_err(|e| {
                error!(
                    source = %source_path.display(),
                    destination = %destination.display(),
                    ?e,
                    "artifact copy failed"
                );
                VmError::Internal(format!(
                    "failed to copy artifact {} → {}: {e}",
                    source_path.display(),
                    destination.display()
                ))
            })?;

        // Why: the copy keeps the store's read-only mode, and the VM writes
        // to its root disk; cloud-hypervisor runs as the worker's user, so
        // the owner needs write access.
        tokio::fs::set_permissions(
            destination,
            std::fs::Permissions::from_mode(WRITABLE_DISK_MODE),
        )
        .await
        .map_err(|e| {
            VmError::Internal(format!(
                "failed to make {} writable: {e}",
                destination.display()
            ))
        })?;

        debug!(
            source = %source_path.display(),
            destination = %destination.display(),
            "artifact copy completed"
        );

        Ok(())
    }

    async fn verify(path: &Path) -> Result<(), VmError> {
        if !path.exists() {
            // Why: kernel and initrd come from the CI's build, like the disk.
            if path.starts_with("/nix/store") {
                return substitute(path).await;
            }
            error!(path = %path.display(), "required artifact path missing");
            return Err(Error::ArtifactsMissing(format!(
                "artifact not found locally: {}",
                path.display()
            ))
            .into());
        }
        debug!(path = %path.display(), "artifact path exists");
        Ok(())
    }
}

/// What a VM boots from, prepared on this worker.
struct Artifacts {
    /// One path per disk of the spec, in order, as cloud-hypervisor opens it.
    disk_paths: Vec<String>,
    /// The per-VM copy of the root disk (format 1), for backups.
    root_disk: Option<PathBuf>,
    serial_log: PathBuf,
}

impl Artifacts {
    fn disk_paths(&self) -> &[String] {
        &self.disk_paths
    }

    fn serial_log(&self) -> &str {
        self.serial_log
            .to_str()
            .ok_or_else(|| Error::InvalidPathUtf8 {
                field: "serial_log".to_string(),
                path: self.serial_log.display().to_string(),
            })
            .expect("let's deal with that shit later")
    }
}

/// A VM key names a directory of volumes, so it must be a plain name.
fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key != "."
        && key != ".."
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn utf8(path: PathBuf, field: &str) -> Result<String, VmError> {
    path.into_os_string().into_string().map_err(|path| {
        Error::InvalidPathUtf8 {
            field: field.to_string(),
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
    tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(WRITABLE_DISK_MODE))
        .await
        .map_err(|e| VmError::Internal(format!("failed to chmod {}: {e}", path.display())))?;
    info!(volume = %path.display(), size_mib, "volume created");
    Ok(())
}

/// Verifies that kernel and initramfs exist locally (read-only access),
/// then prepares each disk by role:
/// - root: copied into the VM directory (writable);
/// - store: used in place from the store, read-only, substituted if missing;
/// - volume: `<volumes_dir>/<vm key>/<serial>.img`, created once and kept.
async fn prepare_artifacts<A: ArtifactsResolver>(
    vm_dir: &Path,
    volumes_dir: &Path,
    spec: &CreateVmSpecRef<'_>,
) -> Result<Artifacts, VmError> {
    A::verify(Path::new(spec.kernel())).await?;
    A::verify(Path::new(spec.initramfs())).await?;

    let mut disk_paths = Vec::with_capacity(spec.disks().len());
    let mut root_disk = None;
    for disk in spec.disks() {
        let path = match disk.role() {
            DiskRole::Root => {
                let source = Path::new(disk.source());
                A::verify(source).await?;
                let copy = vm_dir.join("root.img");
                A::fetch(source, &copy).await?;
                root_disk = Some(copy.clone());
                copy
            }
            DiskRole::Store => {
                A::verify(Path::new(disk.source())).await?;
                PathBuf::from(disk.source())
            }
            DiskRole::Volume => {
                if !valid_key(spec.id()) {
                    return Err(VmError::Internal(format!(
                        "VM key {:?} can't name a volume directory",
                        spec.id()
                    )));
                }
                // The serial was checked when the spec was read.
                let serial = disk.serial().unwrap_or_default();
                let file = volumes_dir.join(spec.id()).join(format!("{serial}.img"));
                ensure_volume(&file, disk.size_mib()).await?;
                file
            }
        };
        disk_paths.push(utf8(path, "disk")?);
    }

    let serial_log = vm_dir.join("serial.log");

    debug!(
        kernel = %spec.kernel(),
        initramfs = %spec.initramfs(),
        serial_log = %serial_log.display(),
        disks = ?disk_paths,
        "artifacts prepared"
    );

    Ok(Artifacts {
        disk_paths,
        root_disk,
        serial_log,
    })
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

//TODO: need to add cleanup for the files and dir created
#[cfg(test)]
mod tests {
    use capnp::message::{Builder, HeapAllocator};
    use std::path::{Path, PathBuf};

    use crate::ch::dtos::CreateVmSpecRef;

    use super::{ArtifactsResolver, LocalArtifactResolver, create_vm_dir, prepare_artifacts};
    use crate::ch::dtos::DiskRole;

    use std::sync::Once;
    use tracing_subscriber::{EnvFilter, fmt};

    static TRACING_INIT: Once = Once::new();

    fn build_vm_spec_message(
        root_disk: &str,
        kernel: &str,
        initramfs: &str,
    ) -> Builder<HeapAllocator> {
        let mut message = Builder::new_default();
        let mut vm_spec =
            message.init_root::<commands::common_capnp::vm_spec::Builder<commands::ch_capnp::vm_config::Owned>>();
        let mut vm_cfg = vm_spec.reborrow().init_spec();

        {
            let mut cpus = vm_cfg.reborrow().init_cpus();
            cpus.set_boot_vcpus(1);
            cpus.set_max_vcpus(1);
        }

        {
            let mut memory = vm_cfg.reborrow().init_memory();
            memory.set_size(512 * 1024 * 1024);
        }

        {
            let mut payload = vm_cfg.reborrow().init_payload();
            payload.set_kernel(kernel);
            payload
                .set_cmdline("console=ttyS0 root=/dev/vda rw init=/nix/store/fake-toplevel/init");
            payload.set_initramfs(initramfs);
        }

        {
            let mut disks = vm_cfg.reborrow().init_disks(1);
            let mut disk = disks.reborrow().get(0);
            disk.set_path(root_disk);
        }

        {
            let mut console = vm_cfg.reborrow().init_console();
            console.set_mode("Off");
        }

        {
            let mut serial = vm_cfg.reborrow().init_serial();
            serial.set_mode("Tty");
        }

        message
    }

    fn vm_spec_from_message<'a>(message: &'a Builder<HeapAllocator>) -> CreateVmSpecRef<'a> {
        let reader: commands::common_capnp::vm_spec::Reader<
            'a,
            commands::ch_capnp::vm_config::Owned,
        > = message
            .get_root_as_reader()
            .expect("capnp root reader should be available");
        CreateVmSpecRef::try_from(reader).expect("CreateVmSpecRef conversion should succeed")
    }

    /// Creates a temp dir with fake kernel, initramfs and root disk files.
    /// Returns `(temp_dir_guard, kernel_path, initramfs_path, root_disk_path)`.
    fn create_fake_artifacts(tmp: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let kernel = tmp.join("kernel");
        let initramfs = tmp.join("initramfs");
        let root_disk = tmp.join("root.img");

        std::fs::write(&kernel, b"fake-kernel").unwrap();
        std::fs::write(&initramfs, b"fake-initramfs").unwrap();
        std::fs::write(&root_disk, b"fake-root-disk").unwrap();

        (kernel, initramfs, root_disk)
    }

    fn init_tracing() {
        TRACING_INIT.call_once(|| {
            let _ = fmt()
                .with_env_filter(EnvFilter::new("debug"))
                .with_test_writer()
                .try_init();
        });
    }

    /// A missing artifact is refused: a path outside the store is never
    /// substituted, and a store path nothing provides cannot be realised.
    #[tokio::test]
    async fn a_missing_artifact_is_refused_when_nothing_can_provide_it() {
        init_tracing();
        let destination = std::env::temp_dir().join(format!("artifact-{}", std::process::id()));
        let outside = Path::new("/nonexistent/procurator-artifact");
        assert!(
            LocalArtifactResolver::fetch(outside, &destination)
                .await
                .is_err()
        );
        let unknown = Path::new("/nix/store/00000000000000000000000000000000-procurator-missing");
        assert!(
            LocalArtifactResolver::fetch(unknown, &destination)
                .await
                .is_err()
        );
        assert!(!destination.exists(), "nothing was copied");
    }

    #[tokio::test]
    async fn create_vm_dir_creates_directory_and_socket_path() {
        init_tracing();
        let runtime_dir = PathBuf::from("tests/data/tmp/sockets");

        let vm_id = "test-vm-001";
        let result = create_vm_dir(&runtime_dir, vm_id).await.unwrap();

        assert_eq!(
            result.vm_dir.to_str(),
            Some("tests/data/tmp/sockets/test-vm-001")
        );
        assert_eq!(
            result.socket_path,
            PathBuf::from("tests/data/tmp/sockets/test-vm-001/ch-api.sock")
        );
        // Socket file itself is NOT created — CH will create it.
        assert!(!result.socket_path.exists());
        tokio::fs::remove_dir_all(&result.vm_dir)
            .await
            .expect("cleanup should succeed");
    }

    #[tokio::test]
    async fn prepare_artifacts_copies_disk_and_verifies_ro_files() {
        init_tracing();
        let tmp = PathBuf::from("tests/data");
        let (kernel, initramfs, root_disk) = create_fake_artifacts(&tmp);
        let vm_dir = tmp.join("vm-artifacts-test");
        std::fs::create_dir_all(&vm_dir).unwrap();

        let message = build_vm_spec_message(
            root_disk.to_str().unwrap(),
            kernel.to_str().unwrap(),
            initramfs.to_str().unwrap(),
        );
        let spec = vm_spec_from_message(&message);

        let result =
            prepare_artifacts::<LocalArtifactResolver>(&vm_dir, &tmp.join("volumes"), &spec)
                .await
                .unwrap();

        // Writable disk is a copy inside vm_dir.
        let copy = result.root_disk.as_ref().expect("a root disk copy");
        assert_eq!(copy, &vm_dir.join("root.img"));
        assert_eq!(result.disk_paths, [copy.to_str().unwrap()]);
        assert!(copy.exists());
        assert_eq!(std::fs::read(copy).unwrap(), b"fake-root-disk");

        // Serial log path is defined but not yet created.
        assert_eq!(result.serial_log, vm_dir.join("serial.log"));
        assert!(!result.serial_log.exists());
    }

    /// A format 2 spec: a store image and one volume, keyed `key`.
    fn build_release_spec_message(
        key: &str,
        store: &str,
        kernel: &str,
        initramfs: &str,
        volume_serial: &str,
    ) -> Builder<HeapAllocator> {
        let mut message = build_vm_spec_message(store, kernel, initramfs);
        {
            let mut vm_spec = message
                .get_root::<commands::common_capnp::vm_spec::Builder<commands::ch_capnp::vm_config::Owned>>()
                .unwrap();
            vm_spec.set_id(key);
            let mut disks = vm_spec.get_spec().unwrap().init_disks(2);
            let mut disk = disks.reborrow().get(0);
            disk.set_path(store);
            disk.set_role("store");
            let mut volume = disks.get(1);
            volume.set_role("volume");
            volume.set_serial(volume_serial);
            volume.set_size_mi_b(4);
        }
        message
    }

    #[tokio::test]
    async fn prepare_artifacts_uses_the_store_in_place_and_keeps_volumes() {
        init_tracing();
        let tmp = PathBuf::from("tests/data/release-disks");
        std::fs::create_dir_all(&tmp).unwrap();
        let (kernel, initramfs, store) = create_fake_artifacts(&tmp);
        let vm_dir = tmp.join("vm");
        let volumes = tmp.join("volumes");
        let _ = std::fs::remove_dir_all(&volumes);
        std::fs::create_dir_all(&vm_dir).unwrap();

        let message = build_release_spec_message(
            "all",
            store.to_str().unwrap(),
            kernel.to_str().unwrap(),
            initramfs.to_str().unwrap(),
            "db-data",
        );
        let spec = vm_spec_from_message(&message);
        assert_eq!(spec.disks()[0].role(), DiskRole::Store);
        assert_eq!(spec.disks()[1].role(), DiskRole::Volume);

        let first = prepare_artifacts::<LocalArtifactResolver>(&vm_dir, &volumes, &spec)
            .await
            .unwrap();
        let volume = volumes.join("all").join("db-data.img");
        assert_eq!(
            first.disk_paths,
            [store.to_str().unwrap(), volume.to_str().unwrap()],
            "the store image is used in place, the volume lives under the VM key"
        );
        assert!(first.root_disk.is_none());
        assert!(!vm_dir.join("root.img").exists(), "nothing is copied");
        assert_eq!(std::fs::metadata(&volume).unwrap().len(), 4 * 1024 * 1024);

        // What the guest wrote survives the next start of the VM.
        std::fs::write(&volume, b"postgres data").unwrap();
        prepare_artifacts::<LocalArtifactResolver>(&vm_dir, &volumes, &spec)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&volume).unwrap(), b"postgres data");

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_volume_serial_that_is_not_a_plain_name_is_rejected() {
        for serial in ["", "../etc", "a/b", "this-serial-is-too-long-for-virtio"] {
            let message = build_release_spec_message("all", "/s", "/k", "/i", serial);
            let reader: commands::common_capnp::vm_spec::Reader<
                '_,
                commands::ch_capnp::vm_config::Owned,
            > = message.get_root_as_reader().unwrap();
            assert!(
                CreateVmSpecRef::try_from(reader).is_err(),
                "serial {serial:?} must be rejected"
            );
        }
    }

    #[tokio::test]
    async fn prepare_artifacts_refuses_a_vm_key_that_is_a_path() {
        init_tracing();
        let tmp = PathBuf::from("tests/data/bad-key");
        std::fs::create_dir_all(&tmp).unwrap();
        let (kernel, initramfs, store) = create_fake_artifacts(&tmp);
        let message = build_release_spec_message(
            "../escape",
            store.to_str().unwrap(),
            kernel.to_str().unwrap(),
            initramfs.to_str().unwrap(),
            "data",
        );
        let spec = vm_spec_from_message(&message);
        let result =
            prepare_artifacts::<LocalArtifactResolver>(&tmp, &tmp.join("volumes"), &spec).await;
        assert!(result.is_err());
        assert!(!tmp.join("escape").exists());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[tokio::test]
    async fn prepare_artifacts_fails_when_kernel_missing() {
        init_tracing();
        let tmp = PathBuf::from("tests/data");
        let (_kernel, initramfs, root_disk) = create_fake_artifacts(&tmp);
        let vm_dir = tmp.join("vm-kernel-missing");
        std::fs::create_dir_all(&vm_dir).unwrap();

        let message = build_vm_spec_message(
            root_disk.to_str().unwrap(),
            "/nonexistent/kernel",
            initramfs.to_str().unwrap(),
        );
        let spec = vm_spec_from_message(&message);

        let result =
            prepare_artifacts::<LocalArtifactResolver>(&vm_dir, &tmp.join("volumes"), &spec).await;
        assert!(result.is_err());
    }
}
