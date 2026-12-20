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

use facts::Facts;

pub mod cluster;
pub mod diff;
pub mod facts;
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
    calls: Vec<Call<'a>>,
}

impl<'a> Model<'a> {
    /// The project of the scope this file replaces.
    #[must_use]
    pub fn project(&self) -> &str {
        &self.project
    }

    /// The environment of the scope this file replaces.
    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// The source revision the file was built from (`unknown` when none).
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Every VM with the worker its placement resolves to, in file order.
    pub fn placements(&self) -> impl Iterator<Item = (VmId<'_>, &str)> {
        self.vms.iter().map(|vm| (self.vm_id(vm), vm.worker()))
    }

    /// Every path into the store the file names: boot files, packages and
    /// configs (a boot file is a path inside a store path).
    /// Why: the control plane's label index maps them back to the
    /// generation that introduced them.
    pub fn store_paths(&self) -> impl Iterator<Item = &str> {
        let boot = self
            .vms
            .iter()
            .flat_map(|vm| [vm.kernel.as_ref(), vm.initramfs.as_ref()]);
        let services = self.services.iter().flat_map(|service| {
            std::iter::once(service.package.as_ref()).chain(service.config.as_deref())
        });
        boot.chain(services)
    }

    /// Every service, in file order.
    pub fn services(&self) -> impl Iterator<Item = ServiceInfo<'_, 'a>> {
        (0..self.services.len()).map(|index| ServiceInfo { model: self, index })
    }

    /// Every VM, in file order.
    pub fn vms(&self) -> impl Iterator<Item = VmInfo<'_, 'a>> {
        (0..self.vms.len()).map(|index| VmInfo { model: self, index })
    }

    /// The scope this model replaces when published.
    #[must_use]
    pub fn scope(&self) -> ScopeId<'_> {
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

    /// Whether this scope has the service `host` names (`<service>.<environment>.<project>`)
    /// with a port `port`.
    fn answers(&self, host: &str, port: &str) -> bool {
        let mut parts = host.split('.');
        let (Some(name), Some(environment), Some(project), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        environment == self.environment
            && project == self.project
            && self.services.iter().enumerate().any(|(i, service)| {
                service.name == name && self.ports_of(ServiceIx(i)).any(|p| p.name == port)
            })
    }

    /// The worker of the VM that runs the service with route host `host`
    /// (`<service>.<environment>.<project>`), when this model has it.
    #[must_use]
    pub fn worker_of(&self, host: &str) -> Option<&str> {
        let mut parts = host.split('.');
        let (Some(name), Some(environment), Some(project), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        if environment != self.environment || project != self.project {
            return None;
        }
        self.services
            .iter()
            .find(|service| service.name == name)
            .map(|service| self.vms[service.vm.0].worker())
    }

    fn calls_of(&self, service: ServiceIx) -> impl Iterator<Item = &Call<'a>> {
        self.calls
            .iter()
            .filter(move |call| call.service == service)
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
    tags: Vec<Cow<'a, str>>,
    facts: Facts<'a>,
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
    tags: Vec<Cow<'a, str>>,
    facts: Facts<'a>,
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

/// A call from a service to another one's port, through the ingress.
#[derive(Debug)]
struct Call<'a> {
    service: ServiceIx,
    /// The called service's route host, `<service>.<environment>.<project>`.
    target: Cow<'a, str>,
    port: Cow<'a, str>,
}

/// An HTTP endpoint on a port: health or metrics.
#[derive(Debug)]
struct Endpoint<'a> {
    port: PortIx,
    path: Cow<'a, str>,
}

/// One VM of a [`Model`], for readers outside the crate.
#[derive(Debug, Clone, Copy)]
pub struct VmInfo<'m, 'a> {
    model: &'m Model<'a>,
    index: usize,
}

impl<'m, 'a> VmInfo<'m, 'a> {
    fn vm(&self) -> &'m Vm<'a> {
        &self.model.vms[self.index]
    }

