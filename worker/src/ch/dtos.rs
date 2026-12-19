use std::net::Ipv4Addr;

use serde::Serialize;
use tracing::debug;

use crate::spec::{LabelsRef, RouteRef};
use crate::vmm::{Ceiling, Spec};

/// The disk image type Cloud Hypervisor reads a raw image as (its API takes
/// the variant name, not the lowercase spelling).
const RAW_IMAGE: &str = "Raw";

/// The virtiofs tag the base image mounts `/nix/store` from
/// (`nix/lib/vm/runtime.nix`).
const STORE_TAG: &str = "store";

/// Bytes per MiB.
const MIB: u64 = 1024 * 1024;

/// virtio-mem hotplug sizes are kept to whole 128 MiB blocks.
const HOTPLUG_BLOCK: u64 = 128 * MIB;

/// Convert a dotted-quad netmask (e.g. `255.0.0.0`) to a CIDR prefix length
/// (e.g. `8`), for the standalone `procurator.pfx=<n>` token the in-image
/// `procurator-netcfg` unit reads.
fn netmask_to_prefix(mask: Ipv4Addr) -> u8 {
    u8::try_from(u32::from_be_bytes(mask.octets()).count_ones())
        .expect("count_ones of IPv4 netmask fits in u8")
}

// ── CH API-facing DTOs ────────────────────────────────────────────────────────
// These types serialise to the JSON body sent to the cloud-hypervisor REST API.
// String fields borrow from the capnp message to avoid extra allocations.

/// Top-level VM configuration sent to `PUT /api/v1/vm.create`.
#[derive(Debug, Clone, Serialize)]
pub struct VmConfigRef<'a> {
    cpus: CpusConfigRef,
    memory: MemoryConfigRef,
    payload: PayloadConfigRef<'a>,
    disks: Vec<DiskConfigRef<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    net: Option<Vec<NetConfigRef<'a>>>,
    /// The worker's store, shared read-only (virtiofs); set at runtime.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fs: Vec<FsConfigRef<'a>>,
    console: ConsoleConfigRef<'a>,
    serial: ConsoleConfigRef<'a>,
    /// The guest channel (`crate::guest`) and systemd's bus; set at runtime.
    #[serde(skip_serializing_if = "Option::is_none")]
    vsock: Option<VsockConfigRef<'a>>,
}

/// Cloud-hypervisor's `VsockConfig`: the guest's connections to host port
/// `p` arrive on the Unix socket `<socket>_<p>`, and the host reaches a
/// guest port through `socket` itself.
#[derive(Debug, Clone, Serialize)]
struct VsockConfigRef<'a> {
    cid: u64,
    socket: &'a str,
}

/// The guest's vsock address; any value from 3 works, each VM has its own device.
const GUEST_CID: u64 = 3;

#[derive(Debug, Clone, Serialize)]
struct CpusConfigRef {
    boot_vcpus: u32,
    max_vcpus: u32,
}

/// `shared` is required by virtiofs; `hotplug_*` give the VM room to grow
/// live up to the worker's ceiling.
#[derive(Debug, Clone, Serialize)]
struct MemoryConfigRef {
    size: u64,
    shared: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    hotplug_method: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hotplug_size: Option<u64>,
}

/// Cloud-hypervisor's `FsConfig`: a virtiofs share served by `virtiofsd`
/// on `socket`.
#[derive(Debug, Clone, Serialize)]
struct FsConfigRef<'a> {
    tag: &'a str,
    socket: &'a str,
    num_queues: u32,
    queue_size: u32,
}

/// A persistent volume (`DiskConfig` in ch.capnp, role `volume`): a sparse
/// file the worker keeps across VM restarts, found by the guest by serial.
#[derive(Debug, Clone, Serialize)]
pub struct DiskConfigRef<'a> {
    /// Set at runtime to the volume's file.
    path: &'a str,
    image_type: &'static str,
    serial: &'a str,
    /// Size of a new volume; not sent to CH.
    #[serde(skip)]
    size_mib: u64,
    /// Where the guest mounts it; not sent to CH.
    #[serde(skip)]
    mount: &'a str,
}

impl<'a> DiskConfigRef<'a> {
    pub fn serial(&self) -> &'a str {
        self.serial
    }

    pub fn size_mib(&self) -> u64 {
        self.size_mib
    }
}

/// Longest virtio-blk serial.
const MAX_SERIAL: usize = 20;

