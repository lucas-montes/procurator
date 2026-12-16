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
pub mod resolve;

/// One scope's desired state: a deployment file, resolved.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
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
}

/// A VM: the placement unit.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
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
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
struct Volume<'a> {
    vm: VmIx,
    serial: Cow<'a, str>,
    size_mib: u64,
    mount: Cow<'a, str>,
}

/// A service: one process, run as the systemd unit `<name>.service`.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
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
enum Reload {
    Restart,
    Signal(Signal),
}

/// The signals a service may reload on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
enum Signal {
    #[serde(rename = "SIGHUP")]
    Hup,
    #[serde(rename = "SIGUSR1")]
    Usr1,
    #[serde(rename = "SIGUSR2")]
    Usr2,
}

/// A secret's name; the worker sets its value as a systemd credential.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
struct Secret<'a> {
    service: ServiceIx,
    name: Cow<'a, str>,
}

/// A named port of a service.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
struct Port<'a> {
    service: ServiceIx,
    name: Cow<'a, str>,
    number: u16,
}

/// An ingress route to a port, by host.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
struct Route<'a> {
    port: PortIx,
    host: Cow<'a, str>,
}

/// An HTTP endpoint on a port: health or metrics.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by diff and plan (T05)"))]
struct Endpoint<'a> {
    port: PortIx,
    path: Cow<'a, str>,
}

/// A VM's position in [`Model::vms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VmIx(usize);

/// A service's position in [`Model::services`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ServiceIx(usize);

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

impl fmt::Display for VmId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{}",
            self.id, self.scope.environment, self.scope.project
        )
    }
}
