//! `ServiceRuntime` over systemd's D-Bus API.
//!
//! - **Units:** each service is a transient unit `<name>.service` in
//!   `procurator.slice`, described as `procurator: <name>` (how `units`
//!   finds them), restarted by systemd when it fails (`Restart=on-failure`),
//!   with its secrets set as credentials (`SetCredential`, in memory).
//! - **Stable config path:** `${config}` in a command becomes
//!   `/run/procurator/<name>/config` (under the user's runtime directory
//!   for a user manager), a link to the service's config store
//!   path. A short transient oneshot swaps the link (`ln -sfn`), so the
//!   same code runs on a host and in a VM, where the runtime cannot write
//!   files itself.
//! - **Volumes:** a transient oneshot formats a fresh volume (ext4) and
//!   mounts it by its virtio serial.
//! - **Connections:** a host's system bus (`system`), the user's own
//!   manager (`session`, for development), or a VM's systemd over vsock
//!   (`vsock`, the base image's `systemd-stdio-bridge` on port 5000).

use std::borrow::Cow;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::{Stream, StreamExt as _};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{Connection, MatchRule, MessageStream};

use crate::proxies::{ManagerProxy, ServiceProxy, UnitProxy};
use crate::runtime::{
    Action, Reload, RuntimeError, ServiceRuntime, UnitMetrics, UnitSpec, UnitStatus,
};
use crate::vsock;

/// What `units` looks for in a unit's description.
const MARK: &str = "procurator: ";
/// The token in a command that becomes the stable config path.
const CONFIG_TOKEN: &str = "${config}";
/// `ln` on a NixOS host and in the base image.
const LN: &str = "/run/current-system/sw/bin/ln";
/// A shell on a NixOS host and in the base image.
const SH: &str = "/run/current-system/sw/bin/sh";
/// Formats a volume that holds no filesystem yet, then mounts it: `$1` the
/// device, `$2` where.
const MOUNT_SCRIPT: &str = "set -e
udevadm wait --timeout=10 \"$1\" || udevadm settle
blkid -p \"$1\" >/dev/null 2>&1 || mkfs.ext4 -q \"$1\"
mkdir -p \"$2\"
mountpoint -q \"$2\" || mount -o noatime \"$1\" \"$2\"
";
/// How long a start or stop job may take (systemd's own stop default).
const JOB_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a stopped unit may take to unload.
const UNLOAD_TIMEOUT: Duration = Duration::from_secs(5);
/// systemd's error for a unit that is not loaded.
const NO_SUCH_UNIT: &str = "org.freedesktop.systemd1.NoSuchUnit";

/// One systemd, reached over one D-Bus connection.
#[derive(Debug)]
pub struct Systemd {
    connection: Connection,
    manager: ManagerProxy<'static>,
    /// Where this systemd puts `RuntimeDirectory=`: `/run`, or the user's
    /// runtime directory for a user manager.
    run: String,
    /// Numbers the config-link oneshots, whose names must not repeat.
    links: AtomicU64,
}

impl Systemd {
    /// The host's systemd, on the system bus.
    ///
    /// # Errors
    ///
    /// When the bus cannot be reached.
    pub async fn system() -> Result<Self, RuntimeError> {
        Self::over(Connection::system().await?, String::from("/run")).await
    }

    /// The user's own systemd, on the session bus.
    ///
    /// # Errors
    ///
    /// When the bus cannot be reached or `XDG_RUNTIME_DIR` is not set.
    pub async fn session() -> Result<Self, RuntimeError> {
        let run = std::env::var("XDG_RUNTIME_DIR")
            .map_err(|_| RuntimeError::Spec(String::from("XDG_RUNTIME_DIR is not set")))?;
        Self::over(Connection::session().await?, run).await
    }

    /// The systemd of the VM whose vsock socket is `socket`, through the
    /// base image's bridge on `port`.
    ///
    /// # Errors
    ///
    /// When the socket cannot be reached, the VM refuses the port, or the
    /// bus handshake fails.
    pub async fn vsock(socket: &Path, port: u32) -> Result<Self, RuntimeError> {
        let stream = vsock::connect(socket, port).await?;
        let connection = zbus::connection::Builder::socket(stream).build().await?;
        Self::over(connection, String::from("/run")).await
    }

    async fn over(connection: Connection, run: String) -> Result<Self, RuntimeError> {
        let manager = ManagerProxy::new(&connection).await?;
        // Why: systemd sends JobRemoved only to subscribed clients.
        manager.subscribe().await?;
        Ok(Self {
            connection,
            manager,
            run,
            links: AtomicU64::new(0),
        })
    }

