//! Runtime configuration loaded from a TOML file.
//! Why: one file is the single source of truth for local runs and NixOS.

use std::path::Path;

use crate::domain::access::HookToken;

/// All knobs for the CI service. See `nix/modules/ci-service.nix` for NixOS wiring.
/// Built from [`FileConfig`] so IO and validation stay out of deserialization.
#[derive(Debug, Clone)]
pub struct Config {
    /// Database connection URL (e.g. `sqlite:///var/lib/procurator-ci/ci.db`).
    database_url: String,
    /// Bind address, e.g. `0.0.0.0:8082`.
    bind_address: String,
    /// Where bare git repositories are served from (git-server root).
    repos_base_path: String,
    /// Most reruns a repo may ask for.
    max_reruns: u32,
    /// Most seconds a repo may let one derivation build.
    max_check_timeout: u64,
    /// Most seconds a repo may let one run take.
    max_run_timeout: u64,
    /// Delay between build-queue polls, in milliseconds.
    worker_poll_interval_ms: u64,
    /// Runs carried out at the same time.
    max_concurrent_runs: u32,
    /// `nix-eval-jobs` worker processes per run.
    eval_workers: u32,
    /// URI prefixes evaluation may fetch from (Nix `allowed-uris`).
    allowed_uris: Vec<String>,
    /// Base URL of the Procurator cache (`<base>/<cache name>`); `None`
    /// means built outputs are not pushed.
    cache_base_url: Option<String>,
    /// Name of the public cache.
    public_cache: String,
    /// Prefix of each owner's private cache (`<prefix><owner>`).
    private_cache_prefix: String,
    /// Nix netrc file holding the CI's cache token.
    netrc_file: Option<String>,
    /// TOML file of `name = "value"` secrets (webhook URLs).
    secrets_file: Option<String>,
    /// Days run logs are kept when a repo does not say.
    default_log_retention_days: u32,
    /// Most days a repo may keep run logs (`ci.logRetentionDays`).
    max_log_retention_days: u32,
    /// Hex SHA-256 of the token the post-receive hook sends; `None` = anyone
    /// may queue runs.
    hook_token_sha256: Option<String>,
}

impl Config {
    #[must_use]
    pub fn worker_poll_interval_ms(&self) -> u64 {
        self.worker_poll_interval_ms
    }
    #[must_use]
    pub fn secrets_file(&self) -> Option<&str> {
        self.secrets_file.as_deref()
    }
    #[must_use]
    pub fn repos_base_path(&self) -> &str {
        &self.repos_base_path
    }
    #[must_use]
    pub fn public_cache(&self) -> &str {
        &self.public_cache
    }
    #[must_use]
    pub fn private_cache_prefix(&self) -> &str {
        &self.private_cache_prefix
    }
    #[must_use]
    pub fn netrc_file(&self) -> Option<&str> {
        self.netrc_file.as_deref()
    }
    #[must_use]
    pub fn max_run_timeout(&self) -> u64 {
        self.max_run_timeout
    }
    #[must_use]
    pub fn max_reruns(&self) -> u32 {
        self.max_reruns
    }
    #[must_use]
    pub fn max_log_retention_days(&self) -> u32 {
        self.max_log_retention_days
    }
    #[must_use]
    pub fn max_concurrent_runs(&self) -> u32 {
        self.max_concurrent_runs
    }
    #[must_use]
    pub fn max_check_timeout(&self) -> u64 {
        self.max_check_timeout
    }
    #[must_use]
    pub fn eval_workers(&self) -> u32 {
        self.eval_workers
    }
    #[must_use]
    pub fn default_log_retention_days(&self) -> u32 {
        self.default_log_retention_days
    }
    #[must_use]
    pub fn database_url(&self) -> &str {
        &self.database_url
    }
    #[must_use]
    pub fn cache_base_url(&self) -> Option<&str> {
        self.cache_base_url.as_deref()
    }
    #[must_use]
    pub fn bind_address(&self) -> &str {
        &self.bind_address
    }
    #[must_use]
    pub fn allowed_uris(&self) -> &[String] {
        &self.allowed_uris
    }
}