/// A volume serial names a file on the worker, so it must be a plain name.
fn valid_serial(serial: &str) -> bool {
    !serial.is_empty()
        && serial.len() <= MAX_SERIAL
        && serial
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Cloud-hypervisor's `NetConfig`, `tap` and `mac` only: the TAP is a
/// bridge port without an address, and the guest gets its IP from the
/// `procurator.ip=`/`gw=`/`pfx=` cmdline tokens.
#[derive(Debug, Clone, Serialize)]
pub struct NetConfigRef<'a> {
    tap: &'a str,
    mac: &'a str,
}

impl<'a> NetConfigRef<'a> {
    pub fn new(tap: &'a str, mac: &'a str) -> Self {
        Self { tap, mac }
    }
}

/// `mode` is required; `file` is only meaningful when `mode = "File"`.
#[derive(Debug, Clone, Serialize)]
struct ConsoleConfigRef<'a> {
    mode: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<&'a str>,
}

/// What the worker set up for one VM, applied by `finalize_for_runtime`.
#[derive(Debug, Clone)]
pub struct Runtime<'a> {
    ip: Ipv4Addr,
    gateway: Ipv4Addr,
    mask: Ipv4Addr,
    /// One file per volume of the spec, in order.
    volume_paths: &'a [String],
    serial_log: &'a str,
    vsock_socket: &'a str,
    fs_socket: &'a str,
    network: NetConfigRef<'a>,
    ceiling: Ceiling,
}

impl<'a> Runtime<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ip: Ipv4Addr,
        gateway: Ipv4Addr,
        mask: Ipv4Addr,
        volume_paths: &'a [String],
        serial_log: &'a str,
        vsock_socket: &'a str,
        fs_socket: &'a str,
        network: NetConfigRef<'a>,
        ceiling: Ceiling,
    ) -> Self {
        Self {
            ip,
            gateway,
            mask,
            volume_paths,
            serial_log,
            vsock_socket,
            fs_socket,
            network,
            ceiling,
        }
    }
}

impl<'a> VmConfigRef<'a> {
    /// Applies every per-VM setting the worker owns:
    ///
    /// 1. **Cmdline:** appends ` procurator.ip=<ip> procurator.gw=<gw>
    ///    procurator.pfx=<prefix>`, three tokens the in-image
    ///    `procurator-netcfg` unit (`nix/lib/vm/base.nix`) requires
    ///    separately (a CIDR `ip=` leaves the VM without an address).
    /// 2. **Volumes:** each disk points at the worker's file for it.
    /// 3. **Net:** the VM's TAP and MAC.
    /// 4. **Store:** `/nix/store` over virtiofs (tag `store`).
    /// 5. **Hotplug:** CPUs up to the ceiling; memory shared (virtiofs needs
    ///    it) with virtio-mem room up to the ceiling.
    /// 6. **Console / serial:** console off, serial to `serial_log`.
    /// 7. **Vsock:** the guest channel, systemd's bus and the ready signal.
    pub fn finalize_for_runtime(mut self, runtime: Runtime<'a>) -> Self {
        use std::fmt::Write as _;
        let prefix = netmask_to_prefix(runtime.mask);
        let cmdline = &mut self.payload.cmdline;
        let trimmed_len = cmdline.trim_end().len();
        cmdline.truncate(trimmed_len);
        let _ = write!(
            cmdline,
            " procurator.ip={} procurator.gw={} procurator.pfx={prefix}",
            runtime.ip, runtime.gateway
        );

        for (disk, path) in self.disks.iter_mut().zip(runtime.volume_paths) {
            disk.path = path;
        }

        self.net = Some(vec![runtime.network]);
        self.fs = vec![FsConfigRef {
            tag: STORE_TAG,
            socket: runtime.fs_socket,
            num_queues: 1,
            queue_size: 1024,
        }];

        self.cpus.max_vcpus = self.cpus.boot_vcpus.max(runtime.ceiling.cpus());
        let ceiling = runtime.ceiling.memory_mib().saturating_mul(MIB);
        let room = ceiling.saturating_sub(self.memory.size) / HOTPLUG_BLOCK * HOTPLUG_BLOCK;
        self.memory.shared = true;
        if room > 0 {
            self.memory.hotplug_method = Some("VirtioMem");
            self.memory.hotplug_size = Some(room);
        }

        self.console = ConsoleConfigRef {
            mode: "Off",
            file: None,
        };
        self.serial = ConsoleConfigRef {
            mode: "File",
            file: Some(runtime.serial_log),
        };
        self.vsock = Some(VsockConfigRef {
            cid: GUEST_CID,
            socket: runtime.vsock_socket,
        });

        debug!(
            cmdline = %self.payload.cmdline,
            volumes = self.disks.len(),
            max_vcpus = self.cpus.max_vcpus,
            hotplug_size = ?self.memory.hotplug_size,
            "VmConfigRef finalised for runtime"
        );
        self
    }
}

