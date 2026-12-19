//! What the worker samples and probes, from its config.

use crate::config::{HealthConfig, MetricsConfig};

#[derive(Debug, Clone, Copy)]
pub struct Settings {
    metrics: MetricsConfig,
    health: HealthConfig,
    /// The app ingress's port: flows to it are named `ingress`.
    ingress_port: Option<u16>,
}

impl Settings {
    pub fn new(metrics: MetricsConfig, health: HealthConfig) -> Self {
        Self {
            metrics,
            health,
            ingress_port: None,
        }
    }

    /// The same settings, knowing the app ingress's port.
    pub fn with_ingress_port(mut self, port: Option<u16>) -> Self {
        self.ingress_port = port;
        self
    }

    pub fn ingress_port(&self) -> Option<u16> {
        self.ingress_port
    }

    pub fn metrics(&self) -> MetricsConfig {
        self.metrics
    }

    pub fn health(&self) -> HealthConfig {
        self.health
    }
}
