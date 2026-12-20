//! The steps that bring the workers to the desired cluster.
//!
//! Inputs besides the desired models: [`Applied`], the control plane's
//! ledger of acknowledged commands, and [`Status`], what heartbeats say
//! runs. Desired and applied are both models, compared through the same
//! functions as [`Model::diff`]. The plan only lists steps; retries and
//! backoff belong to the reconciler that runs it.

use std::fmt;

use super::super::diff::{Class, Target, What, compare_service, compare_vm_own};
use super::super::{Model, Reload, ServiceIx, Signal, VmId, VmIx};
use super::Cluster;

mod encode;
pub mod report;
#[cfg(test)]
mod tests;

/// The control plane's ledger of acknowledged commands: per VM on a worker,
/// the model its VM-level command (create, resize) came from, and per
/// service, the model its last applied service command came from. During a
/// move, a VM has an entry on both workers.
#[derive(Debug, Default)]
pub struct Applied<'m> {
    vms: Vec<AppliedVm<'m>>,
}

#[derive(Debug)]
struct AppliedVm<'m> {
    worker: &'m str,
    model: &'m Model<'m>,
    vm: VmIx,
    services: Vec<AppliedService<'m>>,
}

#[derive(Debug, Clone, Copy)]
struct AppliedService<'m> {
    model: &'m Model<'m>,
    service: ServiceIx,
}

impl<'m> Applied<'m> {
    /// An empty ledger: nothing applied anywhere.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `worker` runs VM `vm` (boot files and size) as in `model`.
    /// The services already recorded for it stay.
    ///
    /// # Errors
    /// When `model` has no VM `vm`.
    pub fn vm(
        &mut self,
        worker: &'m str,
        model: &'m Model<'m>,
        vm: &str,
    ) -> Result<(), LedgerError> {
        let vm = model.vm_by_id(vm).ok_or(LedgerError::UnknownVm)?;
        let id = model.vm_id(&model.vms[vm.0]);
        match self.entry_mut(worker, id) {
            Some(entry) => {
                entry.model = model;
                entry.vm = vm;
            }
            None => self.vms.push(AppliedVm {
                worker,
                model,
                vm,
                services: Vec::new(),
            }),
        }
        Ok(())
    }

    /// Record that service `service` of VM `vm` on `worker` runs as in `model`.
    ///
    /// # Errors
    /// When `model` lacks the VM or the service, or the VM isn't recorded on
    /// `worker` yet.
    pub fn service(
        &mut self,
        worker: &'m str,
        model: &'m Model<'m>,
        vm: &str,
        service: &str,
    ) -> Result<(), LedgerError> {
        let vm = model.vm_by_id(vm).ok_or(LedgerError::UnknownVm)?;
        let service = model
            .service_by_name(vm, service)
            .ok_or(LedgerError::UnknownService)?;
        let id = model.vm_id(&model.vms[vm.0]);
        let entry = self
            .entry_mut(worker, id)
            .ok_or(LedgerError::VmNotRecorded)?;
        let applied = AppliedService { model, service };
        match entry
            .services
            .iter_mut()
            .find(|s| s.name() == applied.name())
        {
            Some(slot) => *slot = applied,
            None => entry.services.push(applied),
        }
        Ok(())
    }

    fn entry_mut(&mut self, worker: &str, vm: VmId<'_>) -> Option<&mut AppliedVm<'m>> {
        self.vms
            .iter_mut()
            .find(|e| e.worker == worker && e.id() == vm)
    }

    fn entry(&self, worker: &str, vm: VmId<'_>) -> Option<&AppliedVm<'m>> {
        self.vms.iter().find(|e| e.worker == worker && e.id() == vm)
    }
}

impl<'m> AppliedVm<'m> {
    fn id(&self) -> VmId<'m> {
        self.model.vm_id(&self.model.vms[self.vm.0])
    }

    fn service(&self, name: &str) -> Option<AppliedService<'m>> {
        self.services.iter().find(|s| s.name() == name).copied()
    }
}

impl<'m> AppliedService<'m> {
    fn name(self) -> &'m str {
        &self.model.services[self.service.0].name
    }
}

