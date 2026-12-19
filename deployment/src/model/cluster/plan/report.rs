//! What workers report, read into the plan's inputs: `register` into a
//! [`Worker`] with its [`Ceiling`], `heartbeat` into [`Status`]. Strings stay
//! borrowed from the message.

use std::fmt;

use commands::common_capnp::{
    UnitState as WireUnit, VmState as WireVm, heartbeat, labels, registration,
};

use super::super::super::VmId;
use super::super::{Ceiling, Worker};
use super::{Status, UnitState, VmState};

#[cfg(test)]
mod tests;

impl<'w> Worker<'w> {
    /// The worker a `register` call describes.
    ///
    /// # Errors
    /// When the message is malformed or names no worker.
    pub fn read(registration: registration::Reader<'w>) -> Result<Self, ReportError> {
        let id = registration.get_worker_id()?.to_str()?;
        if id.trim().is_empty() {
            return Err(ReportError::BlankWorker);
        }
        let ceiling = registration.get_ceiling()?;
        Ok(Self::new(
            id,
            Ceiling::new(ceiling.get_cpus(), ceiling.get_memory_mi_b()),
        ))
    }
}

impl<'m> Status<'m> {
    /// Add what one heartbeat reports, and return the worker that sent it.
    /// VMs without labels come from older specs and aren't the plan's: they
    /// are skipped.
    ///
    /// # Errors
    /// When the message is malformed, names no worker, or has partial labels.
    pub fn read(&mut self, heartbeat: heartbeat::Reader<'m>) -> Result<&'m str, ReportError> {
        let worker = heartbeat.get_worker_id()?.to_str()?;
        if worker.trim().is_empty() {
            return Err(ReportError::BlankWorker);
        }
        self.worker(worker);
        for vm in heartbeat.get_vms()? {
            let Some(id) = read_labels(vm.get_labels()?)? else {
                continue;
            };
            let state = match vm.get_state()? {
                WireVm::Running => VmState::Running,
                WireVm::Failed => VmState::Failed,
                WireVm::Paused => VmState::Paused,
            };
            self.vm(worker, id, state);
            for unit in vm.get_units()? {
                let state = match unit.get_state()? {
                    WireUnit::Active => UnitState::Active,
                    WireUnit::Inactive => UnitState::Inactive,
                    WireUnit::Failed => UnitState::Failed,
                };
                self.unit(worker, id, unit.get_service()?.to_str()?, state);
            }
        }
        Ok(worker)
    }
}

/// A VM's identity, or none when every label is empty.
fn read_labels(labels: labels::Reader<'_>) -> Result<Option<VmId<'_>>, ReportError> {
    let project = labels.get_project()?.to_str()?;
    let environment = labels.get_environment()?.to_str()?;
    let vm = labels.get_vm()?.to_str()?;
    match (project.is_empty(), environment.is_empty(), vm.is_empty()) {
        (true, true, true) => Ok(None),
        (false, false, false) => Ok(Some(VmId::new(project, environment, vm))),
        _ => Err(ReportError::PartialLabels),
    }
}

/// Why a report can't be read.
#[derive(Debug)]
pub enum ReportError {
    /// The message doesn't decode.
    Wire(capnp::Error),
    /// The worker id is empty.
    BlankWorker,
    /// A VM has some labels but not all.
    PartialLabels,
}

impl From<capnp::Error> for ReportError {
    fn from(error: capnp::Error) -> Self {
        Self::Wire(error)
    }
}

impl From<std::str::Utf8Error> for ReportError {
    fn from(error: std::str::Utf8Error) -> Self {
        Self::Wire(error.into())
    }
}

impl From<capnp::NotInSchema> for ReportError {
    fn from(error: capnp::NotInSchema) -> Self {
        Self::Wire(error.into())
    }
}

impl fmt::Display for ReportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wire(error) => write!(f, "malformed report: {error}"),
            Self::BlankWorker => f.write_str("the worker id is empty"),
            Self::PartialLabels => f.write_str("a vm has partial labels"),
        }
    }
}

impl std::error::Error for ReportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Wire(error) => Some(error),
            Self::BlankWorker | Self::PartialLabels => None,
        }
    }
}
