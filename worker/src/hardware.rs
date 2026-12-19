//! The host's hardware, for `Worker.inventory` (plan T25): BIOS (DMI), CPU,
//! physical NICs (sysfs, plus the ethtool ioctl for firmware), disks
//! (sysfs, plus `smartctl` when present and permitted), LLDP neighbours
//! (`lldpcli` when present) and where power readings come from. Anything
//! missing or refused is "unknown", never an error.

use std::collections::BTreeSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

/// How long `lldpcli`, `smartctl` or `ipmitool` may take.
const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
/// RAPL's package-0 energy counter.
pub const RAPL_ENERGY: &str = "/sys/class/powercap/intel-rapl:0/energy_uj";
/// Its wrap-around point.
pub const RAPL_RANGE: &str = "/sys/class/powercap/intel-rapl:0/max_energy_range_uj";

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Hardware {
    bios_vendor: String,
    bios_version: String,
    bios_date: String,
    cpu_model: String,
    cores: u32,
    threads: u32,
    nics: Vec<Nic>,
    disks: Vec<Disk>,
    /// `rapl`, `ipmi` or `unknown`: where `WorkerMetrics.powerWatts` comes from.
    power: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct Nic {
    name: String,
    mac: String,
    driver: String,
    firmware: String,
    /// Mb/s; 0: unknown (link down, or a virtual NIC).
    speed_mbps: u32,
    /// `up`, `down`, … (`operstate`).
    state: String,
    /// The LLDP neighbour: its system name and port; empty: none seen.
    neighbor: String,
    neighbor_port: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct Disk {
    name: String,
    model: String,
    size_bytes: u64,
    /// `passed`, `failed` or `unknown`.
    smart: &'static str,
}

impl Hardware {
    /// Reads everything it can.
    pub async fn read() -> Self {
        let (cpu_model, cores, threads) = cpu(&read("/proc/cpuinfo"));
        let mut nics = nics();
        neighbors(&mut nics).await;
        let mut disks = disks();
        for disk in &mut disks {
            disk.smart = smart(&disk.name).await;
        }
        Self {
            bios_vendor: read("/sys/class/dmi/id/bios_vendor"),
            bios_version: read("/sys/class/dmi/id/bios_version"),
            bios_date: read("/sys/class/dmi/id/bios_date"),
            cpu_model,
            cores,
            threads,
            nics,
            disks,
            power: power_source().await,
        }
    }

    /// Changes whenever the inventory would answer differently; 0 before
    /// the first read.
    #[must_use]
    pub fn version(&self) -> u64 {
        if *self == Self::default() {
            return 0;
        }
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }

    #[must_use]
    pub fn power(&self) -> &'static str {
        self.power
    }

    /// Writes it as `Common.Hardware`.
    pub fn write(&self, mut out: commands::common_capnp::hardware::Builder<'_>) {
        out.set_bios_vendor(self.bios_vendor.as_str());
        out.set_bios_version(self.bios_version.as_str());
        out.set_bios_date(self.bios_date.as_str());
        out.set_cpu_model(self.cpu_model.as_str());
        out.set_cores(self.cores);
        out.set_threads(self.threads);
        out.set_power(self.power);
        let mut list = out
            .reborrow()
            .init_nics(u32::try_from(self.nics.len()).unwrap_or(u32::MAX));
        for (index, nic) in (0..).zip(&self.nics) {
            let mut entry = list.reborrow().get(index);
            entry.set_name(nic.name.as_str());
            entry.set_mac(nic.mac.as_str());
            entry.set_driver(nic.driver.as_str());
            entry.set_firmware(nic.firmware.as_str());
            entry.set_speed_mbps(nic.speed_mbps);
            entry.set_state(nic.state.as_str());
            entry.set_neighbor(nic.neighbor.as_str());
            entry.set_neighbor_port(nic.neighbor_port.as_str());
        }
        let mut list = out.init_disks(u32::try_from(self.disks.len()).unwrap_or(u32::MAX));
        for (index, disk) in (0..).zip(&self.disks) {
            let mut entry = list.reborrow().get(index);
            entry.set_name(disk.name.as_str());
            entry.set_model(disk.model.as_str());
            entry.set_size_bytes(disk.size_bytes);
            entry.set_smart(disk.smart);
        }
    }
}

/// A sysfs or procfs file, trimmed; empty when unreadable.
fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).map_or_default(|text| String::from(text.trim()))
}