    /// Runs the job `call` starts and waits for its end.
    async fn job<F>(&self, unit: &str, call: F) -> Result<(), RuntimeError>
    where
        F: Future<Output = zbus::Result<OwnedObjectPath>>,
    {
        // Why before the call: the job can end before the call returns.
        let mut removed = self.manager.receive_job_removed().await?;
        let job = call.await?;
        let ended = async {
            while let Some(signal) = removed.next().await {
                let args = signal.args()?;
                if *args.job() == *job {
                    return Ok::<_, RuntimeError>((*args.result()).to_owned());
                }
            }
            Err(RuntimeError::Timeout(unit.to_owned()))
        };
        match tokio::time::timeout(JOB_TIMEOUT, ended).await {
            Err(_) => Err(RuntimeError::Timeout(unit.to_owned())),
            Ok(Ok(result)) if result == "done" => Ok(()),
            Ok(Ok(result)) => Err(RuntimeError::Job(unit.to_owned(), result)),
            Ok(Err(error)) => Err(error),
        }
    }

    /// Points `name`'s stable config path at `config`.
    async fn link(&self, name: &str, config: &str) -> Result<(), RuntimeError> {
        let directory = format!("procurator/{name}");
        self.oneshot(
            &format!("config-{name}"),
            &format!("{MARK}config link of {name}"),
            vec![(
                LN,
                vec!["ln", "-sfn", config, "${RUNTIME_DIRECTORY}/config"],
                false,
            )],
            vec![
                ("RuntimeDirectory", Value::from(vec![directory.as_str()])),
                ("RuntimeDirectoryPreserve", Value::from("yes")),
            ],
        )
        .await
    }