/// Why the ledger refused a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerError {
    UnknownVm,
    UnknownService,
    VmNotRecorded,
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownVm => "the model has no such vm",
            Self::UnknownService => "the vm has no such service",
            Self::VmNotRecorded => "the vm isn't recorded on that worker",
        })
    }
}

impl std::error::Error for LedgerError {}

/// The runtime status from heartbeats: what each worker says runs.
#[derive(Debug, Default)]
pub struct Status<'m> {
    workers: Vec<&'m str>,
    vms: Vec<VmStatus<'m>>,
    units: Vec<UnitStatus<'m>>,
}

#[derive(Debug)]
struct VmStatus<'m> {
    worker: &'m str,
    vm: VmId<'m>,
    state: VmState,
}

#[derive(Debug)]
struct UnitStatus<'m> {
    worker: &'m str,
    vm: VmId<'m>,
    service: &'m str,
    state: UnitState,
}

/// A VM's state; a VM not reported is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmState {
    Running,
    Failed,
    /// An operator paused it; the plan leaves it and its services alone.
    Paused,
}

/// A service unit's state; `activating` and `reloading` count as active.
/// A unit not reported is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitState {
    Active,
    Inactive,
    Failed,
}

impl<'m> Status<'m> {
    /// No worker has reported.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `worker` reported, maybe with no VMs at all.
    pub fn worker(&mut self, worker: &'m str) {
        if !self.workers.contains(&worker) {
            self.workers.push(worker);
        }
    }

    /// `worker` reported `vm` in `state`.
    pub fn vm(&mut self, worker: &'m str, vm: VmId<'m>, state: VmState) {
        self.worker(worker);
        self.vms.push(VmStatus { worker, vm, state });
    }

    /// `worker` reported the unit of `service` in `vm` in `state`.
    pub fn unit(&mut self, worker: &'m str, vm: VmId<'m>, service: &'m str, state: UnitState) {
        self.worker(worker);
        self.units.push(UnitStatus {
            worker,
            vm,
            service,
            state,
        });
    }

    fn reported(&self, worker: &str) -> bool {
        self.workers.contains(&worker)
    }

    fn vm_state(&self, worker: &str, vm: VmId<'_>) -> Option<VmState> {
        self.vms
            .iter()
            .find(|s| s.worker == worker && s.vm == vm)
            .map(|s| s.state)
    }

    fn unit_state(&self, worker: &str, vm: VmId<'_>, service: &str) -> Option<UnitState> {
        self.units
            .iter()
            .find(|s| s.worker == worker && s.vm == vm && s.service == service)
            .map(|s| s.state)
    }
}

/// Ordered steps per worker. One value, both shown and executed.
#[derive(Debug)]
pub struct Plan<'m> {
    steps: Vec<Step<'m>>,
}

impl<'m> Plan<'m> {
    /// The steps in order; each names its worker.
    #[must_use]
    pub fn steps(&self) -> &[Step<'m>] {
        &self.steps
    }
}

impl Plan<'_> {
    /// Whether the workers already match.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// One line per step: `<worker>: <action> (<reason>)`.
impl fmt::Display for Plan<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for step in &self.steps {
            writeln!(f, "{}: {} ({})", step.worker, step.action, step.reason)?;
        }
        Ok(())
    }
}

/// One step: an action on a worker, with its reason.
#[derive(Debug)]
pub struct Step<'m> {
    worker: &'m str,
    action: Action<'m>,
    reason: Reason,
}

