//! Backend-neutral parts of a VM spec and of the commands, borrowed from
//! the message: a VM's labels, its services and its routes.

fn non_empty(value: &str) -> Option<&str> {
    if value.is_empty() { None } else { Some(value) }
}

fn require_non_empty<'a>(value: &'a str, field: &'static str) -> Result<&'a str, capnp::Error> {
    if value.is_empty() {
        Err(capnp::Error::failed(format!(
            "required field '{field}' is empty"
        )))
    } else {
        Ok(value)
    }
}

/// A VM's identity (`Labels`); its key is `<vm>.<environment>.<project>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LabelsRef<'a> {
    project: &'a str,
    environment: &'a str,
    vm: &'a str,
}

impl<'a> LabelsRef<'a> {
    /// Reads `labels`, all three set.
    ///
    /// # Errors
    ///
    /// When a label is missing or not UTF-8.
    pub fn read(labels: commands::common_capnp::labels::Reader<'a>) -> Result<Self, capnp::Error> {
        Ok(Self {
            project: require_non_empty(labels.get_project()?.to_str()?, "labels.project")?,
            environment: require_non_empty(
                labels.get_environment()?.to_str()?,
                "labels.environment",
            )?,
            vm: require_non_empty(labels.get_vm()?.to_str()?, "labels.vm")?,
        })
    }

    pub fn project(&self) -> &'a str {
        self.project
    }

    pub fn environment(&self) -> &'a str {
        self.environment
    }

    pub fn vm(&self) -> &'a str {
        self.vm
    }

    /// Whether `key` is `<vm>.<environment>.<project>`.
    pub fn is_key(&self, key: &str) -> bool {
        key.strip_prefix(self.vm)
            .and_then(|rest| rest.strip_prefix('.'))
            .and_then(|rest| rest.strip_prefix(self.environment))
            .and_then(|rest| rest.strip_prefix('.'))
            == Some(self.project)
    }

    /// `<vm>.<environment>.<project>`.
    pub fn key(&self) -> String {
        format!("{}.{}.{}", self.vm, self.environment, self.project)
    }
}

/// One service of a VM spec, borrowed from the message.
#[derive(Debug, Clone)]
pub struct ServiceRef<'a> {
    name: &'a str,
    package: &'a str,
    command: Vec<&'a str>,
    config: Option<&'a str>,
    reload_signal: Option<&'a str>,
    secrets: Vec<&'a str>,
    health: Option<EndpointRef<'a>>,
    metrics: Option<EndpointRef<'a>>,
}

impl<'a> ServiceRef<'a> {
    /// Reads `service`.
    ///
    /// # Errors
    ///
    /// When a field is missing or not UTF-8, or the command is empty.
    pub fn read(
        service: commands::common_capnp::service::Reader<'a>,
    ) -> Result<Self, capnp::Error> {
        let mut command = Vec::new();
        for arg in service.get_command()? {
            command.push(arg?.to_str()?);
        }
        if command.is_empty() {
            return Err(capnp::Error::failed(String::from(
                "service command is empty",
            )));
        }
        let mut secrets = Vec::new();
        for secret in service.get_secrets()? {
            secrets.push(secret?.to_str()?);
        }
        Ok(Self {
            name: require_non_empty(service.get_name()?.to_str()?, "service.name")?,
            package: require_non_empty(service.get_package()?.to_str()?, "service.package")?,
            command,
            config: non_empty(service.get_config()?.to_str()?),
            reload_signal: non_empty(service.get_reload_signal()?.to_str()?),
            secrets,
            health: if service.has_health() {
                Some(EndpointRef::read(service.get_health()?)?)
            } else {
                None
            },
            metrics: if service.has_metrics() {
                Some(EndpointRef::read(service.get_metrics()?)?)
            } else {
                None
            },
        })
    }

    pub fn name(&self) -> &'a str {
        self.name
    }

    pub fn package(&self) -> &'a str {
        self.package
    }

    pub fn command(&self) -> &[&'a str] {
        &self.command
    }

    pub fn config(&self) -> Option<&'a str> {
        self.config
    }

    pub fn reload_signal(&self) -> Option<&'a str> {
        self.reload_signal
    }

    pub fn secrets(&self) -> &[&'a str] {
        &self.secrets
    }

    pub fn health(&self) -> Option<EndpointRef<'a>> {
        self.health
    }

    pub fn metrics(&self) -> Option<EndpointRef<'a>> {
        self.metrics
    }
}

/// One ingress route of the spec, borrowed from the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteRef<'a> {
    host: &'a str,
    service: &'a str,
    port: u16,
}

impl<'a> RouteRef<'a> {
    /// Reads `route`.
    ///
    /// # Errors
    ///
    /// When a field is missing or not UTF-8.
    pub fn read(route: commands::common_capnp::route::Reader<'a>) -> Result<Self, capnp::Error> {
        Ok(Self {
            host: require_non_empty(route.get_host()?.to_str()?, "routes.host")?,
            service: require_non_empty(route.get_service()?.to_str()?, "routes.service")?,
            port: route.get_port(),
        })
    }

    #[must_use]
    pub fn host(&self) -> &'a str {
        self.host
    }

    #[must_use]
    pub fn service(&self) -> &'a str {
        self.service
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// An HTTP endpoint of a service on its VM: health or metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointRef<'a> {
    port: u16,
    path: &'a str,
}

impl<'a> EndpointRef<'a> {
    /// Reads `endpoint`; an empty path is `/`.
    ///
    /// # Errors
    ///
    /// When the path is not UTF-8.
    pub fn read(
        endpoint: commands::common_capnp::endpoint::Reader<'a>,
    ) -> Result<Self, capnp::Error> {
        let path = endpoint.get_path()?.to_str()?;
        Ok(Self {
            port: endpoint.get_port(),
            path: if path.is_empty() { "/" } else { path },
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn path(&self) -> &'a str {
        self.path
    }
}