#[derive(Debug, Clone, Serialize)]
struct PayloadConfigRef<'a> {
    kernel: &'a str,
    /// The base image's cmdline; the worker appends its network tokens.
    cmdline: String,
    initramfs: &'a str,
}

fn require_non_empty<'a>(value: &'a str, field: &'static str) -> Result<&'a str, capnp::Error> {
    if value.is_empty() {
        Err(capnp::Error::failed(format!(
            "required field '{field}' is empty"
        )))
    } else {
        Ok(value)
    }
}

/// One volume of a VM spec.
fn read_disk(
    disk: commands::ch_capnp::disk_config::Reader<'_>,
) -> Result<DiskConfigRef<'_>, capnp::Error> {
    match disk.get_role()?.to_str()? {
        "volume" => {}
        other => {
            return Err(capnp::Error::failed(format!(
                "disk role {other:?}: only volumes are attached (the store comes over virtiofs)"
            )));
        }
    }
    let serial = disk.get_serial()?.to_str()?;
    if !valid_serial(serial) {
        return Err(capnp::Error::failed(format!(
            "volume serial must be 1-{MAX_SERIAL} characters of [A-Za-z0-9_-], got {serial:?}"
        )));
    }
    let size_mib = disk.get_size_mi_b();
    if size_mib == 0 {
        return Err(capnp::Error::failed(format!(
            "volume {serial} has no sizeMiB"
        )));
    }
    let mount = disk.get_mount()?.to_str()?;
    if !mount.starts_with('/') {
        return Err(capnp::Error::failed(format!(
            "volume {serial}: mount {mount:?} is not an absolute path"
        )));
    }
    Ok(DiskConfigRef {
        path: "",
        image_type: RAW_IMAGE,
        serial,
        size_mib,
        mount,
    })
}

#[derive(Debug)]
pub struct CreateVmSpecRef<'a> {
    /// The VM's key (`VmSpec.id`): names its directory and volumes.
    id: &'a str,
    labels: LabelsRef<'a>,
    vm_config: VmConfigRef<'a>,
    /// What the ingress routes to the VM (`VmSpec.routes`).
    routes: Vec<RouteRef<'a>>,
}

impl<'a> CreateVmSpecRef<'a> {
    pub fn vm_config(self) -> VmConfigRef<'a> {
        self.vm_config
    }

    pub fn kernel(&self) -> &'a str {
        self.vm_config.payload.kernel
    }

    pub fn initramfs(&self) -> &'a str {
        self.vm_config.payload.initramfs
    }

    /// The store path of the system the cmdline's `init=` boots
    /// (`/nix/store/<hash>-nixos-system-…`, without `/init`).
    fn system_path(&self) -> Option<&str> {
        let init = self
            .vm_config
            .payload
            .cmdline
            .split_whitespace()
            .find_map(|token| token.strip_prefix("init="))?;
        let name = init.strip_prefix("/nix/store/")?;
        let end = name
            .find('/')
            .map_or(init.len(), |at| at + "/nix/store/".len());
        Some(&init[..end])
    }

    pub fn id(&self) -> &'a str {
        self.id
    }

    pub fn labels(&self) -> LabelsRef<'a> {
        self.labels
    }

    pub fn disks(&self) -> &[DiskConfigRef<'a>] {
        &self.vm_config.disks
    }

    pub fn routes(&self) -> &[RouteRef<'a>] {
        &self.routes
    }
}

impl<'a> Spec<'a> for CreateVmSpecRef<'a> {
    fn volumes(&self) -> Vec<(&'a str, &'a str)> {
        self.vm_config
            .disks
            .iter()
            .map(|disk| (disk.serial, disk.mount))
            .collect()
    }

    fn store_paths(&self) -> Vec<&str> {
        let mut paths = vec![self.kernel(), self.initramfs()];
        paths.extend(self.system_path());
        paths
    }
}