    /// Its cluster-wide ID (`<vm>.<environment>.<project>` as text).
    #[must_use]
    pub fn id(&self) -> VmId<'m> {
        self.model.vm_id(self.vm())
    }

    /// The worker its placement resolves to.
    #[must_use]
    pub fn worker(&self) -> &'m str {
        self.vm().worker()
    }

    #[must_use]
    pub fn cpus(&self) -> u32 {
        self.vm().cpus
    }

    #[must_use]
    pub fn memory_mib(&self) -> u64 {
        self.vm().memory_mib
    }

    /// Its services, in file order.
    pub fn services(&self) -> impl Iterator<Item = ServiceInfo<'m, 'a>> {
        let (model, vm) = (self.model, VmIx(self.index));
        model
            .services
            .iter()
            .enumerate()
            .filter(move |(_, service)| service.vm == vm)
            .map(move |(index, _)| ServiceInfo { model, index })
    }
}

/// One service of a [`Model`], for readers outside the crate.
#[derive(Debug, Clone, Copy)]
pub struct ServiceInfo<'m, 'a> {
    model: &'m Model<'a>,
    index: usize,
}

impl<'m, 'a> ServiceInfo<'m, 'a> {
    fn service(&self) -> &'m Service<'a> {
        &self.model.services[self.index]
    }

    /// The VM that runs it.
    #[must_use]
    pub fn vm(&self) -> VmId<'m> {
        self.model.vm_id(&self.model.vms[self.service().vm.0])
    }

    /// Its name, unique in its VM.
    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.service().name
    }

    /// Its named ports: (name, number).
    pub fn ports(&self) -> impl Iterator<Item = (&'m str, u16)> {
        let index = self.index;
        self.model
            .ports
            .iter()
            .filter(move |port| port.service.0 == index)
            .map(|port| (port.name.as_ref(), port.number))
    }

    /// Whether it declares a health check.
    #[must_use]
    pub fn checked(&self) -> bool {
        self.service().health.is_some()
    }

    /// Its package's store path.
    #[must_use]
    pub fn package(&self) -> &'m str {
        &self.service().package
    }

    /// What a config change does to it.
    #[must_use]
    pub fn reload(&self) -> Reload {
        self.service().reload
    }

    /// Its ingress routes: (host, port name).
    pub fn routes(&self) -> impl Iterator<Item = (&'m str, &'m str)> {
        let model = self.model;
        model
            .routes_of(ServiceIx(self.index))
            .map(move |route| (route.host.as_ref(), model.port_name(route.port)))
    }

    /// The services it calls: (route host of the called service, port name).
    pub fn calls(&self) -> impl Iterator<Item = (&'m str, &'m str)> {
        let index = self.index;
        self.model
            .calls
            .iter()
            .filter(move |call| call.service.0 == index)
            .map(|call| (call.target.as_ref(), call.port.as_ref()))
    }

    /// Its health endpoint: (port name, path).
    #[must_use]
    pub fn health(&self) -> Option<(&'m str, &'m str)> {
        self.endpoint(self.service().health.as_ref())
    }

    /// Its metrics endpoint: (port name, path).
    #[must_use]
    pub fn metrics(&self) -> Option<(&'m str, &'m str)> {
        self.endpoint(self.service().metrics.as_ref())
    }

    fn endpoint(&self, endpoint: Option<&'m Endpoint<'a>>) -> Option<(&'m str, &'m str)> {
        let model = self.model;
        endpoint.map(|endpoint| (model.port_name(endpoint.port), endpoint.path.as_ref()))
    }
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

impl<'m> ServiceId<'m> {
    #[must_use]
    pub fn vm(&self) -> VmId<'m> {
        self.vm
    }

    #[must_use]
    pub fn name(&self) -> &'m str {
        self.name
    }
}

impl fmt::Display for ServiceId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.vm, self.name)
    }
}
