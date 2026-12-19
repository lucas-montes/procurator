//! What the worker samples and probes, from its config.

use crate::config::{HealthConfig, MetricsConfig};

#[derive(Debug, Clone, Copy)]
pub struct Settings {
    metrics: MetricsConfig,
    health: HealthConfig,
}

impl Settings {
    pub fn new(metrics: MetricsConfig, health: HealthConfig) -> Self {
        Self { metrics, health }
    }

    pub fn metrics(&self) -> MetricsConfig {
        self.metrics
    }

    pub fn health(&self) -> HealthConfig {
        self.health
    }
}
