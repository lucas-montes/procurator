//! Control-plane startup configuration with Nix-declared worker inventory.
//!
//! The TOML file is rendered by `nix/modules/control-plane.nix`. The `workers`
//! array carries the deterministic worker inventory (see
//! `crate::registry::DeclaredWorker`); it is validated fail-fast at startup,
//! mirroring `worker/src/config.rs`. Every value comes from the file: there
//! are no defaults here. The `log` section is read by `crate::logging`.

use std::{
    fmt::{Display, Formatter},
    net::SocketAddr,
    path::Path,
};

use serde::Deserialize;

use super::cost::CostConfig;
use super::deployments::DeploymentsConfig;
use super::devices::DeviceEntry;
use super::facts::{FactRules, FactRulesError};
use super::metrics::MetricsConfig;
use super::people::{Directory, DirectoryError};
use super::registry::{DeclaredWorker, RegistryError, WorkerId};

/// One Nix-declared worker.
///
/// One `[[workers]]` table: `id = "..."`, `labels = [...]` and optional
/// `addr = "..."`. `addr` is informational only in pull mode (see
/// `DeclaredWorker`), kept for logs, status views, and a future push
/// transport.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerEntry {
    /// Worker id, matching the worker's `worker_id`.
    id: String,
    /// Informational deployment address hint from Nix, if any.
    addr: Option<String>,
    /// Scheduling labels from Nix (reserved for a later scheduler plan).
    labels: Vec<String>,
}

impl WorkerEntry {
    /// Converts into the T01 registry inventory type.
    ///
    /// # Errors
    ///
    /// Returns `RegistryError::EmptyId` when `id` is empty or whitespace-only.
    fn into_declared(self) -> Result<DeclaredWorker, RegistryError> {
        let mut declared = DeclaredWorker::new(WorkerId::new(self.id)?);
        if let Some(addr) = self.addr {
            declared = declared.with_addr_hint(addr);
        }
        if !self.labels.is_empty() {
            declared = declared.with_labels(self.labels);
        }
        Ok(declared)
    }
}

/// Control-plane startup configuration.
#[derive(Debug, Deserialize)]
pub struct Config {
    /// Human-readable name for this control-plane node.
    hostname: String,
    /// Address the Cap'n Proto `Master` listener binds to.
    addr: SocketAddr,
    /// Deterministic worker inventory.
    workers: Vec<WorkerEntry>,
    /// Period of the state log lines (see `context/specs/log-events.md`).
    state_log_interval_millis: std::num::NonZeroU64,
    /// How often each registered worker's samples are pulled
    /// (`metrics(since)`); it also feeds `cp status`, so history or not.
    metrics_pull_interval_millis: std::num::NonZeroU64,
    /// Metric history (`src/metrics/`); none: no history is kept.
    metrics: Option<MetricsConfig>,
    /// Profiles and the cache (`src/deployments/`); none: publishing is
    /// refused.
    deployments: Option<DeploymentsConfig>,
    /// The directory file (`src/people/`, JSON from the Nix module); none:
    /// an empty directory.
    directory: Option<std::path::PathBuf>,
    /// The cluster's fact settings (`src/facts.rs`, JSON from the Nix
    /// module): defaults and tag definitions; none: neither.
    facts: Option<std::path::PathBuf>,
    /// Routers and switches polled over SNMP (`src/devices.rs`); empty: none.
    devices: Vec<DeviceEntry>,
    /// How often each device is polled.
    devices_poll_interval_millis: std::num::NonZeroU64,
    /// How long a VM or service stays bad before an incident opens.
    incident_after_millis: u64,
    /// Machine prices (`src/cost.rs`); none: nothing is priced.
    cost: Option<CostConfig>,
}

impl Config {
    #[must_use]
    pub fn workers(&self) -> &[WorkerEntry] {
        &self.workers
    }
    #[must_use]
    pub fn hostname(&self) -> &str {
        &self.hostname
    }
    #[must_use]
    pub fn intervals(&self) -> Intervals {
        Intervals {
            state_log: std::time::Duration::from_millis(self.state_log_interval_millis.get()),
            metrics_pull: std::time::Duration::from_millis(self.metrics_pull_interval_millis.get()),
            devices_poll: std::time::Duration::from_millis(self.devices_poll_interval_millis.get()),
            incident_after: std::time::Duration::from_millis(self.incident_after_millis),
        }
    }
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
    #[must_use]
    pub fn metrics(&self) -> Option<&MetricsConfig> {
        self.metrics.as_ref()
    }
    #[must_use]
    pub fn cost(&self) -> Option<&CostConfig> {
        self.cost.as_ref()
    }

