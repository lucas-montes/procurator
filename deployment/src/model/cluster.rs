//! Every scope's model together: the cluster's desired state, checked
//! across scopes and against the workers.

use std::fmt;

use super::{Model, ScopeId, ServiceId, VmId};

pub mod plan;
#[cfg(test)]
mod tests;

/// The union of every scope's current model, with the workers they run on.
/// A scope that does not fit (a VM on an unknown worker, a call nothing
/// answers) is held: the plan leaves its VMs as they are, and the other
/// scopes carry on.
#[derive(Debug)]
pub struct Cluster<'m> {
    models: &'m [Model<'m>],
    workers: &'m [Worker<'m>],
    /// Why each held scope does not fit, one per scope.
    held: Vec<ClusterError<'m>>,
}

/// A worker of the inventory.
#[derive(Debug, Clone, Copy)]
pub struct Worker<'w> {
    id: &'w str,
    ceiling: Ceiling,
}

impl<'w> Worker<'w> {
    /// The worker's id.
    #[must_use]
    pub fn id(&self) -> &'w str {
        self.id
    }

    /// Worker `id`, whose VMs can grow live up to `ceiling`.
    #[must_use]
    pub fn new(id: &'w str, ceiling: Ceiling) -> Self {
        Self { id, ceiling }
    }
}

/// The most a VM can grow to without a replace: the hotplug maximum the
/// worker boots every VM with.
#[derive(Debug, Clone, Copy)]
pub struct Ceiling {
    cpus: u32,
    memory_mib: u64,
}

impl Ceiling {
    #[must_use]
    pub fn new(cpus: u32, memory_mib: u64) -> Self {
        Self { cpus, memory_mib }
    }
}

impl<'m> Cluster<'m> {
    /// Check `models` together against the inventory `workers`. A scope with
    /// a VM placed on an unknown worker, or a service calling a service or
    /// port no model has, is held ([`Self::held`]).
    ///
    /// # Errors
    /// When two models share a scope.
    pub fn new(
        models: &'m [Model<'m>],
        workers: &'m [Worker<'m>],
    ) -> Result<Self, ClusterError<'m>> {
        let mut held = Vec::new();
        for (i, model) in models.iter().enumerate() {
            let scope = model.scope();
            if models[..i].iter().any(|other| other.scope() == scope) {
                return Err(ClusterError::RepeatedScope(scope));
            }
            if let Some(error) = misfit(model, models, workers) {
                held.push(error);
            }
        }
        Ok(Self {
            models,
            workers,
            held,
        })
    }

    /// Why each held scope does not fit: the plan has no step for its VMs.
    #[must_use]
    pub fn held(&self) -> &[ClusterError<'m>] {
        &self.held
    }

    /// Why `scope` is held, if it is.
    #[must_use]
    pub fn held_for(&self, scope: ScopeId<'_>) -> Option<&ClusterError<'m>> {
        self.held.iter().find(|error| error.scope() == scope)
    }

    fn ceiling(&self, worker: &str) -> Option<Ceiling> {
        self.workers
            .iter()
            .find(|w| w.id == worker)
            .map(|w| w.ceiling)
    }

    /// Whether `vm` is desired on `worker`.
    fn desired_on(&self, worker: &str, vm: VmId<'_>) -> bool {
        self.models.iter().any(|model| {
            model
                .vms
                .iter()
                .any(|v| v.worker() == worker && model.vm_id(v) == vm)
        })
    }

    /// Whether `vm` is desired anywhere.
    fn desired(&self, vm: VmId<'_>) -> bool {
        self.models
            .iter()
            .any(|model| model.vms.iter().any(|v| model.vm_id(v) == vm))
    }
}

/// The first reason `model` does not fit the others and the inventory.
/// Why every model answers calls, held ones too: a held scope still runs,
/// so its callers do not fall with it.
fn misfit<'m>(
    model: &'m Model<'m>,
    models: &'m [Model<'m>],
    workers: &[Worker<'_>],
) -> Option<ClusterError<'m>> {
    for vm in &model.vms {
        let worker = vm.worker();
        if !workers.iter().any(|w| w.id == worker) {
            return Some(ClusterError::UnknownWorker {
                vm: model.vm_id(vm),
                worker,
            });
        }
    }
    model
        .calls
        .iter()
        .find(|call| !models.iter().any(|m| m.answers(&call.target, &call.port)))
        .map(|call| ClusterError::UnknownCall {
            service: model.service_id(call.service),
            target: &call.target,
            port: &call.port,
        })
}

/// Why models can't form a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterError<'m> {
    /// Two models replace the same scope.
    RepeatedScope(ScopeId<'m>),
    /// A VM is placed on a worker the inventory doesn't have.
    UnknownWorker { vm: VmId<'m>, worker: &'m str },
    /// A service calls a service or port that no scope has.
    UnknownCall {
        service: ServiceId<'m>,
        target: &'m str,
        port: &'m str,
    },
}

impl<'m> ClusterError<'m> {
    /// The scope the error belongs to.
    #[must_use]
    pub fn scope(&self) -> ScopeId<'m> {
        match self {
            Self::RepeatedScope(scope) => *scope,
            Self::UnknownWorker { vm, .. } => vm.scope,
            Self::UnknownCall { service, .. } => service.vm.scope,
        }
    }
}

impl fmt::Display for ClusterError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepeatedScope(scope) => write!(f, "scope {scope} appears twice"),
            Self::UnknownWorker { vm, worker } => {
                write!(f, "vm {vm}: worker {worker} is not in the inventory")
            }
            Self::UnknownCall {
                service,
                target,
                port,
            } => write!(
                f,
                "service {service} calls {target} port {port}, which no deployment has"
            ),
        }
    }
}

impl std::error::Error for ClusterError<'_> {}