/// Concrete config errors. Why: no `anyhow`, callers match on variants.
#[derive(Debug)]
pub enum ConfigError {
    /// Config file missing or unreadable.
    NotFound(String),
    /// TOML parse or value error (includes line info from the parser).
    Parse(String),
    /// A value failed startup validation.
    Invalid(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(m) => write!(f, "config file: {m}"),
            Self::Parse(m) => write!(f, "config parse: {m}"),
            Self::Invalid(m) => write!(f, "config invalid: {m}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Raw file shape. Why: keeps IO/validation out of `Deserialize`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default = "default_database_url")]
    database_url: String,
    #[serde(default = "default_bind_address")]
    bind_address: String,
    #[serde(default = "default_repos_base_path")]
    repos_base_path: String,
    #[serde(default = "default_max_reruns")]
    max_reruns: u32,
    #[serde(default = "default_max_check_timeout")]
    max_check_timeout: u64,
    #[serde(default = "default_max_run_timeout")]
    max_run_timeout: u64,
    #[serde(default = "default_worker_poll_interval_ms")]
    worker_poll_interval_ms: u64,
    #[serde(default = "default_one")]
    max_concurrent_runs: u32,
    #[serde(default = "default_one")]
    eval_workers: u32,
    #[serde(default = "default_allowed_uris")]
    allowed_uris: Vec<String>,
    #[serde(default)]
    cache_base_url: Option<String>,
    #[serde(default = "default_public_cache")]
    public_cache: String,
    #[serde(default = "default_private_cache_prefix")]
    private_cache_prefix: String,
    #[serde(default)]
    netrc_file: Option<String>,
    #[serde(default)]
    secrets_file: Option<String>,
    #[serde(default = "default_log_retention_days")]
    default_log_retention_days: u32,
    #[serde(default = "default_max_log_retention_days")]
    max_log_retention_days: u32,
    #[serde(default)]
    hook_token_sha256: Option<String>,
}

impl Default for FileConfig {
    fn default() -> Self {
        Self {
            database_url: default_database_url(),
            bind_address: default_bind_address(),
            repos_base_path: default_repos_base_path(),
            max_reruns: default_max_reruns(),
            max_check_timeout: default_max_check_timeout(),
            max_run_timeout: default_max_run_timeout(),
            worker_poll_interval_ms: default_worker_poll_interval_ms(),
            max_concurrent_runs: default_one(),
            eval_workers: default_one(),
            allowed_uris: default_allowed_uris(),
            cache_base_url: None,
            public_cache: default_public_cache(),
            private_cache_prefix: default_private_cache_prefix(),
            netrc_file: None,
            secrets_file: None,
            default_log_retention_days: default_log_retention_days(),
            max_log_retention_days: default_max_log_retention_days(),
            hook_token_sha256: None,
        }
    }
}

impl From<FileConfig> for Config {
    fn from(fc: FileConfig) -> Self {
        Self {
            database_url: fc.database_url,
            bind_address: fc.bind_address,
            repos_base_path: fc.repos_base_path,
            max_reruns: fc.max_reruns,
            max_check_timeout: fc.max_check_timeout,
            max_run_timeout: fc.max_run_timeout,
            worker_poll_interval_ms: fc.worker_poll_interval_ms,
            max_concurrent_runs: fc.max_concurrent_runs,
            eval_workers: fc.eval_workers,
            allowed_uris: fc.allowed_uris,
            cache_base_url: fc.cache_base_url,
            public_cache: fc.public_cache,
            private_cache_prefix: fc.private_cache_prefix,
            netrc_file: fc.netrc_file,
            secrets_file: fc.secrets_file,
            default_log_retention_days: fc.default_log_retention_days,
            max_log_retention_days: fc.max_log_retention_days,
            hook_token_sha256: fc.hook_token_sha256,
        }
    }
}

impl Default for Config {
    /// Config with the documented defaults (matches the TOML keys).
    /// Why: keeps `Config::default()` working for tests and dev runs.
    fn default() -> Self {
        FileConfig::default().into()
    }
}

impl Config {
    /// The hex SHA-256 the hook's token must hash to, if one is set.
    #[must_use]
    pub fn hook_token_sha256(&self) -> Option<&str> {
        self.hook_token_sha256.as_deref()
    }

    /// Load `--config <path>`. Why: file-only, no env fallback.
    ///
    /// # Errors
    ///
    /// [`ConfigError::NotFound`] when the file is unreadable,
    /// [`ConfigError::Parse`] on TOML errors,
    /// [`ConfigError::Invalid`] on failed validation.
    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::NotFound(format!("{}: {e}", path.display())))?;
        let fc: FileConfig =
            toml::from_str(&raw).map_err(|e| ConfigError::Parse(format!("{e}")))?;
        let cfg = Self::from(fc);
        cfg.validate()?;
        Ok(cfg)
    }