    /// Runs `exec` once as a transient oneshot named after `what`, and
    /// waits for it.
    async fn oneshot(
        &self,
        what: &str,
        description: &str,
        exec: Vec<(&str, Vec<&str>, bool)>,
        extra: Vec<(&str, Value<'_>)>,
    ) -> Result<(), RuntimeError> {
        let number = self.links.fetch_add(1, Ordering::Relaxed);
        let unit = format!("procurator-{what}-{number}.service");
        let mut properties = vec![
            ("Description", Value::from(description)),
            ("Type", Value::from("oneshot")),
            ("ExecStart", Value::from(exec)),
        ];
        properties.extend(extra);
        self.reset(&unit).await?;
        let linked = self
            .job(
                &unit,
                self.manager
                    .start_transient_unit(&unit, "replace", &properties, &[]),
            )
            .await;
        if linked.is_err() {
            // Why: a failed oneshot would stay loaded for nothing.
            self.reset(&unit).await?;
        }
        linked
    }

    /// Starts `unit`; it must not be loaded.
    async fn start(&self, unit: &UnitSpec<'_>) -> Result<(), RuntimeError> {
        let name = unit.name();
        let Some((program, _)) = unit.command().split_first() else {
            return Err(RuntimeError::Spec(format!("{name}: empty command")));
        };
        let link = self.stable_path(name);
        let argv: Vec<Cow<'_, str>> = unit
            .command()
            .iter()
            .map(|arg| {
                if arg.contains(CONFIG_TOKEN) {
                    Cow::Owned(arg.replace(CONFIG_TOKEN, &link))
                } else {
                    Cow::Borrowed(*arg)
                }
            })
            .collect();
        let argv: Vec<&str> = argv.iter().map(AsRef::as_ref).collect();
        let credentials: Vec<(&str, &[u8])> = unit
            .credentials()
            .iter()
            .map(|credential| (credential.name(), credential.value()))
            .collect();
        let service = unit_name(name);
        let properties = [
            ("Description", Value::from(format!("{MARK}{name}"))),
            ("Slice", Value::from("procurator.slice")),
            ("Type", Value::from("exec")),
            ("Restart", Value::from("on-failure")),
            ("ExecStart", Value::from(vec![(*program, argv, false)])),
            ("SetCredential", Value::from(credentials)),
        ];
        self.reset(&service).await?;
        self.job(
            &service,
            self.manager
                .start_transient_unit(&service, "replace", &properties, &[]),
        )
        .await
    }

    /// Unloads `unit` if it failed: a failed transient unit stays loaded
    /// under its name, and a new one cannot take it.
    async fn reset(&self, unit: &str) -> Result<(), RuntimeError> {
        match self.manager.reset_failed_unit(unit).await {
            Err(error) if !is_no_such_unit(&error) => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// The stable config path of service `name`.
    fn stable_path(&self, name: &str) -> String {
        format!("{}/procurator/{name}/config", self.run)
    }

    /// Waits until `unit` is no longer loaded.
    async fn unloaded(&self, unit: &str) -> Result<(), RuntimeError> {
        let deadline = tokio::time::Instant::now() + UNLOAD_TIMEOUT;
        loop {
            match self.manager.get_unit(unit).await {
                Err(error) if is_no_such_unit(&error) => return Ok(()),
                Err(error) => return Err(error.into()),
                Ok(_) => self.reset(unit).await?,
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(RuntimeError::Timeout(unit.to_owned()));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The object path of `unit`, or `None` when it is not loaded.
    async fn path(&self, unit: &str) -> Result<Option<OwnedObjectPath>, RuntimeError> {
        match self.manager.get_unit(unit).await {
            Ok(path) => Ok(Some(path)),
            Err(error) if is_no_such_unit(&error) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

impl ServiceRuntime for Systemd {
    async fn apply(&self, unit: &UnitSpec<'_>, action: Action) -> Result<(), RuntimeError> {
        if let Some(config) = unit.config() {
            self.link(unit.name(), config).await?;
        }
        match (action, unit.reload()) {
            (Action::Start, _) => self.start(unit).await,
            (Action::Restart, _) | (Action::Reload, Reload::Restart) => {
                self.stop(unit.name()).await?;
                self.start(unit).await
            }
            (Action::Reload, Reload::Signal(signal)) => Ok(self
                .manager
                .kill_unit(&unit_name(unit.name()), "main", signal)
                .await?),
        }
    }

    async fn stop(&self, name: &str) -> Result<(), RuntimeError> {
        let unit = unit_name(name);
        match self
            .job(&unit, self.manager.stop_unit(&unit, "replace"))
            .await
        {
            Err(RuntimeError::Bus(error)) if is_no_such_unit(&error) => return Ok(()),
            result => result?,
        }
        self.unloaded(&unit).await
    }

    async fn status(&self, name: &str) -> Result<Option<UnitStatus>, RuntimeError> {
        let unit = unit_name(name);
        let Some(path) = self.path(&unit).await? else {
            return Ok(None);
        };
        let proxy = UnitProxy::builder(&self.connection)
            .path(path)?
            .build()
            .await?;
        Ok(Some(UnitStatus::new(
            unit,
            proxy.active_state().await?,
            proxy.sub_state().await?,
        )))
    }

    async fn units(&self) -> Result<Vec<UnitStatus>, RuntimeError> {
        Ok(self
            .manager
            .list_units()
            .await?
            .into_iter()
            .filter_map(|row| {
                let (name, description, active, sub) = row.into_parts();
                (name.ends_with(".service")
                    && description.starts_with(MARK)
                    && !name.starts_with("procurator-"))
                .then(|| UnitStatus::new(name, active, sub))
            })
            .collect())
    }

    async fn metrics(&self, name: &str) -> Result<UnitMetrics, RuntimeError> {
        let unit = unit_name(name);
        let Some(path) = self.path(&unit).await? else {
            return Err(RuntimeError::Job(unit, String::from("not loaded")));
        };
        let service = ServiceProxy::builder(&self.connection)
            .path(path)?
            .build()
            .await?;
        Ok(UnitMetrics::new(
            service.cpu_usage_nsec().await?,
            service.memory_current().await?,
            service.memory_peak().await?,
            service.ip_ingress_bytes().await?,
            service.ip_egress_bytes().await?,
            service.io_read_bytes().await?,
            service.io_write_bytes().await?,
            service.tasks_current().await?,
            service.n_restarts().await?,
        )
        .with_outcome(
            service.ip_ingress_packets().await?,
            service.ip_egress_packets().await?,
            service.result().await?,
            service.exec_main_status().await?,
        ))
    }

    async fn mount_volume(&self, serial: &str, mount: &str) -> Result<(), RuntimeError> {
        let device = format!("/dev/disk/by-id/virtio-{serial}");
        self.oneshot(
            &format!("volume-{serial}"),
            &format!("{MARK}volume {serial} at {mount}"),
            vec![(
                SH,
                vec!["sh", "-c", MOUNT_SCRIPT, "sh", &device, mount],
                false,
            )],
            vec![(
                "Environment",
                Value::from(vec!["PATH=/run/current-system/sw/bin"]),
            )],
        )
        .await
    }

    async fn subscribe(&self) -> Result<impl Stream<Item = String> + use<>, RuntimeError> {
        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .path_namespace("/org/freedesktop/systemd1/unit")?
            .build();
        let stream = MessageStream::for_match_rule(rule, &self.connection, None).await?;
        Ok(stream.filter_map(|message| {
            futures::future::ready(message.ok().and_then(|message| {
                message
                    .header()
                    .path()
                    .and_then(|path| path.as_str().rsplit('/').next().map(unescape))
            }))
        }))
    }
}

/// `<name>.service`.
fn unit_name(name: &str) -> String {
    format!("{name}.service")
}

/// Whether systemd answered "no such unit".
fn is_no_such_unit(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::MethodError(name, _, _) if name.as_str() == NO_SUCH_UNIT)
}

/// A unit name from the last element of its object path, where systemd
/// writes each byte outside `[A-Za-z0-9]` as `_xx` (hex).
fn unescape(element: &str) -> String {
    let bytes = element.as_bytes();
    let mut name = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[index], hex) {
            (b'_', Some(byte)) => {
                name.push(byte);
                index += 3;
            }
            (byte, _) => {
                name.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&name).into_owned()
}
