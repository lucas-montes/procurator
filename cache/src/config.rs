//! Runtime configuration loaded from one TOML file.
//! Why: a single file is the source of truth for local runs and `NixOS`.

use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::domain::cache::{CacheName, CacheSpec, Visibility};
use crate::domain::digest::Digest;
use crate::domain::nix::SigningKey;
use crate::domain::stats::StatsTier;

/// Why the config was refused.
#[derive(Debug)]
pub enum ConfigError {
    /// The file could not be read.
    Read(String),
    /// The TOML is malformed or has unknown keys.
    Parse(String),
    /// A value is present but unacceptable.
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(m) => write!(f, "config file: {m}"),
            Self::Parse(m) => write!(f, "config parse: {m}"),
            Self::Invalid(m) => write!(f, "config invalid: {m}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Validated settings for the `cache` binary.
#[derive(Debug)]
pub struct Config {
    addr: SocketAddr,
    storage_dir: PathBuf,
    admin_token: Option<Digest>,
    gc_interval: Duration,
    orphan_grace_secs: i64,
    stats_flush: Duration,
    stats_tiers: Vec<StatsTier>,
    caches: Vec<CacheSpec>,
}

/// The file's shape, before validation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    addr: String,
    storage_dir: PathBuf,
    /// Hex SHA-256 of the bootstrap admin token.
    admin_token_sha256: Option<String>,
    gc: GcSection,
    /// Lookup and upload counts (`domain::stats`); none: counted, not kept.
    stats: StatsSection,
    caches: BTreeMap<String, CacheSection>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StatsSection {
    /// Seconds between writes of the counts to the index.
    flush_secs: u64,
    retention: Vec<TierSection>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TierSection {
    resolution_secs: i64,
    keep_secs: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GcSection {
    interval_secs: u64,
    orphan_grace_secs: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheSection {
    kind: Kind,
    visibility: VisibilityName,
    sign_key_file: PathBuf,
    store_dir: String,
    priority: u32,
    /// Quota such as `50G`; `0` is unlimited.
    max_size: String,
    /// Days an unread path is kept; `0` keeps it until space runs out.
    retention_days: u32,
}

/// Which front-end a cache speaks. Why: Bazel and REAPI come later.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Nix,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum VisibilityName {
    Public,
    Private,
}

/// Parse `50G` / `100M` / `10K` / plain bytes.
fn parse_size(raw: &str) -> Option<u64> {
    let text = raw.trim();
    let (number, unit) = match text.char_indices().next_back()? {
        (at, 'G' | 'g') => (&text[..at], 1 << 30),
        (at, 'M' | 'm') => (&text[..at], 1 << 20),
        (at, 'K' | 'k') => (&text[..at], 1 << 10),
        _ => (text, 1_u64),
    };
    number.trim().parse::<u64>().ok()?.checked_mul(unit)
}

/// Build one cache from its config table.
fn cache_spec(name: &str, section: CacheSection) -> Result<CacheSpec, ConfigError> {
    let invalid = |what: fmt::Arguments<'_>| ConfigError::Invalid(format!("caches.{name}: {what}"));
    let Kind::Nix = section.kind;
    let cache_name = CacheName::parse(name).map_err(|e| invalid(format_args!("{e}")))?;
    let key_text = std::fs::read_to_string(&section.sign_key_file).map_err(|e| {
        invalid(format_args!(
            "sign_key_file {}: {e}",
            section.sign_key_file.display()
        ))
    })?;
    let key = SigningKey::parse(&key_text).map_err(|e| invalid(format_args!("{e}")))?;
    let quota = parse_size(&section.max_size)
        .ok_or_else(|| invalid(format_args!("bad max_size {:?}", section.max_size)))?;
    if !section.store_dir.starts_with('/') || section.store_dir.ends_with('/') {
        return Err(invalid(format_args!(
            "store_dir must be absolute with no trailing slash"
        )));
    }
    let retention =
        (section.retention_days > 0).then(|| i64::from(section.retention_days) * 86_400);
    let visibility = match section.visibility {
        VisibilityName::Public => Visibility::Public,
        VisibilityName::Private => Visibility::Private,
    };
    Ok(CacheSpec::new(
        cache_name,
        visibility,
        section.store_dir,
        section.priority,
        quota,
        retention,
        key,
    ))
}

impl Config {
    /// Load and validate a config file.
    ///
    /// # Errors
    /// Returns [`ConfigError`] when the file is unreadable, malformed, names
    /// no cache, or holds an invalid value. Fail-fast: nothing starts on error.
    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::Read(format!("{}: {e}", path.display())))?;
        let file: FileConfig =
            toml::from_str(&raw).map_err(|e| ConfigError::Parse(e.to_string()))?;
        let addr = file
            .addr
            .parse()
            .map_err(|_| ConfigError::Invalid(format!("addr {:?} is not ip:port", file.addr)))?;
        let admin_token = file
            .admin_token_sha256
            .as_deref()
            .map(|hex| {
                Digest::from_hex(hex).map_err(|_| {
                    ConfigError::Invalid(String::from("admin_token_sha256 must be 64 hex chars"))
                })
            })
            .transpose()?;
        if file.caches.is_empty() {
            return Err(ConfigError::Invalid(String::from(
                "define at least one [caches.<name>]",
            )));
        }
        if file.gc.interval_secs == 0 {
            return Err(ConfigError::Invalid(String::from(
                "gc.interval_secs must be positive",
            )));
        }
        if file.stats.flush_secs == 0 {
            return Err(ConfigError::Invalid(String::from(
                "stats.flush_secs must be positive",
            )));
        }
        let stats_tiers = file
            .stats
            .retention
            .iter()
            .map(|tier| StatsTier::new(tier.resolution_secs, tier.keep_secs))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| ConfigError::Invalid(String::from(e)))?;
        let caches = file
            .caches
            .into_iter()
            .map(|(name, section)| cache_spec(&name, section))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            addr,
            storage_dir: file.storage_dir,
            admin_token,
            gc_interval: Duration::from_secs(file.gc.interval_secs),
            orphan_grace_secs: i64::from(file.gc.orphan_grace_secs),
            stats_flush: Duration::from_secs(file.stats.flush_secs),
            stats_tiers,
            caches,
        })
    }

    /// How often lookup and upload counts are written.
    #[must_use]
    pub fn stats_flush(&self) -> Duration {
        self.stats_flush
    }

    /// Where lookup and upload counts are kept.
    #[must_use]
    pub fn stats_tiers(&self) -> &[StatsTier] {
        &self.stats_tiers
    }

    /// Address to listen on.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Directory holding blobs and the index.
    #[must_use]
    pub fn storage_dir(&self) -> &Path {
        &self.storage_dir
    }

    /// Hash of the bootstrap admin token, if configured.
    #[must_use]
    pub fn admin_token(&self) -> Option<Digest> {
        self.admin_token
    }

    /// How often GC runs.
    #[must_use]
    pub fn gc_interval(&self) -> Duration {
        self.gc_interval
    }

    /// How long an uploaded NAR may wait for its narinfo.
    #[must_use]
    pub fn orphan_grace_secs(&self) -> i64 {
        self.orphan_grace_secs
    }

    /// Take the configured caches.
    #[must_use]
    pub fn into_caches(self) -> Vec<CacheSpec> {
        self.caches
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Config, ConfigError, parse_size};
    use crate::domain::cache::Visibility;

    /// Write a config plus a signing key into a temp dir and load it.
    fn load(body: &str) -> Result<Config, ConfigError> {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("key");
        // 32 zero bytes, base64.
        std::fs::write(
            &key,
            "test-1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n",
        )
        .unwrap();
        let path = dir.path().join("cache.toml");
        std::fs::write(&path, body.replace("KEY", &key.display().to_string())).unwrap();
        Config::from_file(&path)
    }

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("0"), Some(0));
        assert_eq!(parse_size("50G"), Some(50 << 30));
        assert_eq!(parse_size("100m"), Some(100 << 20));
        assert_eq!(parse_size("10K"), Some(10 << 10));
        assert_eq!(parse_size("123"), Some(123));
        assert_eq!(parse_size("bogus"), None);
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("99999999999999999999G"), None);
    }

    const VALID: &str = r#"