/// What a step changes on its worker once the worker applied it: how the
/// control plane's ledger moves.
#[derive(Debug, Clone, Copy)]
pub enum Effect<'m> {
    /// The VM runs as in `model`, with every service it declares there.
    Created { model: &'m Model<'m>, vm: &'m str },
    /// The VM's size is as in `model`; its services stay as they were.
    Resized { model: &'m Model<'m>, vm: &'m str },
    /// The VM is gone from the worker.
    Deleted,
    /// Service `service` of VM `vm` runs as in `model`.
    Service {
        model: &'m Model<'m>,
        vm: &'m str,
        service: &'m str,
    },
    /// The service is stopped and gone.
    Stopped { service: &'m str },
}

impl<'m> Step<'m> {
    /// An operator's restart of `service` on VM `vm` of `model`, as the
    /// file declares it; none when the file has no such service.
    #[must_use]
    pub fn restart(model: &'m Model<'m>, vm: &str, service: &str) -> Option<Self> {
        let ix = model.vm_by_id(vm)?;
        let service = model.service_by_name(ix, service)?;
        Some(Self {
            worker: model.vms[ix.0].worker(),
            action: Action::RestartService { model, service },
            reason: Reason::Operator,
        })
    }

    /// An operator's delete of VM `vm` of `model` from the worker it is
    /// placed on; none when the file has no such VM.
    #[must_use]
    pub fn delete(model: &'m Model<'m>, vm: &str) -> Option<Self> {
        let ix = model.vm_by_id(vm)?;
        let desired = &model.vms[ix.0];
        Some(Self {
            worker: desired.worker(),
            action: Action::DeleteVm {
                vm: model.vm_id(desired),
            },
            reason: Reason::Operator,
        })
    }

    /// The VM the step acts on.
    #[must_use]
    pub fn vm(&self) -> VmId<'m> {
        match self.action {
            Action::CreateVm { model, vm } | Action::ResizeVm { model, vm } => {
                model.vm_id(&model.vms[vm.0])
            }
            Action::DeleteVm { vm } => vm,
            Action::StartService { model, service }
            | Action::RestartService { model, service }
            | Action::ReloadService { model, service, .. }
            | Action::UpdateService { model, service }
            | Action::StopService { model, service } => {
                model.vm_id(&model.vms[model.services[service.0].vm.0])
            }
        }
    }

    /// What applying the step changes.
    #[must_use]
    pub fn effect(&self) -> Effect<'m> {
        match self.action {
            Action::CreateVm { model, vm } => Effect::Created {
                model,
                vm: &model.vms[vm.0].id,
            },
            Action::ResizeVm { model, vm } => Effect::Resized {
                model,
                vm: &model.vms[vm.0].id,
            },
            Action::DeleteVm { .. } => Effect::Deleted,
            Action::StartService { model, service }
            | Action::RestartService { model, service }
            | Action::ReloadService { model, service, .. }
            | Action::UpdateService { model, service } => {
                let desired = &model.services[service.0];
                Effect::Service {
                    model,
                    vm: &model.vms[desired.vm.0].id,
                    service: &desired.name,
                }
            }
            Action::StopService { model, service } => Effect::Stopped {
                service: &model.services[service.0].name,
            },
        }
    }

    /// Whether the step moves a VM between workers. Why: a move deletes the
    /// old copy only once the new one is applied.
    #[must_use]
    pub fn moved(&self) -> bool {
        self.reason == Reason::Moved
    }

    /// Whether the step recreates a VM its worker no longer reports.
    #[must_use]
    pub fn missing(&self) -> bool {
        self.reason == Reason::Missing
    }

    /// Whether the step deletes a VM nothing wants on its worker.
    #[must_use]
    pub fn orphan(&self) -> bool {
        self.reason == Reason::Orphan
    }
}

/// A worker command, pointing at its data in a model.
#[derive(Debug)]
enum Action<'m> {
    CreateVm {
        model: &'m Model<'m>,
        vm: VmIx,
    },
    DeleteVm {
        vm: VmId<'m>,
    },
    ResizeVm {
        model: &'m Model<'m>,
        vm: VmIx,
    },
    StartService {
        model: &'m Model<'m>,
        service: ServiceIx,
    },
    RestartService {
        model: &'m Model<'m>,
        service: ServiceIx,
    },
    ReloadService {
        model: &'m Model<'m>,
        service: ServiceIx,
        signal: Signal,
    },
    UpdateService {
        model: &'m Model<'m>,
        service: ServiceIx,
    },
    StopService {
        model: &'m Model<'m>,
        service: ServiceIx,
    },
}