/// `(model, cores, threads)` from `/proc/cpuinfo`.
fn cpu(cpuinfo: &str) -> (String, u32, u32) {
    let mut model = "";
    let mut threads = 0u32;
    let mut cores = BTreeSet::new();
    let mut physical = "";
    for line in cpuinfo.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "processor" => threads += 1,
            "model name" if model.is_empty() => model = value.trim(),
            "physical id" => physical = value.trim(),
            "core id" => {
                cores.insert((physical, value.trim()));
            }
            _ => {}
        }
    }
    let cores = match u32::try_from(cores.len()).unwrap_or(u32::MAX) {
        0 => threads,
        counted => counted,
    };
    (String::from(model), cores, threads)
}

/// The NICs with a device behind them (no bridges, TAPs or loopback).
fn nics() -> Vec<Nic> {
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    let mut nics: Vec<Nic> = entries
        .flatten()
        .filter(|entry| entry.path().join("device").exists())
        .map(|entry| {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let driver = std::fs::read_link(path.join("device/driver"))
                .ok()
                .and_then(|link| {
                    link.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            Nic {
                firmware: firmware(&name),
                mac: read(path.join("address")),
                driver,
                speed_mbps: read(path.join("speed")).parse().unwrap_or(0),
                state: read(path.join("operstate")),
                neighbor: String::new(),
                neighbor_port: String::new(),
                name,
            }
        })
        .collect();
    nics.sort_by(|left, right| left.name.cmp(&right.name));
    nics
}

/// `ETHTOOL_GDRVINFO`'s firmware version; empty when the driver says none.
fn firmware(name: &str) -> String {
    const SIOCETHTOOL: libc::c_ulong = 0x8946;
    const ETHTOOL_GDRVINFO: u32 = 3;
    /// `struct ethtool_drvinfo`: `cmd`, `driver[32]`, `version[32]`,
    /// `fw_version[32]`, `bus_info[32]`, `erom_version[32]`,
    /// `reserved2[12]`, then five `u32`.
    #[repr(C)]
    struct DrvInfo {
        cmd: u32,
        driver: [u8; 32],
        version: [u8; 32],
        fw_version: [u8; 32],
        bus_info: [u8; 32],
        erom_version: [u8; 32],
        reserved2: [u8; 12],
        counts: [u32; 5],
    }
    #[repr(C)]
    struct IfReq {
        name: [u8; 16],
        data: *mut DrvInfo,
        padding: [u8; 16],
    }
    if name.len() >= 16 {
        return String::new();
    }
    let mut info = DrvInfo {
        cmd: ETHTOOL_GDRVINFO,
        driver: [0; 32],
        version: [0; 32],
        fw_version: [0; 32],
        bus_info: [0; 32],
        erom_version: [0; 32],
        reserved2: [0; 12],
        counts: [0; 5],
    };
    let mut request = IfReq {
        name: [0; 16],
        data: &raw mut info,
        padding: [0; 16],
    };
    request.name[..name.len()].copy_from_slice(name.as_bytes());
    // SAFETY: a datagram socket only for the ioctl, closed right after; the
    // request points at `info`, which outlives the call.
    let answered = unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        if socket < 0 {
            return String::new();
        }
        let answered = libc::ioctl(socket, SIOCETHTOOL, &raw mut request);
        libc::close(socket);
        answered
    };
    if answered < 0 {
        return String::new();
    }
    let end = info
        .fw_version
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(32);
    String::from_utf8_lossy(&info.fw_version[..end]).into_owned()
}

/// Fills each NIC's LLDP neighbour from `lldpcli -f json show neighbors`.
async fn neighbors(nics: &mut [Nic]) {
    let Some(output) = tool("lldpcli", &["-f", "json", "show", "neighbors"]).await else {
        return;
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&output) else {
        return;
    };
    // `interface` is an object for one neighbour and a list for several.
    let interfaces = match &json["lldp"]["interface"] {
        serde_json::Value::Array(list) => list.iter().collect(),
        object @ serde_json::Value::Object(_) => vec![object],
        _ => Vec::new(),
    };
    for interface in interfaces {
        let Some(entries) = interface.as_object() else {
            continue;
        };
        for (name, neighbor) in entries {
            let Some(nic) = nics.iter_mut().find(|nic| &nic.name == name) else {
                continue;
            };
            if let Some((system, _)) = neighbor["chassis"]
                .as_object()
                .and_then(|chassis| chassis.iter().next())
            {
                nic.neighbor.clone_from(system);
            }
            let port = &neighbor["port"];
            nic.neighbor_port = port["descr"]
                .as_str()
                .or_else(|| port["id"]["value"].as_str())
                .map_or_default(String::from);
        }
    }
}

/// Block devices that are disks (no loop, RAM, device-mapper, optical).
fn disks() -> Vec<Disk> {
    let Ok(entries) = std::fs::read_dir("/sys/block") else {
        return Vec::new();
    };
    let mut disks: Vec<Disk> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let virtual_device = ["loop", "ram", "zram", "dm-", "nbd", "sr", "md"]
                .iter()
                .any(|prefix| name.starts_with(prefix));
            if virtual_device {
                return None;
            }
            let path = entry.path();
            let sectors: u64 = read(path.join("size")).parse().unwrap_or(0);
            Some(Disk {
                model: read(path.join("device/model")),
                size_bytes: sectors * 512,
                smart: "unknown",
                name,
            })
        })
        .collect();
    disks.sort_by(|left, right| left.name.cmp(&right.name));
    disks
}

