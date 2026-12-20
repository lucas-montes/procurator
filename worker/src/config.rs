use std::{
    net::SocketAddr,
    num::{NonZeroU32, NonZeroU64},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;

use crate::vmm::Factory;

#[derive(Debug, Deserialize)]
pub struct Config<F: Factory> {
    rpc_listen_addr: SocketAddr,
    health_tick_millis: NonZeroU64,
    /// This worker's id, matching the control-plane declared inventory.
    /// Required: blank ids fail startup.
    worker_id: String,
    /// Control-plane address the worker dials to register and heartbeat.
    master_addr: SocketAddr,
    /// Interval between heartbeat pushes.
    heartbeat_interval_millis: NonZeroU64,
    proxy: ProxyConfig,
    /// The app ingress (D5); none: apps are not served through the worker.
    ingress: Option<IngressConfig>,
    /// A TOML table of `name = "value"`: the secrets services get as
    /// credentials. None: services get none.
    secrets_file: Option<PathBuf>,
    metrics: MetricsConfig,
    health: HealthConfig,
    vmm: F::Config,
}

/// `[metrics]`: how often the worker samples and how much it keeps for the
/// control plane to pull.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsConfig {
    /// How often host, VM and service metrics are sampled.
    collect_interval_millis: NonZeroU64,
    /// How often an app's `/metrics` page is read, at most.
    app_scrape_interval_millis: NonZeroU64,
    /// Bytes of samples kept for `metrics(since)`; the oldest go first.
    buffer_bytes: usize,
}

impl MetricsConfig {
    #[must_use]
    pub fn collect_interval(&self) -> Duration {
        Duration::from_millis(self.collect_interval_millis.get())
    }
    #[must_use]
    pub fn app_scrape_interval(&self) -> Duration {
        Duration::from_millis(self.app_scrape_interval_millis.get())
    }
    #[must_use]
    pub fn buffer_bytes(&self) -> usize {
        self.buffer_bytes
    }
}

/// `[health]`: the prober of the services' health endpoints.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthConfig {
    interval_millis: NonZeroU64,
    timeout_millis: NonZeroU64,
    /// Failed checks in a row before a service is failing.
    retries: NonZeroU32,
}

impl HealthConfig {
    #[must_use]
    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.interval_millis.get())
    }
    #[must_use]
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_millis.get())
    }
    #[must_use]
    pub fn retries(&self) -> u32 {
        self.retries.get()
    }
}

/// Where the app ingress listens and the domain its hosts end in.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngressConfig {
    listen_addr: SocketAddr,
    /// A request for `<service>.<environment>.<system>.<domain>` reaches the
    /// service.
    domain: String,
    /// Where other workers reach this ingress (`host:port`), registered with
    /// the control plane. None: other workers cannot call services here.
    #[serde(default)]
    advertise_addr: Option<String>,
    /// Shared by the cluster's workers: a request carrying it is a call
    /// another worker forwards. None: no calls across workers.
    #[serde(default)]
    peer_secret: Option<String>,
}

impl IngressConfig {
    #[must_use]
    pub fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }
    #[must_use]
    pub fn domain(&self) -> &str {
        &self.domain
    }
    #[must_use]
    pub fn advertise_addr(&self) -> Option<&str> {
        self.advertise_addr.as_deref()
    }
    #[must_use]
    pub fn peer_secret(&self) -> Option<&str> {
        self.peer_secret.as_deref()
    }
}

impl<F: Factory> Config<F> {
    #[must_use]
    pub fn vmm(&self) -> &F::Config {
        &self.vmm
    }
    #[must_use]
    pub fn rpc_listen_addr(&self) -> SocketAddr {
        self.rpc_listen_addr
    }
    #[must_use]
    pub fn master_addr(&self) -> SocketAddr {
        self.master_addr
    }
    #[must_use]
    pub fn heartbeat_interval_millis(&self) -> NonZeroU64 {
        self.heartbeat_interval_millis
    }
    #[must_use]
    pub fn health_tick_millis(&self) -> NonZeroU64 {
        self.health_tick_millis
    }
    #[must_use]
    pub fn metrics(&self) -> MetricsConfig {
        self.metrics
    }
    #[must_use]
    pub fn health(&self) -> HealthConfig {
        self.health
    }
    /// Moves out the secrets file, if any.
    pub fn take_secrets_file(&mut self) -> Option<PathBuf> {
        self.secrets_file.take()
    }
    /// Moves out the ingress settings, if any.
    pub fn take_ingress(&mut self) -> Option<IngressConfig> {
        self.ingress.take()
    }
    /// Moves out the parts the worker's tasks own: the proxy settings, the
    /// VMM settings and the worker id.
    #[must_use]
    pub fn into_owned_parts(self) -> (ProxyConfig, F::Config, String) {
        (self.proxy, self.vmm, self.worker_id)
    }
}