impl fmt::Display for Action<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CreateVm { model, vm } => {
                write!(f, "create vm {}", model.vm_id(&model.vms[vm.0]))
            }
            Self::DeleteVm { vm } => write!(f, "delete vm {vm}"),
            Self::ResizeVm { model, vm } => {
                let v = &model.vms[vm.0];
                write!(
                    f,
                    "resize vm {} to {} cpus, {} MiB",
                    model.vm_id(v),
                    v.cpus,
                    v.memory_mib
                )
            }
            Self::StartService { model, service } => {
                write!(f, "start {}", model.service_id(*service))
            }
            Self::RestartService { model, service } => {
                write!(f, "restart {}", model.service_id(*service))
            }
            Self::ReloadService {
                model,
                service,
                signal,
            } => write!(f, "reload {} with {signal}", model.service_id(*service)),
            Self::UpdateService { model, service } => {
                write!(f, "update {}", model.service_id(*service))
            }
            Self::StopService { model, service } => {
                write!(f, "stop {}", model.service_id(*service))
            }
        }
    }
}

/// Why a step is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// Applied and desired differ in this class.
    Changed(Class),
    Added,
    Removed,
    /// Placed on another worker.
    Moved,
    /// A resize past the worker's hotplug ceiling.
    OverCeiling,
    /// Applied, but the worker doesn't report it.
    Missing,
    /// The worker reports the VM failed.
    Failed,
    /// Applied, but its unit isn't active.
    Drift,
    /// Reported, but neither applied nor desired on that worker.
    Orphan,
    /// An operator asked for it (`Master.restartService`, `recreateVm`).
    Operator,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed(class) => write!(f, "{class} changed"),
            Self::Added => f.write_str("added"),
            Self::Removed => f.write_str("removed"),
            Self::Moved => f.write_str("moved"),
            Self::OverCeiling => f.write_str("size past the hotplug ceiling"),
            Self::Missing => f.write_str("missing on the worker"),
            Self::Failed => f.write_str("failed"),
            Self::Drift => f.write_str("unit not active"),
            Self::Orphan => f.write_str("orphan"),
            Self::Operator => f.write_str("operator command"),
        }
    }
}

/// A set of change classes.
#[derive(Debug, Clone, Copy, Default)]
struct Classes(u16);

impl Classes {
    fn insert(&mut self, class: Class) {
        self.0 |= Self::bit(class);
    }

    fn contains(self, class: Class) -> bool {
        self.0 & Self::bit(class) != 0
    }

    fn bit(class: Class) -> u16 {
        1 << match class {
            Class::Revision => 0,
            Class::Presence => 1,
            Class::Placement => 2,
            Class::Size => 3,
            Class::Boot => 4,
            Class::Code => 5,
            Class::Config => 6,
            Class::Secrets => 7,
            Class::Meta => 8,
            Class::Facts => 9,
        }
    }
}