/// `smartctl -H`'s verdict; unknown without the tool or the rights.
async fn smart(disk: &str) -> &'static str {
    let device = format!("/dev/{disk}");
    let Some(output) = tool("smartctl", &["-H", "-j", &device]).await else {
        return "unknown";
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&output) else {
        return "unknown";
    };
    match json["smart_status"]["passed"].as_bool() {
        Some(true) => "passed",
        Some(false) => "failed",
        None => "unknown",
    }
}

/// RAPL when its counter is readable, else IPMI DCMI when it answers.
async fn power_source() -> &'static str {
    if std::fs::read_to_string(RAPL_ENERGY).is_ok() {
        return "rapl";
    }
    if ipmi_watts().await.is_some() {
        return "ipmi";
    }
    "unknown"
}

/// `ipmitool dcmi power reading`'s instantaneous watts.
pub async fn ipmi_watts() -> Option<f32> {
    let output = tool("ipmitool", &["dcmi", "power", "reading"]).await?;
    let text = String::from_utf8_lossy(&output);
    text.lines()
        .find(|line| line.contains("Instantaneous power reading"))
        .and_then(|line| line.split(':').nth(1))
        .and_then(|value| value.split_whitespace().next())
        .and_then(|watts| watts.parse().ok())
}

/// A tool's stdout, when it is on the PATH and quick enough. Its exit
/// status is ignored: `smartctl` reports a failing disk through it.
async fn tool(name: &str, args: &[&str]) -> Option<Vec<u8>> {
    let run = Command::new(name).args(args).kill_on_drop(true).output();
    let output = timeout(TOOL_TIMEOUT, run).await.ok()?.ok()?;
    Some(output.stdout)
}