addr = "127.0.0.1:9000"
storage_dir = "/tmp/x"
admin_token_sha256 = "1734d503f6aa6a047c36d113cbad769f719c93784b469b771c4c3e7c63adbefd"
[gc]
interval_secs = 60
orphan_grace_secs = 86400
[stats]
flush_secs = 30
retention = []
[caches.public]
kind = "nix"
visibility = "public"
sign_key_file = "KEY"
store_dir = "/nix/store"
priority = 30
max_size = "0"
retention_days = 0
[caches.internal]
kind = "nix"
visibility = "private"
sign_key_file = "KEY"
store_dir = "/nix/store"
priority = 10
max_size = "10G"
retention_days = 30
"#;

    #[test]
    fn loads_public_and_private_caches() {
        let config = load(VALID).unwrap();
        assert_eq!(config.addr().port(), 9000);
        assert_eq!(config.storage_dir(), Path::new("/tmp/x"));
        assert!(config.admin_token().is_some());
        assert_eq!(config.gc_interval().as_secs(), 60);
        assert_eq!(config.orphan_grace_secs(), 86_400);
        let caches = config.into_caches();
        // Why: tables load in name order.
        assert_eq!(caches[0].name().as_str(), "internal");
        assert_eq!(caches[0].visibility(), Visibility::Private);
        assert_eq!(caches[0].quota_bytes(), 10 << 30);
        assert_eq!(caches[0].retention_secs(), Some(30 * 86_400));
        assert_eq!(caches[0].priority(), 10);
        assert_eq!(caches[1].visibility(), Visibility::Public);
        assert_eq!(caches[1].store_dir(), "/nix/store");
        assert_eq!(caches[1].quota_bytes(), 0);
        assert_eq!(caches[1].retention_secs(), None);
        assert_eq!(caches[1].signing_key().name(), "test-1");
    }

    #[test]
    fn refuses_bad_configs() {
        let (no_caches, _) = VALID.split_once("[caches.public]").unwrap();
        let error = load(&format!("{no_caches}[caches]\n"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("at least one"), "{error:?}");

        // One edit to the valid config, and the error it gives.
        let cases = [
            ("127.0.0.1:9000", "nope", "not ip:port"),
            ("1734d503", "abc", "64 hex"),
            ("\"10G\"", "\"lots\"", "bad max_size"),
            ("\"/nix/store\"", "\"nix/store\"", "store_dir"),
            (
                "priority = 10",
                "priority = 10\nunknown = 1",
                "unknown field",
            ),
            (
                "interval_secs = 60",
                "interval_secs = 0",
                "must be positive",
            ),
            ("caches.public", "caches.Bad_Name", "cache names"),
            ("\"KEY\"", "\"/nonexistent/key\"", "sign_key_file"),
            ("\"public\"", "\"open\"", "unknown variant"),
            ("sign_key_file = \"KEY\"\n", "", "sign_key_file"),
        ];
        for (from, to, expected) in cases {
            let error = load(&VALID.replace(from, to)).unwrap_err().to_string();
            assert!(error.contains(expected), "{to:?} gave {error:?}");
        }
    }

    #[test]
    fn missing_file_is_a_read_error() {
        let error = Config::from_file(Path::new("/nonexistent-cache.toml")).unwrap_err();
        assert!(matches!(error, ConfigError::Read(_)));
    }
}