impl<'a> TryFrom<commands::common_capnp::vm_spec::Reader<'a, commands::ch_capnp::vm_config::Owned>>
    for CreateVmSpecRef<'a>
{
    type Error = capnp::Error;

    fn try_from(
        reader: commands::common_capnp::vm_spec::Reader<'a, commands::ch_capnp::vm_config::Owned>,
    ) -> Result<Self, Self::Error> {
        let id = require_non_empty(reader.get_id()?.to_str()?, "id")?;
        let labels = LabelsRef::read(reader.get_labels()?)?;
        if !labels.is_key(id) {
            return Err(capnp::Error::failed(format!(
                "spec id {id:?} is not <vm>.<environment>.<project> of its labels"
            )));
        }
        let mut routes = Vec::new();
        for route in reader.get_routes()? {
            routes.push(RouteRef::read(route)?);
        }
        let reader = reader.get_spec()?;
        let cpus = reader.get_cpus()?;
        let memory = reader.get_memory()?;
        let payload = reader.get_payload()?;
        let disks_reader = reader.get_disks()?;
        let mut disks = Vec::with_capacity(disks_reader.len() as usize);
        for disk in disks_reader {
            disks.push(read_disk(disk)?);
        }
        Ok(Self {
            id,
            labels,
            routes,
            vm_config: VmConfigRef {
                cpus: CpusConfigRef {
                    boot_vcpus: cpus.get_boot_vcpus(),
                    max_vcpus: cpus.get_max_vcpus(),
                },
                memory: MemoryConfigRef {
                    size: memory.get_size(),
                    shared: true,
                    hotplug_method: None,
                    hotplug_size: None,
                },
                payload: PayloadConfigRef {
                    kernel: require_non_empty(payload.get_kernel()?.to_str()?, "payload.kernel")?,
                    cmdline: require_non_empty(
                        payload.get_cmdline()?.to_str()?,
                        "payload.cmdline",
                    )?
                    .to_owned(),
                    initramfs: require_non_empty(
                        payload.get_initramfs()?.to_str()?,
                        "payload.initramfs",
                    )?,
                },
                disks,
                net: None,
                fs: Vec::new(),
                console: ConsoleConfigRef {
                    mode: "Off",
                    file: None,
                },
                serial: ConsoleConfigRef {
                    mode: "Off",
                    file: None,
                },
                vsock: None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Ceiling, ConsoleConfigRef, CpusConfigRef, CreateVmSpecRef, MemoryConfigRef, NetConfigRef,
        PayloadConfigRef, Runtime, VmConfigRef,
    };
    use std::net::Ipv4Addr;

    fn make_vm_config<'a>() -> VmConfigRef<'a> {
        VmConfigRef {
            cpus: CpusConfigRef {
                boot_vcpus: 2,
                max_vcpus: 2,
            },
            memory: MemoryConfigRef {
                size: 512 * 1024 * 1024,
                shared: true,
                hotplug_method: None,
                hotplug_size: None,
            },
            payload: PayloadConfigRef {
                kernel: "/path/to/kernel",
                cmdline: "console=ttyS0 init=/nix/store/fake/init".to_string(),
                initramfs: "/path/to/initramfs",
            },
            disks: Vec::new(),
            net: None,
            fs: Vec::new(),
            console: ConsoleConfigRef {
                mode: "Pty",
                file: None,
            },
            serial: ConsoleConfigRef {
                mode: "Tty",
                file: None,
            },
            vsock: None,
        }
    }

    fn finalize(config: VmConfigRef<'_>, ip: Ipv4Addr) -> VmConfigRef<'_> {
        config.finalize_for_runtime(Runtime::new(
            ip,
            Ipv4Addr::new(10, 0, 0, 1),
            Ipv4Addr::new(255, 0, 0, 0),
            &[],
            "/var/log/serial.log",
            "/runtime/vsock.sock",
            "/runtime/fs.sock",
            NetConfigRef::new("tap0", "02:00:00:00:00:01"),
            Ceiling::new(4, 2048),
        ))
    }

    #[test]
    fn finalize_for_runtime_sets_store_hotplug_serial_console_and_net() {
        let finalized = finalize(make_vm_config(), Ipv4Addr::new(10, 0, 0, 2));

        assert_eq!(finalized.cpus.boot_vcpus, 2);
        assert_eq!(finalized.cpus.max_vcpus, 4);
        assert!(finalized.memory.shared);
        assert_eq!(finalized.memory.hotplug_size, Some(1536 * 1024 * 1024));
        assert_eq!(finalized.fs.len(), 1);
        assert_eq!(
            (finalized.fs[0].tag, finalized.fs[0].socket),
            ("store", "/runtime/fs.sock")
        );

        let vsock = finalized.vsock.as_ref().expect("vsock is set at runtime");
        assert_eq!((vsock.cid, vsock.socket), (3, "/runtime/vsock.sock"));

        let net = finalized.net.expect("net should be Some after finalise");
        assert_eq!(net.len(), 1);
        assert_eq!(net[0].tap, "tap0");

        assert_eq!(finalized.console.mode, "Off");
        assert!(finalized.console.file.is_none());
        assert_eq!(finalized.serial.mode, "File");
        assert_eq!(finalized.serial.file, Some("/var/log/serial.log"));
        assert!(
            finalized
                .payload
                .cmdline
                .ends_with(" procurator.ip=10.0.0.2 procurator.gw=10.0.0.1 procurator.pfx=8")
        );
    }

    #[test]
    fn try_from_capnp_builds_create_vm_spec() {
        use capnp::message::Builder;

        let mut builder = Builder::new_default();
        {
            let mut vm_spec =
                builder.init_root::<commands::common_capnp::vm_spec::Builder<
                    '_,
                    commands::ch_capnp::vm_config::Owned,
                >>();
            vm_spec.set_id("web.dev.shop");
            let mut labels = vm_spec.reborrow().init_labels();
            labels.set_project("shop");
            labels.set_environment("dev");
            labels.set_vm("web");
            let mut service = vm_spec.reborrow().init_services(1).get(0);
            service.set_name("web");
            service.set_package("/nix/store/aaaa-web");
            service
                .reborrow()
                .init_command(1)
                .set(0, "/nix/store/aaaa-web/bin/web");
            let mut spec = vm_spec.init_spec();

            let mut cpus = spec.reborrow().init_cpus();
            cpus.set_boot_vcpus(4);
            cpus.set_max_vcpus(4);
            spec.reborrow().init_memory().set_size(1024 * 1024 * 1024);
            let mut payload = spec.reborrow().init_payload();
            payload.set_kernel("/boot/vmlinux");
            payload.set_cmdline("console=ttyS0 init=/nix/store/fake/init");
            payload.set_initramfs("/boot/initramfs.img");
            let mut disk = spec.reborrow().init_disks(1).get(0);
            disk.set_role("volume");
            disk.set_serial("data");
            disk.set_size_mi_b(64);
            disk.set_mount("/var/lib/web");
        }

        let reader = builder
            .get_root_as_reader::<commands::common_capnp::vm_spec::Reader<'_, commands::ch_capnp::vm_config::Owned>>()
            .expect("failed to get reader");

        let spec = CreateVmSpecRef::try_from(reader).expect("try_from should succeed");

        assert_eq!(spec.kernel(), "/boot/vmlinux");
        assert_eq!(spec.initramfs(), "/boot/initramfs.img");
        assert_eq!(spec.system_path(), Some("/nix/store/fake"));
        assert_eq!(spec.labels().key(), "web.dev.shop");
        assert_eq!(
            (spec.disks()[0].serial(), spec.disks()[0].size_mib()),
            ("data", 64)
        );

        let vm = spec.vm_config();
        assert_eq!(vm.cpus.boot_vcpus, 4);
        assert_eq!(vm.memory.size, 1024 * 1024 * 1024);
        assert_eq!(
            vm.payload.cmdline,
            "console=ttyS0 init=/nix/store/fake/init"
        );
        assert!(vm.net.is_none());
    }

    #[test]
    fn netmask_to_prefix_common_masks() {
        assert_eq!(super::netmask_to_prefix(Ipv4Addr::BROADCAST), 32);
        assert_eq!(super::netmask_to_prefix(Ipv4Addr::new(255, 255, 0, 0)), 16);
        assert_eq!(
            super::netmask_to_prefix(Ipv4Addr::new(255, 255, 255, 0)),
            24
        );
        assert_eq!(super::netmask_to_prefix(Ipv4Addr::UNSPECIFIED), 0);
    }

    /// Regression guard (2026-04-20): a CIDR `procurator.ip=<ip>/<pfx>`
    /// makes the in-image `procurator-netcfg` unit fail, since it reads
    /// `procurator.pfx=` separately, and the VM comes up without an IP.
    #[test]
    fn finalize_emits_three_separate_tokens_no_cidr() {
        let mut config = make_vm_config();
        config.payload.cmdline = "BASE".to_string();

        let finalized = finalize(config, Ipv4Addr::new(10, 0, 0, 11));

        assert_eq!(
            finalized.payload.cmdline,
            "BASE procurator.ip=10.0.0.11 procurator.gw=10.0.0.1 procurator.pfx=8"
        );
    }
}
