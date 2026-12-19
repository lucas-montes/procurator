//! Network devices (plan T26, D7): routers and switches from platform
//! config, polled over SNMP with net-snmp's `snmpget` and `snmpbulkwalk`
//! (on the control plane's PATH from the Nix module). Each device's
//! credentials come from a file of its own (TOML: `version = "2c"` with
//! `community`, or `version = "3"` with `user`, `level`, and the
//! `auth_*`/`priv_*` protocol and password). They reach the tools through
//! a private `snmp.conf`, never through the command line. Nothing runs when
//! no device is configured.

use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use tokio::process::Command;
use tokio::time::timeout;

use crate::dto::{NodeEvent, NodeMessenger};
use crate::metrics::Store;

/// How long one SNMP tool run may take.
const TOOL_TIMEOUT: Duration = Duration::from_secs(10);

// The objects read, numeric (no MIB files needed).
const SYS_DESCR: &str = ".1.3.6.1.2.1.1.1.0";
const SYS_NAME: &str = ".1.3.6.1.2.1.1.5.0";
const IF_DESCR: &str = ".1.3.6.1.2.1.2.2.1.2";
const IF_OPER_STATUS: &str = ".1.3.6.1.2.1.2.2.1.8";
const IF_IN_ERRORS: &str = ".1.3.6.1.2.1.2.2.1.14";
const IF_OUT_ERRORS: &str = ".1.3.6.1.2.1.2.2.1.20";
const IF_NAME: &str = ".1.3.6.1.2.1.31.1.1.1.1";
const IF_HC_IN_OCTETS: &str = ".1.3.6.1.2.1.31.1.1.1.6";
const IF_HC_OUT_OCTETS: &str = ".1.3.6.1.2.1.31.1.1.1.10";
const IF_HIGH_SPEED: &str = ".1.3.6.1.2.1.31.1.1.1.15";
const LLDP_LOC_PORT_DESC: &str = ".1.0.8802.1.1.2.1.3.7.1.4";
const LLDP_REM_PORT_ID: &str = ".1.0.8802.1.1.2.1.4.1.1.7";
const LLDP_REM_PORT_DESC: &str = ".1.0.8802.1.1.2.1.4.1.1.8";
const LLDP_REM_SYS_NAME: &str = ".1.0.8802.1.1.2.1.4.1.1.9";

/// One device in the control plane's config.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceEntry {
    name: String,
    /// `host` or `host:port` (UDP, default 161).
    address: String,
    /// Its credentials file.
    credentials: PathBuf,
}

/// A credentials file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    version: String,
    #[serde(default)]
    community: Option<String>,
    #[serde(default)]
    user: Option<String>,
    /// `noAuthNoPriv`, `authNoPriv` or `authPriv`.
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    auth_protocol: Option<String>,
    #[serde(default)]
    auth_password: Option<String>,
    #[serde(default)]
    priv_protocol: Option<String>,
    #[serde(default)]
    priv_password: Option<String>,
}

impl Credentials {
    /// The `snmp.conf` lines that select them.
    fn conf(&self) -> Result<String, String> {
        let line = |key: &str, value: &Option<String>| {
            value
                .as_deref()
                .map_or_default(|value| format!("{key} {value}\n"))
        };
        match self.version.as_str() {
            "2c" => match &self.community {
                Some(community) => Ok(format!("defVersion 2c\ndefCommunity {community}\n")),
                None => Err(String::from("version 2c needs a community")),
            },
            "3" if self.user.is_some() => Ok(format!(
                "defVersion 3\n{}{}{}{}{}{}",
                line("defSecurityName", &self.user),
                line("defSecurityLevel", &self.level),
                line("defAuthType", &self.auth_protocol),
                line("defAuthPassphrase", &self.auth_password),
                line("defPrivType", &self.priv_protocol),
                line("defPrivPassphrase", &self.priv_password),
            )),
            "3" => Err(String::from("version 3 needs a user")),
            other => Err(format!("unknown SNMP version {other}")),
        }
    }
}

