//! Console configuration (TOML, rendered by `nix/modules/console.nix` or
//! written by hand for manual runs).
//!
//! ```toml
//! http_addr = "127.0.0.1:8095"
//! bootstrap_entries = 2000
//! stale_after_millis = 15000
//!
//! [atlas]
//! master_addr = "127.0.0.1:7001"   # optional: without it the map stays empty
//! refresh_millis = 5000
//!
//! [[sources]]
//! name = "cp"
//! service = "control_plane"
//! kind = "file"
//! path = "/tmp/pcr/cp.log"
//!
//! [[sources]]
//! name = "w1"
//! service = "worker:worker-1"
//! kind = "journal_gateway"
//! url = "http://10.0.0.11:19531"
//! unit = "procurator-worker.service"
//!
//! [[sources]]
//! name = "w2"
//! service = "worker:worker-2"
//! kind = "journal_local"
//! unit = "procurator-worker.service"
//! ```

use std::{
    fmt::{Display, Formatter},
    net::SocketAddr,
    path::{Path, PathBuf},
};

use serde::Deserialize;

/// Where one service's logs are read from.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceKind {
    /// A JSON log file written by `tracing-appender` (manual runs). With
    /// daily rotation the newest `<path>.<date>` file is followed.
    File { path: PathBuf },
    /// `systemd-journal-gatewayd` of the host running the service.
    JournalGateway { url: String, unit: String },
    /// `journalctl -f` on the console host.
    JournalLocal { unit: String },
}

impl Display for SourceKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File { path } => write!(f, "file {}", path.display()),
            Self::JournalGateway { url, unit } => write!(f, "journal-gatewayd {url} ({unit})"),
            Self::JournalLocal { unit } => write!(f, "journalctl ({unit})"),
        }
    }
}

/// One configured log source.
#[derive(Debug, Deserialize)]
pub struct SourceConfig {
    name: String,
    /// `control_plane` or `worker:<id>`: who wrote the lines, used to
    /// resolve the `self` endpoint.
    service: String,
    /// `kind` and its fields, at the same level as `name`.
    #[serde(flatten)]
    kind: SourceKind,
}

impl SourceConfig {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The endpoint this source's `self` stands for: `cp` or `worker:<id>`.
    pub fn endpoint(&self) -> &str {
        if self.service == "control_plane" {
            "cp"
        } else {
            &self.service
        }
    }

    pub fn kind(&self) -> &SourceKind {
        &self.kind
    }

    pub fn into_kind(self) -> SourceKind {
        self.kind
    }
}

/// Console startup configuration.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    http_addr: SocketAddr,
    /// How many recent lines each source reads back at startup to rebuild
    /// the current state (state lines repeat every few seconds, so a few
    /// thousand lines is plenty).
    bootstrap_entries: u64,
    /// A worker with no state line for this long is shown as unhealthy.
    stale_after_millis: u64,
    sources: Vec<SourceConfig>,
    /// The map (`src/atlas/`): where the control plane is and how often it
    /// is read.
    atlas: AtlasConfig,
    /// Login, sessions, the audit log and saved views (`src/access/`);
    /// none: the console stays read-only and anonymous.
    #[serde(default)]
    access: Option<AccessConfig>,
}

/// The `[access]` section.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessConfig {
    /// The SQLite file: tokens, sessions, audit log, personal views.
    db: PathBuf,
    /// How long a login lasts.
    session_hours: std::num::NonZeroU64,
    /// Directory groups whose members may run commands; empty: nobody.
    command_groups: Vec<String>,
    /// Mark the session cookie `Secure` (the console is served over HTTPS).
    secure_cookie: bool,
    /// Views shared with everyone, from platform config (`console.views`):
    /// name and the page's settings as JSON.
    #[serde(default)]
    views: Vec<SharedView>,
}

/// One view declared in platform config.
#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SharedView {
    name: String,
    settings: String,
}

impl AccessConfig {
    pub fn db(&self) -> &Path {
        &self.db
    }

    pub fn session_secs(&self) -> i64 {
        i64::try_from(self.session_hours.get().saturating_mul(3600)).unwrap_or(i64::MAX)
    }

    pub fn command_groups(&self) -> &[String] {
        &self.command_groups
    }

    pub fn secure_cookie(&self) -> bool {
        self.secure_cookie
    }

    pub fn views(&self) -> &[SharedView] {
        &self.views
    }
}