impl<F: Factory> Config<F> {
    pub fn from_file(path: impl AsRef<Path> + std::fmt::Debug) -> Self {
        let contents = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            tracing::error!(path = ?path, error = %e, "Could not read config");
            std::process::exit(1);
        });

        let config: Self = toml::from_str(&contents).unwrap_or_else(|e| {
            tracing::error!(path = ?path, error = %e, "Failed to parse config");
            std::process::exit(1);
        });

        config.validate().unwrap_or_else(|e| {
            tracing::error!(path = ?path, error = %e, "Invalid worker config");
            std::process::exit(1);
        });

        config
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.worker_id.trim().is_empty() {
            return Err(ConfigError::EmptyWorkerId);
        }
        self.proxy.validate(self.rpc_listen_addr)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyConfig {
    public_listen_addr: SocketAddr,
    tls_cert_path: PathBuf,
    tls_key_path: PathBuf,
    base_domain: String,
    jwt_hs256_secret: String,
    upstream_request_timeout_millis: NonZeroU64,
}

impl ProxyConfig {
    #[must_use]
    pub fn tls_key_path(&self) -> &std::path::Path {
        &self.tls_key_path
    }
    #[must_use]
    pub fn tls_cert_path(&self) -> &std::path::Path {
        &self.tls_cert_path
    }
    #[must_use]
    pub fn public_listen_addr(&self) -> SocketAddr {
        self.public_listen_addr
    }
    #[must_use]
    pub fn upstream_request_timeout_millis(&self) -> NonZeroU64 {
        self.upstream_request_timeout_millis
    }
    /// Moves out the JWT secret and the base domain, which the proxy state
    /// owns for its lifetime.
    #[must_use]
    pub fn into_jwt_secret_and_base_domain(self) -> (String, String) {
        (self.jwt_hs256_secret, self.base_domain)
    }
    fn validate(&self, rpc_listen_addr: SocketAddr) -> Result<(), ConfigError> {
        if self.public_listen_addr == rpc_listen_addr {
            return Err(ConfigError::ListenerConflict {
                rpc_listen_addr,
                proxy_listen_addr: self.public_listen_addr,
            });
        }

        if self.jwt_hs256_secret.trim().is_empty() {
            return Err(ConfigError::EmptyProxyJwtSecret);
        }

        if self.base_domain.trim().is_empty() {
            return Err(ConfigError::EmptyProxyBaseDomain);
        }

        Ok(())
    }
}

#[derive(Debug)]
enum ConfigError {
    ListenerConflict {
        rpc_listen_addr: SocketAddr,
        proxy_listen_addr: SocketAddr,
    },
    EmptyProxyJwtSecret,
    EmptyProxyBaseDomain,
    EmptyWorkerId,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::ListenerConflict {
                rpc_listen_addr,
                proxy_listen_addr,
            } => write!(
                f,
                "rpc and proxy listeners must be different (rpc: {rpc_listen_addr}, proxy: {proxy_listen_addr})"
            ),
            ConfigError::EmptyProxyJwtSecret => {
                write!(f, "proxy.jwt_hs256_secret must not be empty")
            }
            ConfigError::EmptyProxyBaseDomain => {
                write!(f, "proxy.base_domain must not be empty")
            }
            ConfigError::EmptyWorkerId => {
                write!(f, "worker_id must not be empty")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, path::PathBuf};

    use super::{Config, ProxyConfig};
    use crate::test_support::FakeFactory;

    /// A worker config in TOML; `extra` holds top-level keys, which TOML
    /// requires before the first table.
    fn worker_toml(extra: &str) -> String {
        format!(
            r#"
rpc_listen_addr = "127.0.0.1:8080"
health_tick_millis = 1000
heartbeat_interval_millis = 7000
{extra}

[health]
interval_millis = 10000
retries = 3
timeout_millis = 2000

[metrics]
app_scrape_interval_millis = 30000
buffer_bytes = 4194304
collect_interval_millis = 15000

[proxy]
public_listen_addr = "0.0.0.0:8443"
tls_cert_path = "/tmp/cert.pem"
tls_key_path = "/tmp/key.pem"
base_domain = "vm.example.test"
jwt_hs256_secret = "super-secret"
upstream_request_timeout_millis = 30000

[vmm]
"#,
        )
    }

    fn parse(extra: &str) -> Config<FakeFactory> {
        let config: Config<FakeFactory> =
            toml::from_str(&worker_toml(extra)).expect("test config must parse");
        config.validate().expect("test config must validate");
        config
    }

    fn proxy_config() -> ProxyConfig {
        ProxyConfig {
            public_listen_addr: "0.0.0.0:8443".parse().expect("valid socket addr"),
            tls_cert_path: PathBuf::from("/tmp/procurator2-worker-test-cert.pem"),
            tls_key_path: PathBuf::from("/tmp/procurator2-worker-test-key.pem"),
            base_domain: "vm.example.test".to_string(),
            jwt_hs256_secret: "super-secret".to_string(),
            upstream_request_timeout_millis: std::num::NonZeroU64::new(30_000).expect("non-zero"),
        }
    }