/// What one poll found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    name: String,
    address: String,
    /// `up`, `unreachable` (no answer) or `misconfigured` (credentials).
    state: &'static str,
    /// Why it is not up.
    error: String,
    descr: String,
    sys_name: String,
    /// Unix seconds.
    polled_at: i64,
    ports: Vec<DevicePort>,
}

/// One interface, with its LLDP neighbour when the device sees one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DevicePort {
    index: u32,
    name: String,
    descr: String,
    /// `up`, `down`, `testing`, … (`ifOperStatus`).
    status: String,
    speed_mbps: u64,
    in_octets: u64,
    out_octets: u64,
    in_errors: u64,
    out_errors: u64,
    neighbor: String,
    neighbor_port: String,
}

impl Device {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn polled_at(&self) -> i64 {
        self.polled_at
    }

    #[must_use]
    pub fn ports(&self) -> &[DevicePort] {
        &self.ports
    }

    /// Writes it as `Master.DeviceNode`.
    pub fn write(&self, mut out: commands::master_capnp::device_node::Builder<'_>) {
        out.set_name(self.name.as_str());
        out.set_address(self.address.as_str());
        out.set_state(self.state);
        out.set_error(self.error.as_str());
        out.set_descr(self.descr.as_str());
        out.set_sys_name(self.sys_name.as_str());
        out.set_polled_at(self.polled_at);
        let mut list = out.init_ports(u32::try_from(self.ports.len()).unwrap_or(u32::MAX));
        for (index, port) in (0..).zip(&self.ports) {
            port.write(list.reborrow().get(index));
        }
    }
}

impl DevicePort {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    #[must_use]
    pub fn speed_mbps(&self) -> u64 {
        self.speed_mbps
    }

    #[must_use]
    pub fn in_octets(&self) -> u64 {
        self.in_octets
    }

    #[must_use]
    pub fn out_octets(&self) -> u64 {
        self.out_octets
    }

    #[must_use]
    pub fn in_errors(&self) -> u64 {
        self.in_errors
    }

    #[must_use]
    pub fn out_errors(&self) -> u64 {
        self.out_errors
    }

    /// Writes it as `Common.DevicePort`.
    pub fn write(&self, mut out: commands::common_capnp::device_port::Builder<'_>) {
        out.set_index(self.index);
        out.set_name(self.name.as_str());
        out.set_descr(self.descr.as_str());
        out.set_status(self.status.as_str());
        out.set_speed_mbps(self.speed_mbps);
        out.set_in_octets(self.in_octets);
        out.set_out_octets(self.out_octets);
        out.set_in_errors(self.in_errors);
        out.set_out_errors(self.out_errors);
        out.set_neighbor(self.neighbor.as_str());
        out.set_neighbor_port(self.neighbor_port.as_str());
    }

}

/// Polls `devices` every `interval`, keeps each round in `history` and hands
/// it to the node, until the node is gone. `runtime` holds the private
/// `snmp.conf` files.
pub async fn run(
    devices: Vec<DeviceEntry>,
    interval: Duration,
    runtime: PathBuf,
    (messenger, history): (NodeMessenger, Option<Store>),
) {
    if devices.is_empty() {
        return;
    }
    if let Err(error) = private_dir(&runtime) {
        tracing::error!(%error, path = %runtime.display(), "devices: no private directory; not polling");
        return;
    }
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let polled = futures::future::join_all(
            devices
                .iter()
                .enumerate()
                .map(|(at, entry)| poll(entry, runtime.join(at.to_string()))),
        )
        .await;
        for device in &polled {
            if device.state != "up" {
                tracing::warn!(device = %device.name, state = device.state, error = %device.error, "device not polled");
            }
        }
        if let Some(store) = &history
            && let Err(error) = store.record_devices(&polled).await
        {
            tracing::warn!(%error, "device counters not stored");
        }
        if messenger.request(NodeEvent::Devices(polled)).await.is_err() {
            return;
        }
    }
}

