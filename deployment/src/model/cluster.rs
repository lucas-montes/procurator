//! Every scope's model together: the cluster's desired state, checked
//! across scopes and against the workers.

use std::fmt;

use super::{Model, ScopeId, VmId};

pub mod plan;
#[cfg(test)]
mod tests;

/// The union of every scope's current model, with the workers they run on.
#[derive(Debug)]
pub struct Cluster<'m> {
    models: &'m [Model<'m>],
    workers: &'m [Worker<'m>],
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
    /// Check `models` together against the inventory `workers`.
    ///
    /// # Errors
    /// When two models share a scope, or a VM is placed on an unknown worker.
    pub fn new(
        models: &'m [Model<'m>],
        workers: &'m [Worker<'m>],
    ) -> Result<Self, ClusterError<'m>> {
        for (i, model) in models.iter().enumerate() {
            let scope = model.scope();
            if models[..i].iter().any(|other| other.scope() == scope) {
                return Err(ClusterError::RepeatedScope(scope));
            }
            for vm in &model.vms {
                let worker = vm.worker();
                if !workers.iter().any(|w| w.id == worker) {
                    return Err(ClusterError::UnknownWorker {
                        vm: model.vm_id(vm),
                        worker,
                    });
                }
            }
        }
        Ok(Self { models, workers })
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

/// Why models can't form a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterError<'m> {
    /// Two models replace the same scope.
    RepeatedScope(ScopeId<'m>),
    /// A VM is placed on a worker the inventory doesn't have.
    UnknownWorker { vm: VmId<'m>, worker: &'m str },
}

impl fmt::Display for ClusterError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepeatedScope(scope) => write!(f, "scope {scope} appears twice"),
            Self::UnknownWorker { vm, worker } => {
                write!(f, "vm {vm}: worker {worker} is not in the inventory")
            }
        }
    }
}

impl std::error::Error for ClusterError<'_> {}
