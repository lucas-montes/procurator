//! The IR: one deployment file, validated, as a graph.
//!
//! Entities live in tables, and edges point into them by typed index
//! (service → VM, port → service, route → port, health and metrics → port).
//! Typed IDs name entities across models, so two generations compare by ID.
//! A [`Model`] is only built by [`Model::parse`], so holding one means the
//! file passed every rule.

use std::borrow::Cow;
use std::fmt;

use serde::Deserialize;

pub mod cluster;
pub mod diff;
pub mod resolve;

/// One scope's desired state: a deployment file, resolved.
#[derive(Debug)]
pub struct Model<'a> {
    project: Cow<'a, str>,
    environment: Cow<'a, str>,
    revision: Cow<'a, str>,
    vms: Vec<Vm<'a>>,
    volumes: Vec<Volume<'a>>,
    services: Vec<Service<'a>>,
    secrets: Vec<Secret<'a>>,
    ports: Vec<Port<'a>>,
    routes: Vec<Route<'a>>,
}

impl<'a> Model<'a> {
    /// The scope this model replaces when published.
    fn scope(&self) -> ScopeId<'_> {
        ScopeId {
            project: &self.project,
            environment: &self.environment,
        }
    }

    /// The cluster-wide ID of `vm`, one of this model's VMs.
    fn vm_id<'m>(&'m self, vm: &'m Vm<'a>) -> VmId<'m> {
        VmId {
            scope: self.scope(),
            id: &vm.id,
        }
    }

    /// The cluster-wide ID of `service`, one of this model's services.
    fn service_id(&self, service: ServiceIx) -> ServiceId<'_> {
        let service = &self.services[service.0];
        ServiceId {
            vm: self.vm_id(&self.vms[service.vm.0]),
            name: &service.name,
        }
    }

    fn vm_by_id(&self, id: &str) -> Option<VmIx> {
        self.vms.iter().position(|vm| vm.id == id).map(VmIx)
    }

    fn service_by_name(&self, vm: VmIx, name: &str) -> Option<ServiceIx> {
        self.services_of(vm)
            .find(|(_, service)| service.name == name)
            .map(|(ix, _)| ix)
    }

    fn volumes_of(&self, vm: VmIx) -> impl Iterator<Item = &Volume<'a>> {
        self.volumes.iter().filter(move |volume| volume.vm == vm)
    }

    fn services_of(&self, vm: VmIx) -> impl Iterator<Item = (ServiceIx, &Service<'a>)> {
        self.services
            .iter()
            .enumerate()
            .filter(move |(_, service)| service.vm == vm)
            .map(|(ix, service)| (ServiceIx(ix), service))
    }

    fn secrets_of(&self, service: ServiceIx) -> impl Iterator<Item = &Secret<'a>> {
        self.secrets
            .iter()
            .filter(move |secret| secret.service == service)
    }

    fn ports_of(&self, service: ServiceIx) -> impl Iterator<Item = &Port<'a>> {
        self.ports
            .iter()
            .filter(move |port| port.service == service)
    }

    fn routes_of(&self, service: ServiceIx) -> impl Iterator<Item = &Route<'a>> {
        self.routes
            .iter()
            .filter(move |route| self.ports[route.port.0].service == service)
    }

    fn port_name(&self, port: PortIx) -> &str {
        &self.ports[port.0].name
    }
}

impl Vm<'_> {
    /// The worker a static placement names.
    fn worker(&self) -> &str {
        let Placement::Static { worker } = &self.placement;
        worker
    }
}

/// A VM: the placement unit.
#[derive(Debug)]
struct Vm<'a> {
    id: Cow<'a, str>,
    placement: Placement<'a>,
    cpus: u32,
    memory_mib: u64,
    kernel: Cow<'a, str>,
    initramfs: Cow<'a, str>,
    cmdline: Cow<'a, str>,
}

/// Where a VM runs; the control plane resolves it to a worker.
#[derive(Debug)]
enum Placement<'a> {
    Static { worker: Cow<'a, str> },
}

/// A persistent disk of a VM.
#[derive(Debug)]
struct Volume<'a> {
    vm: VmIx,
    serial: Cow<'a, str>,
    size_mib: u64,
    mount: Cow<'a, str>,
}

/// A service: one process, run as the systemd unit `<name>.service`.
#[derive(Debug)]
struct Service<'a> {
    vm: VmIx,
    name: Cow<'a, str>,
    package: Cow<'a, str>,
    command: Vec<Cow<'a, str>>,
    config: Option<Cow<'a, str>>,
    reload: Reload,
    health: Option<Endpoint<'a>>,
    metrics: Option<Endpoint<'a>>,
}

/// What a config change does to a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    Restart,
    Signal(Signal),
}

impl fmt::Display for Reload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Restart => f.write_str("restart"),
            Self::Signal(signal) => signal.fmt(f),
        }
    }
}

/// The signals a service may reload on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Signal {
    #[serde(rename = "SIGHUP")]
    Hup,
    #[serde(rename = "SIGUSR1")]
    Usr1,
    #[serde(rename = "SIGUSR2")]
    Usr2,
}

impl Signal {
    /// The name as the file and systemd spell it.
    fn as_str(self) -> &'static str {
        match self {
            Self::Hup => "SIGHUP",
            Self::Usr1 => "SIGUSR1",
            Self::Usr2 => "SIGUSR2",
        }
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A secret's name; the worker sets its value as a systemd credential.
#[derive(Debug)]
struct Secret<'a> {
    service: ServiceIx,
    name: Cow<'a, str>,
}

/// A named port of a service.
#[derive(Debug)]
struct Port<'a> {
    service: ServiceIx,
    name: Cow<'a, str>,
    number: u16,
}

/// An ingress route to a port, by host.
#[derive(Debug)]
struct Route<'a> {
    port: PortIx,
    host: Cow<'a, str>,
}

/// An HTTP endpoint on a port: health or metrics.
#[derive(Debug)]
struct Endpoint<'a> {
    port: PortIx,
    path: Cow<'a, str>,
}

/// A VM's position in [`Model::vms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmIx(usize);

/// A service's position in [`Model::services`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceIx(usize);

/// A port's position in [`Model::ports`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PortIx(usize);

/// A scope: the project and environment one file replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScopeId<'m> {
    project: &'m str,
    environment: &'m str,
}

impl fmt::Display for ScopeId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.project, self.environment)
    }
}

/// A VM across the cluster; displayed as its key `<id>.<environment>.<project>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VmId<'m> {
    scope: ScopeId<'m>,
    id: &'m str,
}

impl<'m> VmId<'m> {
    /// Name a VM by its parts, as workers report it.
    #[must_use]
    pub fn new(project: &'m str, environment: &'m str, id: &'m str) -> Self {
        Self {
            scope: ScopeId {
                project,
                environment,
            },
            id,
        }
    }
}

impl fmt::Display for VmId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{}",
            self.id, self.scope.environment, self.scope.project
        )
    }
}

/// A service across the cluster; displayed as `<vm key>/<name>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServiceId<'m> {
    vm: VmId<'m>,
    name: &'m str,
}

impl fmt::Display for ServiceId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.vm, self.name)
    }
}