/// A directory only this process's user may enter.
fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

/// One device, read once. `conf_dir` gets its `snmp.conf` while it runs.
async fn poll(entry: &DeviceEntry, conf_dir: PathBuf) -> Device {
    let mut device = Device {
        name: entry.name.clone(),
        address: entry.address.clone(),
        state: "up",
        polled_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX)),
        ..Device::default()
    };
    let conf = match std::fs::read_to_string(&entry.credentials)
        .map_err(|error| error.to_string())
        .and_then(|text| toml::from_str::<Credentials>(&text).map_err(|error| error.to_string()))
        .and_then(|credentials| credentials.conf())
    {
        Ok(conf) => conf,
        Err(error) => {
            device.state = "misconfigured";
            device.error = format!("{}: {error}", entry.credentials.display());
            return device;
        }
    };
    if let Err(error) = write_conf(&conf_dir, &conf) {
        device.state = "misconfigured";
        device.error = error.to_string();
        return device;
    }
    let read = Snmp {
        address: &entry.address,
        conf_dir: &conf_dir,
    }
    .read(&mut device)
    .await;
    if let Err(error) = read {
        device.state = "unreachable";
        device.error = error;
    }
    // Why removed each time: credentials stay on disk only while in use.
    let _ = std::fs::remove_dir_all(&conf_dir);
    device
}

fn write_conf(dir: &Path, conf: &str) -> std::io::Result<()> {
    private_dir(dir)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(dir.join("snmp.conf"))?;
    file.write_all(conf.as_bytes())
}

/// The tools, pointed at one device.
struct Snmp<'a> {
    address: &'a str,
    conf_dir: &'a Path,
}

