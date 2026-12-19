//! `[metrics]` in the control plane's TOML.
//!
//! ```toml
//! [metrics]
//! database = "/var/lib/procurator/metrics.sqlite"
//! # One tier per resolution: a point per `resolution_secs`, kept `keep_secs`.
//! [[metrics.retention]]
//! resolution_secs = 60
//! keep_secs = 604800      # 7 days
//! [[metrics.retention]]
//! resolution_secs = 3600
//! keep_secs = 7776000     # 90 days
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Where the history lives and how long each resolution is kept.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsConfig {
    database: PathBuf,
    retention: Vec<Tier>,
}

impl MetricsConfig {
    #[must_use]
    pub fn database(&self) -> &Path {
        &self.database
    }

    #[must_use]
    pub fn retention(&self) -> &[Tier] {
        &self.retention
    }

    /// The finest tier's resolution, in seconds.
    #[must_use]
    pub fn finest_secs(&self) -> u64 {
        self.retention
            .iter()
            .map(|tier| tier.resolution_secs)
            .min()
            .unwrap_or(0)
    }

    /// Checks that every tier has a resolution and keeps at least one point.
    ///
    /// # Errors
    ///
    /// Names the bad tier.
    pub fn validate(&self) -> Result<(), String> {
        if self.retention.is_empty() {
            return Err(String::from("metrics.retention needs at least one tier"));
        }
        for tier in &self.retention {
            if tier.resolution_secs == 0 || tier.keep_secs < tier.resolution_secs {
                return Err(format!(
                    "metrics.retention: resolution_secs {} must be > 0 and <= keep_secs {}",
                    tier.resolution_secs, tier.keep_secs
                ));
            }
        }
        Ok(())
    }
}

/// One resolution of history.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tier {
    resolution_secs: u64,
    keep_secs: u64,
}

impl Tier {
    #[must_use]
    pub fn new(resolution_secs: u64, keep_secs: u64) -> Self {
        Self {
            resolution_secs,
            keep_secs,
        }
    }

    #[must_use]
    pub fn resolution_secs(&self) -> u64 {
        self.resolution_secs
    }

    #[must_use]
    pub fn keep_secs(&self) -> u64 {
        self.keep_secs
    }
}
