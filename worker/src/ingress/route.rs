//! One route of the ingress to a VM, owned by the VM's handle.

/// Requests for `<host>.<ingress domain>` go to `port` on the VM, counted
/// for `service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngressRoute {
    /// `<service>.<environment>.<system>`, lowercase.
    host: String,
    service: String,
    port: u16,
}

impl IngressRoute {
    #[must_use]
    pub fn new(host: &str, service: &str, port: u16) -> Self {
        Self {
            host: host.to_ascii_lowercase(),
            service: service.to_owned(),
            port,
        }
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }
}