/// The `[atlas]` section.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtlasConfig {
    /// The control plane's `Master` address; none: the map stays empty.
    master_addr: Option<SocketAddr>,
    /// How often the control plane is read for the map.
    refresh_millis: std::num::NonZeroU64,
}

impl AtlasConfig {
    pub fn master_addr(&self) -> Option<SocketAddr> {
        self.master_addr
    }

    pub fn refresh(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.refresh_millis.get())
    }
}

impl Config {
    /// Reads and validates the config file.
    ///
    /// # Errors
    ///
    /// Returns a readable message when the file can't be read or parsed, or
    /// when a source is invalid.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        Self::parse(&text).map_err(|err| format!("cannot parse {}: {err}", path.display()))
    }

    /// Parses and validates a config's TOML text.
    fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|err| err.to_string())?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        if self.sources.is_empty() {
            return Err("at least one source is required".to_owned());
        }
        for (index, source) in self.sources.iter().enumerate() {
            if source.name.trim().is_empty() {
                return Err(format!("source #{index} has an empty name"));
            }
            if self.sources[..index]
                .iter()
                .any(|other| other.name == source.name)
            {
                return Err(format!("source name {:?} is used twice", source.name));
            }
            let valid_service = source.service == "control_plane"
                || source
                    .service
                    .strip_prefix("worker:")
                    .is_some_and(|id| !id.trim().is_empty());
            if !valid_service {
                return Err(format!(
                    "source {:?}: service must be \"control_plane\" or \"worker:<id>\", got {:?}",
                    source.name, source.service
                ));
            }
        }
        Ok(())
    }

    pub fn http_addr(&self) -> SocketAddr {
        self.http_addr
    }

    pub fn bootstrap_entries(&self) -> u64 {
        self.bootstrap_entries
    }

    pub fn stale_after_millis(&self) -> u64 {
        self.stale_after_millis
    }

    pub fn sources(&self) -> &[SourceConfig] {
        &self.sources
    }

    pub fn atlas(&self) -> &AtlasConfig {
        &self.atlas
    }

    pub fn access(&self) -> Option<&AccessConfig> {
        self.access.as_ref()
    }

    /// Takes the `[access]` section out, for the HTTP server to own.
    pub fn take_access(&mut self) -> Option<AccessConfig> {
        self.access.take()
    }

    pub fn into_sources(self) -> Vec<SourceConfig> {
        self.sources
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, SourceKind};

    fn parse(sources: &str) -> Result<Config, String> {
        Config::parse(&format!(
            "http_addr = \"127.0.0.1:8095\"\nbootstrap_entries = 2000\nstale_after_millis = 15000\n{sources}\n[atlas]\nrefresh_millis = 5000\n"
        ))
    }

    #[test]
    fn parses_every_source_kind() {
        let config = parse(
            r#"
            [[sources]]
            name = "cp"
            service = "control_plane"
            kind = "file"
            path = "/tmp/cp.log"

            [[sources]]
            name = "w1"
            service = "worker:w1"
            kind = "journal_gateway"
            url = "http://h:19531"
            unit = "w.service"

            [[sources]]
            name = "w2"
            service = "worker:w2"
            kind = "journal_local"
            unit = "w.service"
            "#,
        )
        .expect("valid config");
        assert_eq!(config.http_addr().to_string(), "127.0.0.1:8095");
        assert_eq!(config.sources()[0].endpoint(), "cp");
        assert_eq!(config.sources()[1].endpoint(), "worker:w1");
        assert!(matches!(
            config.sources()[1].kind(),
            SourceKind::JournalGateway { url, unit } if url == "http://h:19531" && unit == "w.service"
        ));
        assert!(matches!(
            config.sources()[2].kind(),
            SourceKind::JournalLocal { .. }
        ));
    }

    #[test]
    fn rejects_duplicate_names_bad_services_and_unknown_kinds() {
        let duplicate = parse(
            r#"
            [[sources]]
            name = "a"
            service = "control_plane"
            kind = "file"
            path = "x"

            [[sources]]
            name = "a"
            service = "worker:w1"
            kind = "file"
            path = "y"
            "#,
        );
        assert!(duplicate.is_err());
        let bad = parse(
            r#"
            [[sources]]
            name = "a"
            service = "worker:"
            kind = "file"
            path = "x"
            "#,
        );
        assert!(bad.is_err());
        let unknown = parse(
            r#"
            [[sources]]
            name = "a"
            service = "control_plane"
            kind = "syslog"
            path = "x"
            "#,
        );
        assert!(unknown.is_err());
        assert!(parse("sources = []").is_err());
    }
}