    #[test]
    fn rejects_same_listener_for_rpc_and_proxy() {
        let mut proxy = proxy_config();
        let addr: SocketAddr = "127.0.0.1:8443".parse().expect("valid socket addr");
        proxy.public_listen_addr = addr;

        let result = proxy.validate(addr);
        assert!(result.is_err());
    }

    #[test]
    fn rejects_empty_jwt_secret() {
        let mut proxy = proxy_config();
        proxy.jwt_hs256_secret = "   ".to_string();

        let rpc_addr: SocketAddr = "127.0.0.1:8080".parse().expect("valid socket addr");
        let result = proxy.validate(rpc_addr);

        assert!(result.is_err());
    }

    #[test]
    fn rejects_empty_base_domain() {
        let mut proxy = proxy_config();
        proxy.base_domain = " ".to_string();

        let rpc_addr: SocketAddr = "127.0.0.1:8080".parse().expect("valid socket addr");
        let result = proxy.validate(rpc_addr);

        assert!(result.is_err());
    }

    #[test]
    fn parses_pull_fields() {
        let config = parse(
            r#"worker_id = "w1"
master_addr = "127.0.0.1:5000""#,
        );

        assert_eq!(config.worker_id, "w1");
        assert_eq!(config.master_addr.to_string(), "127.0.0.1:5000");
        assert_eq!(config.heartbeat_interval_millis.get(), 7000);
    }

    #[test]
    fn rejects_missing_worker_id() {
        let result = toml::from_str::<Config<FakeFactory>>(&worker_toml(
            r#"master_addr = "127.0.0.1:5000""#,
        ));
        assert!(result.is_err(), "missing worker_id must fail to parse");
    }

    #[test]
    fn rejects_blank_worker_id() {
        let config: Config<FakeFactory> = toml::from_str(&worker_toml(
            r#"worker_id = "  "
master_addr = "127.0.0.1:5000""#,
        ))
        .expect("blank worker_id still parses as TOML");
        assert!(
            config.validate().is_err(),
            "blank worker_id must fail validation"
        );
    }

    #[test]
    fn rejects_missing_master_addr() {
        let result = toml::from_str::<Config<FakeFactory>>(&worker_toml(r#"worker_id = "w1""#));
        assert!(result.is_err(), "missing master_addr must fail to parse");
    }

    #[test]
    fn parses_nix_rendered_shape_for_real_backend() {
        use crate::ch::Factory as ChFactory;

        // Mirrors the TOML that nix/modules/worker renders from its
        // config.nix and the user's `settings` (keys sorted, as pkgs.formats.toml writes
        // them); if the module adds a key, add it here too.
        let rendered = r#"
health_tick_millis = 1000
heartbeat_interval_millis = 5000
master_addr = "192.168.1.10:7001"
rpc_listen_addr = "0.0.0.0:7100"
worker_id = "worker-1"

[ingress]
domain = "apps.local"
listen_addr = "0.0.0.0:18100"

[health]
interval_millis = 10000
retries = 3
timeout_millis = 2000

[metrics]
app_scrape_interval_millis = 30000
buffer_bytes = 4194304
collect_interval_millis = 15000

[proxy]
base_domain = "vm.example.test"
jwt_hs256_secret = "super-secret"
public_listen_addr = "0.0.0.0:8443"
tls_cert_path = "/var/lib/procurator-worker/tls/server.crt"
tls_key_path = "/var/lib/procurator-worker/tls/server.key"
upstream_request_timeout_millis = 30000

[vmm]
hotplug_cpus = 8
hotplug_memory_mib = 16384
virtiofsd_path = "/bin/virtiofsd"
binary_path = "/bin/cloud-hypervisor"
bridge_gateway = "10.0.0.1"
bridge_name = "br0"
guest_log_bytes = 1048576
guest_spans_kept = 256
ip_netmask = "255.0.0.0"
ip_pool_end = "10.255.255.254"
ip_pool_start = "10.0.0.2"
runtime_dir = "/var/lib/procurator-worker/run"
state_dir = "/var/lib/procurator-worker"
"#;
        let mut config: Config<ChFactory> =
            toml::from_str(rendered).expect("nix-shaped config must parse");
        config.validate().expect("nix-shaped config must validate");
        assert_eq!(config.worker_id, "worker-1");
        assert_eq!(config.master_addr.to_string(), "192.168.1.10:7001");
        assert_eq!(config.heartbeat_interval_millis.get(), 5000);
        let ingress = config.take_ingress().expect("ingress is set");
        assert_eq!(ingress.domain(), "apps.local");
    }
}