    #[must_use]
    pub fn devices(&self) -> &[DeviceEntry] {
        &self.devices
    }
    #[must_use]
    pub fn deployments(&self) -> Option<&DeploymentsConfig> {
        self.deployments.as_ref()
    }
    #[must_use]
    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    /// The directory the config names, loaded and validated; empty when it
    /// names none.
    ///
    /// # Errors
    ///
    /// When the file is unreadable or invalid (`DirectoryError`).
    pub fn load_directory(&self) -> Result<Directory, DirectoryError> {
        self.directory
            .as_deref()
            .map_or_else(|| Ok(Directory::default()), Directory::load)
    }

    /// The fact settings the config names, checked; owners must name a
    /// group of `directory` when the config names a directory.
    ///
    /// # Errors
    ///
    /// When the settings file is unreadable or invalid.
    pub fn load_facts(&self, directory: &Directory) -> Result<FactRules, FactRulesError> {
        let groups = self.directory.as_ref().map(|_| {
            directory
                .groups()
                .iter()
                .map(|group| String::from(group.id()))
                .collect()
        });
        FactRules::load(self.facts.as_deref(), groups)
    }
}

impl Config {
    /// Loads, parses, and validates the TOML config file, exiting the
    /// process with a logged error on any failure (fail-fast startup).
    pub fn from_file(path: impl AsRef<Path> + std::fmt::Debug) -> Self {
        Self::read(&path).unwrap_or_else(|e| {
            tracing::error!(path = ?path, error = %e, "Invalid control plane config");
            std::process::exit(1);
        })
    }

    /// Loads, parses, and validates the TOML config file.
    /// Why: an embedding process (the monolith) reports the error itself
    /// instead of being exited.
    ///
    /// # Errors
    ///
    /// When the file is unreadable, not the config's TOML, or invalid.
    pub fn read(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let contents =
            std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let config: Self =
            toml::from_str(&contents).map_err(|e| format!("{}: {e}", path.display()))?;
        config
            .validate()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(config)
    }

    /// Converts the configured inventory into registry declarations.
    ///
    /// # Errors
    ///
    /// Returns `RegistryError::EmptyId` for blank ids and
    /// `RegistryError::Duplicate` for repeated ids.
    pub fn declared_workers(&self) -> Result<Vec<DeclaredWorker>, RegistryError> {
        let mut declared = Vec::with_capacity(self.workers.len());
        for entry in &self.workers {
            let worker = entry.clone().into_declared()?;
            if declared
                .iter()
                .any(|w: &DeclaredWorker| w.id() == worker.id())
            {
                return Err(RegistryError::Duplicate(worker.id().clone()));
            }
            declared.push(worker);
        }
        Ok(declared)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.hostname.trim().is_empty() {
            return Err(ConfigError::EmptyHostname);
        }
        let mut seen: Vec<&str> = Vec::with_capacity(self.workers.len());
        for entry in &self.workers {
            if entry.id.trim().is_empty() {
                return Err(ConfigError::EmptyWorkerId);
            }
            if seen.contains(&entry.id.as_str()) {
                return Err(ConfigError::DuplicateWorkerId(entry.id.clone()));
            }
            seen.push(&entry.id);
        }
        if let Some(metrics) = &self.metrics {
            metrics.validate().map_err(ConfigError::Section)?;
        }
        if let Some(deployments) = &self.deployments {
            deployments.validate().map_err(ConfigError::Section)?;
        }
        Ok(())
    }
}

/// Startup validation failures with explicit operator-facing messages.
#[derive(Debug, PartialEq, Eq)]
enum ConfigError {
    /// `hostname` was empty or whitespace-only.
    EmptyHostname,
    /// A worker entry id was empty or whitespace-only.
    EmptyWorkerId,
    /// A worker id was declared more than once.
    DuplicateWorkerId(String),
    /// `[metrics]` or `[deployments]` is invalid.
    Section(String),
}