    /// Fail-fast on values the server can't work with.
    fn validate(&self) -> Result<(), ConfigError> {
        self.bind_address
            .parse::<std::net::SocketAddr>()
            .map_err(|e| ConfigError::Invalid(format!("bind_address: {e}")))?;
        if let Some(hex) = &self.hook_token_sha256
            && HookToken::from_sha256_hex(hex).is_none()
        {
            return Err(ConfigError::Invalid(String::from(
                "hook_token_sha256 must be 64 hex chars",
            )));
        }
        if self.database_url.trim().is_empty() {
            return Err(ConfigError::Invalid(String::from("database_url is empty")));
        }
        if !Path::new(&self.repos_base_path).is_absolute() {
            return Err(ConfigError::Invalid(String::from(
                "repos_base_path must be an absolute path",
            )));
        }
        if self.max_concurrent_runs == 0 || self.eval_workers == 0 {
            return Err(ConfigError::Invalid(String::from(
                "max_concurrent_runs and eval_workers must be at least 1",
            )));
        }
        if self.max_check_timeout == 0 || self.max_run_timeout == 0 {
            return Err(ConfigError::Invalid(String::from(
                "max_check_timeout and max_run_timeout must be at least 1",
            )));
        }
        if self.default_log_retention_days == 0
            || self.default_log_retention_days > self.max_log_retention_days
        {
            return Err(ConfigError::Invalid(String::from(
                "default_log_retention_days must be 1 to max_log_retention_days",
            )));
        }
        if self.worker_poll_interval_ms == 0 {
            return Err(ConfigError::Invalid(String::from(
                "worker_poll_interval_ms must be at least 1",
            )));
        }
        if self
            .allowed_uris
            .iter()
            .any(|uri| uri.contains(char::is_whitespace))
        {
            return Err(ConfigError::Invalid(String::from(
                "allowed_uris entries must not contain whitespace",
            )));
        }
        self.validate_cache()
    }