impl<'m> Cluster<'m> {
    /// The steps from what `applied` and `status` say runs to this cluster.
    #[must_use]
    pub fn plan(&self, applied: &Applied<'m>, status: &Status<'m>) -> Plan<'m> {
        let mut steps = Vec::new();
        for model in self
            .models
            .iter()
            .filter(|model| self.held_for(model.scope()).is_none())
        {
            for (ix, vm) in model.vms.iter().enumerate() {
                let (vm_ix, worker, id) = (VmIx(ix), vm.worker(), model.vm_id(vm));
                if let Some(entry) = applied.entry(worker, id) {
                    self.plan_vm(&mut steps, model, vm_ix, entry, status);
                } else {
                    let moved = applied.vms.iter().any(|e| e.id() == id);
                    steps.push(Step {
                        worker,
                        action: Action::CreateVm { model, vm: vm_ix },
                        reason: if moved { Reason::Moved } else { Reason::Added },
                    });
                }
            }
        }
        // Why last: a moved VM is deleted only after its new copy is asked for.
        for entry in &applied.vms {
            let id = entry.id();
            if self.held_for(id.scope).is_none() && !self.desired_on(entry.worker, id) {
                steps.push(Step {
                    worker: entry.worker,
                    action: Action::DeleteVm { vm: id },
                    reason: if self.desired(id) {
                        Reason::Moved
                    } else {
                        Reason::Removed
                    },
                });
            }
        }
        for vm in &status.vms {
            if applied.entry(vm.worker, vm.vm).is_none()
                && self.held_for(vm.vm.scope).is_none()
                && !self.desired_on(vm.worker, vm.vm)
            {
                steps.push(Step {
                    worker: vm.worker,
                    action: Action::DeleteVm { vm: vm.vm },
                    reason: Reason::Orphan,
                });
            }
        }
        Plan { steps }
    }

    /// One VM desired on the worker where `entry` says it was applied:
    /// recovery first, then boot and size, then its services.
    fn plan_vm(
        &self,
        steps: &mut Vec<Step<'m>>,
        model: &'m Model<'m>,
        vm: VmIx,
        entry: &AppliedVm<'m>,
        status: &Status<'m>,
    ) {
        let desired = &model.vms[vm.0];
        let (worker, id) = (desired.worker(), model.vm_id(desired));
        let mut push = |action, reason| {
            steps.push(Step {
                worker,
                action,
                reason,
            });
        };
        let mut replace = |reason| {
            push(Action::DeleteVm { vm: id }, reason);
            push(Action::CreateVm { model, vm }, reason);
        };
        if status.reported(worker) {
            match status.vm_state(worker, id) {
                None => return push(Action::CreateVm { model, vm }, Reason::Missing),
                Some(VmState::Failed) => return replace(Reason::Failed),
                Some(VmState::Paused) => return,
                Some(VmState::Running) => {}
            }
        }
        let mut classes = Classes::default();
        compare_vm_own(entry.model, entry.vm, model, vm, &mut |_, class, _| {
            classes.insert(class);
        });
        if classes.contains(Class::Boot) {
            return replace(Reason::Changed(Class::Boot));
        }
        if classes.contains(Class::Size) {
            let fits = self.ceiling(worker).is_some_and(|ceiling| {
                desired.cpus <= ceiling.cpus && desired.memory_mib <= ceiling.memory_mib
            });
            if !fits {
                return replace(Reason::OverCeiling);
            }
            push(Action::ResizeVm { model, vm }, Reason::Changed(Class::Size));
        }
        plan_services(steps, model, vm, entry, status);
    }
}

/// The services of a VM that stays: start, restart, reload, update, stop.
fn plan_services<'m>(
    steps: &mut Vec<Step<'m>>,
    model: &'m Model<'m>,
    vm: VmIx,
    entry: &AppliedVm<'m>,
    status: &Status<'m>,
) {
    let desired = &model.vms[vm.0];
    let (worker, id) = (desired.worker(), model.vm_id(desired));
    let reported = status.reported(worker);
    let mut push = |action, reason| {
        steps.push(Step {
            worker,
            action,
            reason,
        });
    };
    for (service, desired) in model.services_of(vm) {
        let Some(applied) = entry.service(&desired.name) else {
            push(Action::StartService { model, service }, Reason::Added);
            continue;
        };
        let mut classes = Classes::default();
        compare_service(
            applied.model,
            applied.service,
            model,
            service,
            &mut |_: Target<'_>, class, _: What<'_>| classes.insert(class),
        );
        let restart = [Class::Code, Class::Secrets]
            .into_iter()
            .find(|class| classes.contains(*class));
        if let Some(class) = restart {
            push(
                Action::RestartService { model, service },
                Reason::Changed(class),
            );
        } else if classes.contains(Class::Config) {
            let action = match desired.reload {
                Reload::Signal(signal) => Action::ReloadService {
                    model,
                    service,
                    signal,
                },
                Reload::Restart => Action::RestartService { model, service },
            };
            push(action, Reason::Changed(Class::Config));
        } else if reported
            && status.unit_state(worker, id, &desired.name) != Some(UnitState::Active)
        {
            push(Action::StartService { model, service }, Reason::Drift);
        }
        if classes.contains(Class::Meta) {
            push(
                Action::UpdateService { model, service },
                Reason::Changed(Class::Meta),
            );
        }
    }
    for applied in &entry.services {
        if model.service_by_name(vm, applied.name()).is_none() {
            push(
                Action::StopService {
                    model: applied.model,
                    service: applied.service,
                },
                Reason::Removed,
            );
        }
    }
}