impl Display for ConfigError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyHostname => f.write_str("hostname must not be empty"),
            Self::Section(reason) => f.write_str(reason),
            Self::EmptyWorkerId => f.write_str("worker id must not be empty"),
            Self::DuplicateWorkerId(id) => {
                write!(f, "worker id is declared more than once: {id}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// The control plane's periods.
#[derive(Debug, Clone, Copy)]
pub struct Intervals {
    state_log: std::time::Duration,
    metrics_pull: std::time::Duration,
    devices_poll: std::time::Duration,
    incident_after: std::time::Duration,
}

impl Intervals {
    #[must_use]
    pub fn state_log(&self) -> std::time::Duration {
        self.state_log
    }

    #[must_use]
    pub fn incident_after(&self) -> std::time::Duration {
        self.incident_after
    }

    #[must_use]
    pub fn devices_poll(&self) -> std::time::Duration {
        self.devices_poll
    }

    #[must_use]
    pub fn metrics_pull(&self) -> std::time::Duration {
        self.metrics_pull
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    /// A config with the `[[workers]]` tables in `workers`.
    fn config_toml(workers: &str) -> String {
        format!(
            "hostname = \"cp-1\"\naddr = \"127.0.0.1:5000\"\nstate_log_interval_millis = 10000\nmetrics_pull_interval_millis = 15000\ndevices = []\ndevices_poll_interval_millis = 60000\nincident_after_millis = 60000\n\n{workers}"
        )
    }

    fn parse(workers: &str) -> Config {
        let config: Config = toml::from_str(&config_toml(workers)).expect("test config must parse");
        config.validate().expect("test config must validate");
        config
    }

    #[test]
    fn parses_workers_with_optional_fields() {
        let config = parse(
            r#"
[[workers]]
id = "w1"
addr = "192.168.1.11:8080"
labels = ["gpu"]

[[workers]]
id = "w2"
labels = []
"#,
        );

        assert_eq!(config.hostname, "cp-1");
        assert_eq!(config.addr.to_string(), "127.0.0.1:5000");

        let declared = config.declared_workers().expect("inventory must convert");
        assert_eq!(declared.len(), 2);
        assert_eq!(declared[0].id().as_str(), "w1");
        assert_eq!(declared[0].addr_hint(), Some("192.168.1.11:8080"));
        assert_eq!(declared[0].labels(), &["gpu".to_string()]);
        assert_eq!(declared[1].id().as_str(), "w2");
        assert_eq!(declared[1].addr_hint(), None);
    }

    #[test]
    fn rejects_duplicate_worker_ids() {
        let config: Config = toml::from_str(&config_toml(
            "[[workers]]\nid = \"w1\"\nlabels = []\n\n[[workers]]\nid = \"w1\"\nlabels = []\n",
        ))
        .expect("duplicate config still parses as TOML");

        let err = format!("{}", config.validate().expect_err("duplicates must fail"));
        assert!(err.contains("w1"), "unexpected error: {err}");

        let err = config
            .declared_workers()
            .expect_err("duplicates must fail conversion");
        assert_eq!(format!("{err}"), "worker id is already declared: w1");
    }

    #[test]
    fn rejects_empty_worker_ids() {
        for id in ["", "   "] {
            let workers = format!("[[workers]]\nid = {id:?}\nlabels = []\n");
            let config: Config = toml::from_str(&config_toml(&workers))
                .expect("blank-id config still parses as TOML");
            assert!(
                config.validate().is_err(),
                "blank id must fail validation: {id:?}"
            );
            assert!(
                config.declared_workers().is_err(),
                "blank id must fail conversion: {id:?}"
            );
        }
    }

    #[test]
    fn rejects_empty_hostname() {
        let config: Config =
            toml::from_str("hostname = \"  \"\naddr = \"127.0.0.1:5000\"\nstate_log_interval_millis = 10000\nmetrics_pull_interval_millis = 15000\ndevices = []\ndevices_poll_interval_millis = 60000\nincident_after_millis = 60000\nworkers = []\n")
                .expect("blank-hostname config still parses as TOML");
        let err = format!(
            "{}",
            config.validate().expect_err("blank hostname must fail")
        );
        assert!(err.contains("hostname"), "unexpected error: {err}");
    }
}
