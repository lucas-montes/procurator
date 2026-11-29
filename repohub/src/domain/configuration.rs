use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectConfiguration {
    services: HashMap<String, ServiceConfig>,
    dependencies: Vec<DependencyEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependencyEdge {
    from: String,
    to: String,
    connection_type: ConnectionType,
    config: ConnectionConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionType {
    Http,
    Database,
    Cache,
    Queue,
    Grpc,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConnectionConfig {
    port: Option<u16>,
    protocol: Option<String>,
    endpoint: Option<String>,
    env_var_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySpec {
    amount: f64,
    unit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceConfig {
    name: String,
    source: ServiceSource,
    service_type: ServiceType,
    environments: HashMap<String, EnvironmentConfig>,
    ports: Vec<PortMapping>,
    env_vars: HashMap<String, String>,
    health_check: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceType {
    Application,
    Database,
    Cache,
    Proxy,
    Queue,
    Storage,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvironmentConfig {
    enabled: bool,
    resources: ResourceRequirements,
    replicas: u32,
    env_vars: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServiceSource {
    ProjectRepo {
        repo_name: String,
        flake_output: Option<String>,
    },
    NixPackage {
        package: String,
    },
    Flake {
        url: String,
        output: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceRequirements {
    cpu: f64,
    memory: MemorySpec,
    storage: Option<MemorySpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortMapping {
    internal: u16,
    external: Option<u16>,
    protocol: String,
}