    fn validate_cache(&self) -> Result<(), ConfigError> {
        if let Some(url) = &self.cache_base_url
            && !(url.starts_with("http://") || url.starts_with("https://"))
        {
            return Err(ConfigError::Invalid(String::from(
                "cache_base_url must start with http:// or https://",
            )));
        }
        // Why: cache names are `[a-z0-9-]`, as the cache service requires.
        let cache_name = |name: &str| {
            name.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        if self.public_cache.is_empty()
            || !cache_name(&self.public_cache)
            || !cache_name(&self.private_cache_prefix)
        {
            return Err(ConfigError::Invalid(String::from(
                "public_cache and private_cache_prefix must use only a-z, 0-9 and -",
            )));
        }
        Ok(())
    }
}

fn default_database_url() -> String {
    String::from("sqlite:///var/lib/procurator-ci/ci.db")
}

fn default_bind_address() -> String {
    String::from("0.0.0.0:8082")
}

fn default_repos_base_path() -> String {
    String::from("/var/lib/git-server")
}

fn default_max_reruns() -> u32 {
    3
}

/// Four hours.
fn default_max_check_timeout() -> u64 {
    4 * 3600
}

/// Six hours.
fn default_max_run_timeout() -> u64 {
    6 * 3600
}

fn default_log_retention_days() -> u32 {
    30
}

fn default_max_log_retention_days() -> u32 {
    365
}

fn default_worker_poll_interval_ms() -> u64 {
    1000
}

fn default_one() -> u32 {
    1
}

fn default_public_cache() -> String {
    String::from("public")
}

fn default_private_cache_prefix() -> String {
    String::from("private-")
}

/// Where flake inputs usually come from.
fn default_allowed_uris() -> Vec<String> {
    [
        "github:",
        "gitlab:",
        "https://github.com/",
        "https://gitlab.com/",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::Config;
    use std::path::PathBuf;

    /// Write a temp file that won't collide across parallel tests.
    fn temp_path(name: &str, body: &str) -> PathBuf {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("pcr-ci-test-{name}-{nanos}.toml"));
        std::fs::write(&path, body).expect("write temp config");
        path
    }

    #[test]
    fn defaults_match_documented_values() {
        let cfg = Config::default();
        assert_eq!(cfg.bind_address, "0.0.0.0:8082");
        assert_eq!(cfg.database_url, "sqlite:///var/lib/procurator-ci/ci.db");
        assert_eq!(cfg.repos_base_path, "/var/lib/git-server");
        assert_eq!(cfg.max_reruns, 3);
        assert_eq!(cfg.max_check_timeout, 14_400);
        assert_eq!(cfg.max_run_timeout, 21_600);
        assert_eq!(cfg.worker_poll_interval_ms, 1000);
        assert_eq!(cfg.max_concurrent_runs, 1);
        assert_eq!(cfg.eval_workers, 1);
        assert!(cfg.allowed_uris.iter().any(|uri| uri == "github:"));
        assert_eq!(cfg.default_log_retention_days, 30);
        assert_eq!(cfg.max_log_retention_days, 365);
    }

    #[test]
    fn parses_all_fields() {
        let path = temp_path(
            "full",
            r#"
database_url = "sqlite:///tmp/ci.db"
bind_address = "127.0.0.1:9000"
repos_base_path = "/srv/git"
max_reruns = 5
max_check_timeout = 600
max_run_timeout = 1200
worker_poll_interval_ms = 250
max_concurrent_runs = 2
eval_workers = 4
allowed_uris = ["git+ssh://git.lab/"]
cache_base_url = "http://cache.lab:8081"
public_cache = "shared"
private_cache_prefix = "p-"
netrc_file = "/run/secrets/ci-netrc"
secrets_file = "/run/secrets/ci-secrets.toml"
default_log_retention_days = 14
max_log_retention_days = 60
"#,
        );
        let cfg = Config::from_file(&path).expect("full config must parse");
        assert_eq!(cfg.default_log_retention_days, 14);
        assert_eq!(cfg.max_log_retention_days, 60);
        assert_eq!(cfg.bind_address, "127.0.0.1:9000");
        assert_eq!(cfg.database_url, "sqlite:///tmp/ci.db");
        assert_eq!(cfg.repos_base_path, "/srv/git");
        assert_eq!(cfg.max_reruns, 5);
        assert_eq!(cfg.max_check_timeout, 600);
        assert_eq!(cfg.max_run_timeout, 1200);
        assert_eq!(cfg.worker_poll_interval_ms, 250);
        assert_eq!(cfg.max_concurrent_runs, 2);
        assert_eq!(cfg.eval_workers, 4);
        assert_eq!(cfg.allowed_uris, ["git+ssh://git.lab/"]);
        assert_eq!(cfg.cache_base_url.as_deref(), Some("http://cache.lab:8081"));
        assert_eq!(cfg.public_cache, "shared");
        assert_eq!(cfg.private_cache_prefix, "p-");
        assert_eq!(cfg.netrc_file.as_deref(), Some("/run/secrets/ci-netrc"));
        assert_eq!(
            cfg.secrets_file.as_deref(),
            Some("/run/secrets/ci-secrets.toml")
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn minimal_file_uses_defaults() {
        let path = temp_path("minimal", "");
        let cfg = Config::from_file(&path).expect("empty config uses defaults");
        assert_eq!(cfg.bind_address, "0.0.0.0:8082");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_unknown_fields() {
        let path = temp_path("unknown", "bind_address = \"0.0.0.0:8082\"\nbogus = 1\n");
        let err = Config::from_file(&path).unwrap_err().to_string();
        assert!(err.contains("unknown field"), "got: {err}");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_bad_values() {
        for (name, body, needle) in [
            ("badaddr", "bind_address = \"nope\"\n", "bind_address"),
            ("relrepos", "repos_base_path = \"git\"\n", "repos_base_path"),
            (
                "noworkers",
                "max_concurrent_runs = 0\n",
                "max_concurrent_runs",
            ),
            ("spaceuri", "allowed_uris = [\"a b\"]\n", "allowed_uris"),
            (
                "cacheurl",
                "cache_base_url = \"cache.lab\"\n",
                "cache_base_url",
            ),
            ("cachename", "public_cache = \"Public\"\n", "public_cache"),
            (
                "retention",
                "default_log_retention_days = 400\n",
                "default_log_retention_days",
            ),
        ] {
            let path = temp_path(name, body);
            let err = Config::from_file(&path).unwrap_err().to_string();
            assert!(err.contains(needle), "{name}: got {err}");
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn missing_file_errors() {
        let err = Config::from_file(PathBuf::from("/nonexistent-ci.toml").as_path())
            .unwrap_err()
            .to_string();
        assert!(err.contains("nonexistent"), "got: {err}");
    }
}
