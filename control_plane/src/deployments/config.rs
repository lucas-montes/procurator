//! `[deployments]` in the control plane's TOML: where each scope's profile
//! lives, how many generations it keeps, and the cache deployment files
//! come from.
//!
//! ```toml
//! [deployments]
//! profiles_dir = "/var/lib/procurator-control-plane/profiles"
//! retention = 10              # generations kept per scope
//! commands_in_flight = 1      # worker commands running at once, per worker
//! [deployments.cache]
//! url = "http://127.0.0.1:8081"
//! name = "public"
//! public_key = "procurator-1:…"    # trusted for substituting from it
//! netrc_file = "/run/secrets/control-plane.netrc"
//! token_file = "/run/secrets/control-plane-cache-token"   # a `root` grant
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Profiles and retention, and the cache to realise files from.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeploymentsConfig {
    profiles_dir: PathBuf,
    retention: u32,
    commands_in_flight: u32,
    cache: Option<CacheConfig>,
}

impl DeploymentsConfig {
    /// The directory holding `<project>/<environment>` profiles.
    #[must_use]
    pub fn profiles_dir(&self) -> &Path {
        &self.profiles_dir
    }

    /// Generations kept per scope, the current one included.
    #[must_use]
    pub fn retention(&self) -> u32 {
        self.retention
    }

    /// Worker commands the reconciler runs at once, per worker.
    #[must_use]
    pub fn commands_in_flight(&self) -> u32 {
        self.commands_in_flight
    }

    /// Where the reconciler keeps its ledger.
    #[must_use]
    pub fn ledger(&self) -> PathBuf {
        self.profiles_dir.join(".ledger.json")
    }

    /// The cache files are realised from and rooted in; none: only what
    /// the host's Nix substitutes on its own.
    #[must_use]
    pub fn cache(&self) -> Option<&CacheConfig> {
        self.cache.as_ref()
    }

    /// Checks that at least the current generation is kept.
    ///
    /// # Errors
    ///
    /// When `retention` is 0 or a cache value is malformed.
    pub fn validate(&self) -> Result<(), String> {
        if self.retention == 0 {
            return Err(String::from(
                "deployments.retention must keep at least the current generation",
            ));
        }
        if self.commands_in_flight == 0 {
            return Err(String::from(
                "deployments.commands_in_flight must allow at least one command",
            ));
        }
        if let Some(cache) = &self.cache {
            let url = cache.url.trim_end_matches('/');
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(format!("deployments.cache.url {url:?} must be http(s)"));
            }
            if cache.name.is_empty() || cache.name.contains('/') {
                return Err(format!(
                    "deployments.cache.name {:?} must be a cache name",
                    cache.name
                ));
            }
        }
        Ok(())
    }
}

/// One named cache of `cache/`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheConfig {
    url: String,
    name: String,
    public_key: Option<String>,
    netrc_file: Option<PathBuf>,
    token_file: Option<PathBuf>,
}

impl CacheConfig {
    /// The cache service's base URL, without a trailing slash.
    #[must_use]
    pub fn url(&self) -> &str {
        self.url.trim_end_matches('/')
    }

    /// The named cache.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The key the cache signs with; none: the host already trusts it.
    #[must_use]
    pub fn public_key(&self) -> Option<&str> {
        self.public_key.as_deref()
    }

    /// Credentials Nix sends to a private cache.
    #[must_use]
    pub fn netrc_file(&self) -> Option<&Path> {
        self.netrc_file.as_deref()
    }

    /// A token with `root` on the cache; none: paths are not rooted there.
    #[must_use]
    pub fn token_file(&self) -> Option<&Path> {
        self.token_file.as_deref()
    }
}
