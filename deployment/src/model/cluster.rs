//! Every scope's model together: the cluster's desired state, checked
//! across scopes and against the workers.

use std::fmt;

use super::{Model, Placement, ScopeId, VmId};

#[cfg(test)]
mod tests;

/// The union of every scope's current model.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by plan (T05)"))]
pub struct Cluster<'m, 'a> {
    models: &'m [Model<'a>],
}

impl<'m, 'a> Cluster<'m, 'a> {
    /// Check `models` together against the inventory `workers`.
    ///
    /// # Errors
    /// When two models share a scope, or a VM is placed on an unknown worker.
    pub fn new(models: &'m [Model<'a>], workers: &[&str]) -> Result<Self, ClusterError<'m>> {
        for (i, model) in models.iter().enumerate() {
            let scope = model.scope();
            if models[..i].iter().any(|other| other.scope() == scope) {
                return Err(ClusterError::RepeatedScope(scope));
            }
            for vm in &model.vms {
                let Placement::Static { worker } = &vm.placement;
                if !workers.contains(&worker.as_ref()) {
                    return Err(ClusterError::UnknownWorker {
                        vm: model.vm_id(vm),
                        worker,
                    });
                }
            }
        }
        Ok(Self { models })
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