impl Snmp<'_> {
    /// Fills `device` from the system group, the interface tables and
    /// LLDP-MIB.
    async fn read(&self, device: &mut Device) -> Result<(), String> {
        let system = self.run("snmpget", &[SYS_DESCR, SYS_NAME]).await?;
        for (oid, value) in rows(&system) {
            match oid {
                SYS_DESCR => device.descr = value,
                SYS_NAME => device.sys_name = value,
                _ => {}
            }
        }
        let mut ports: Vec<DevicePort> = Vec::new();
        for column in [
            IF_DESCR,
            IF_OPER_STATUS,
            IF_IN_ERRORS,
            IF_OUT_ERRORS,
            IF_NAME,
            IF_HC_IN_OCTETS,
            IF_HC_OUT_OCTETS,
            IF_HIGH_SPEED,
        ] {
            // Why tolerated: a device without the 64-bit table still has the rest.
            let Ok(walked) = self.run("snmpbulkwalk", &[column]).await else {
                continue;
            };
            for (oid, value) in rows(&walked) {
                let Some(index) = suffix(oid, column).and_then(|rest| rest.parse::<u32>().ok())
                else {
                    continue;
                };
                let at = if let Some(at) = ports.iter().position(|port| port.index == index) {
                    at
                } else {
                    ports.push(DevicePort {
                        index,
                        ..DevicePort::default()
                    });
                    ports.len() - 1
                };
                let port = &mut ports[at];
                let number = || value.parse::<u64>().unwrap_or(0);
                match column {
                    IF_DESCR => port.descr = value,
                    IF_NAME => port.name = value,
                    IF_OPER_STATUS => port.status = oper_status(&value),
                    IF_IN_ERRORS => port.in_errors = number(),
                    IF_OUT_ERRORS => port.out_errors = number(),
                    IF_HC_IN_OCTETS => port.in_octets = number(),
                    IF_HC_OUT_OCTETS => port.out_octets = number(),
                    IF_HIGH_SPEED => port.speed_mbps = number(),
                    _ => {}
                }
            }
        }
        for port in &mut ports {
            if port.name.is_empty() {
                port.name.clone_from(&port.descr);
            }
        }
        self.neighbors(&mut ports).await;
        ports.sort_by_key(|port| port.index);
        device.ports = ports;
        Ok(())
    }

    /// Puts each LLDP neighbour on the port the device saw it on: its local
    /// port number as the interface index, else by description.
    async fn neighbors(&self, ports: &mut [DevicePort]) {
        let mut local: Vec<(u32, String)> = Vec::new();
        if let Ok(walked) = self.run("snmpbulkwalk", &[LLDP_LOC_PORT_DESC]).await {
            for (oid, value) in rows(&walked) {
                if let Some(number) =
                    suffix(oid, LLDP_LOC_PORT_DESC).and_then(|rest| rest.parse().ok())
                {
                    local.push((number, value));
                }
            }
        }
        for (column, field) in [
            (LLDP_REM_SYS_NAME, 0),
            (LLDP_REM_PORT_DESC, 1),
            (LLDP_REM_PORT_ID, 2),
        ] {
            let Ok(walked) = self.run("snmpbulkwalk", &[column]).await else {
                continue;
            };
            for (oid, value) in rows(&walked) {
                // Index: time mark, local port number, remote index.
                let Some(number) = suffix(oid, column)
                    .and_then(|rest| rest.split('.').nth(1))
                    .and_then(|number| number.parse::<u32>().ok())
                else {
                    continue;
                };
                let description = local
                    .iter()
                    .find(|(at, _)| *at == number)
                    .map(|(_, description)| description.as_str());
                let Some(port) = ports.iter_mut().find(|port| {
                    port.index == number
                        || description.is_some_and(|description| {
                            port.descr == description || port.name == description
                        })
                }) else {
                    continue;
                };
                match field {
                    0 => port.neighbor = value,
                    1 => port.neighbor_port = value,
                    _ if port.neighbor_port.is_empty() => port.neighbor_port = value,
                    _ => {}
                }
            }
        }
    }

    /// One tool's output, numeric OIDs and bare values.
    async fn run(&self, tool: &str, oids: &[&str]) -> Result<String, String> {
        let output = Command::new(tool)
            .args(["-On", "-Oq", "-Oe", "-Ot", self.address])
            .args(oids)
            .env("SNMPCONFPATH", self.conf_dir)
            .env("MIBS", "")
            .env("MIBDIRS", "")
            .kill_on_drop(true)
            .output();
        let output = timeout(TOOL_TIMEOUT, output)
            .await
            .map_err(|_| format!("{tool}: no answer within {}s", TOOL_TIMEOUT.as_secs()))?
            .map_err(|error| format!("{tool}: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "{tool}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        String::from_utf8(output.stdout).map_err(|error| format!("{tool}: {error}"))
    }
}

/// `(oid, value)` per line of `-On -Oq` output; quotes dropped, and the
/// "no such object" answers skipped.
fn rows(output: &str) -> impl Iterator<Item = (&str, String)> {
    output.lines().filter_map(|line| {
        let (oid, value) = line.split_once(' ')?;
        let value = value.trim();
        if value.starts_with("No Such") || value.starts_with("No more") {
            return None;
        }
        let value = value
            .strip_prefix('"')
            .and_then(|inner| inner.strip_suffix('"'))
            .unwrap_or(value);
        Some((oid, String::from(value)))
    })
}

/// What follows `column.` in `oid`.
fn suffix<'o>(oid: &'o str, column: &str) -> Option<&'o str> {
    oid.strip_prefix(column)?.strip_prefix('.')
}

/// `ifOperStatus` as a word.
fn oper_status(value: &str) -> String {
    String::from(match value {
        "1" => "up",
        "2" => "down",
        "3" => "testing",
        "5" => "dormant",
        "6" => "notPresent",
        "7" => "lowerLayerDown",
        _ => "unknown",
    })
}
