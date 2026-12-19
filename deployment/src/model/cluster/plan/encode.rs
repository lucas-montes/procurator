//! Plan steps as worker commands (`Common.Command`, spec "Worker commands").
//!
//! The only encoder of commands: the control plane writes each step into the
//! request it calls on the worker's registered capability. Every string is
//! copied straight from the model into the message, never through an
//! intermediate buffer.

use capnp::any_pointer;
use commands::ch_capnp::vm_config;
use commands::common_capnp::{
    call, command, endpoint, labels, placement, port, route, service, service_command, vm_spec,
};

use super::super::super::{Endpoint, Model, Reload, Route, ServiceIx, VmId, VmIx};
use super::{Action, Step};

#[cfg(test)]
mod tests;

/// Bytes per MiB.
const MIB: u64 = 1024 * 1024;
/// The disk role of a persistent volume (`ch.capnp` `DiskConfig.role`).
const VOLUME: &str = "volume";
/// Console and serial stay off; the guest logs over vsock.
const CONSOLE_OFF: &str = "Off";

impl Step<'_> {
    /// The worker this step runs on.
    #[must_use]
    pub fn worker(&self) -> &str {
        self.worker
    }

    /// Write this step as the command the worker executes.
    ///
    /// # Errors
    /// When a list is longer than a Cap'n Proto list can hold, which a
    /// resolved model never is.
    pub fn encode(
        &self,
        command: command::Builder<'_, any_pointer::Owned>,
    ) -> Result<(), capnp::Error> {
        match self.action {
            Action::CreateVm { model, vm } => create_vm(model, vm, command.init_create_vm()),
            Action::DeleteVm { vm } => {
                write_labels(vm, command.init_delete_vm());
                Ok(())
            }
            Action::ResizeVm { model, vm } => {
                let desired = &model.vms[vm.0];
                let mut resize = command.init_resize_vm();
                write_labels(model.vm_id(desired), resize.reborrow().init_vm());
                resize.set_cpus(desired.cpus);
                resize.set_memory_mi_b(desired.memory_mib);
                Ok(())
            }
            Action::StartService { model, service } => {
                service_command(model, service, command.init_start_service())
            }
            Action::RestartService { model, service } => {
                service_command(model, service, command.init_restart_service())
            }
            Action::ReloadService {
                model,
                service,
                signal,
            } => {
                let desired = &model.services[service.0];
                let mut reload = command.init_reload_service();
                write_labels(vm_of(model, service), reload.reborrow().init_vm());
                reload.set_service(&*desired.name);
                reload.set_config(desired.config.as_deref().unwrap_or_default());
                reload.set_signal(signal.as_str());
                Ok(())
            }
            Action::UpdateService { model, service } => {
                let desired = &model.services[service.0];
                let mut update = command.init_update_service();
                write_labels(vm_of(model, service), update.reborrow().init_vm());
                update.set_service(&*desired.name);
                write_ports(
                    model,
                    service,
                    update.reborrow().init_ports(ports_len(model, service)?),
                );
                write_routes(
                    model,
                    model.routes_of(service),
                    update
                        .reborrow()
                        .init_routes(count(model.routes_of(service).count())?),
                );
                if let Some(health) = &desired.health {
                    write_endpoint(model, health, update.reborrow().init_health());
                }
                if let Some(metrics) = &desired.metrics {
                    write_endpoint(model, metrics, update.reborrow().init_metrics());
                }
                write_calls(
                    model,
                    service,
                    update
                        .reborrow()
                        .init_calls(count(model.calls_of(service).count())?),
                );
                Ok(())
            }
            Action::StopService { model, service } => {
                let mut stop = command.init_stop_service();
                write_labels(vm_of(model, service), stop.reborrow().init_vm());
                stop.set_service(&*model.services[service.0].name);
                Ok(())
            }
        }
    }
}

/// The whole VM: boot files, size, volumes, placement, routes, services.
fn create_vm(
    model: &Model<'_>,
    vm: VmIx,
    mut spec: vm_spec::Builder<'_, any_pointer::Owned>,
) -> Result<(), capnp::Error> {
    let desired = &model.vms[vm.0];
    let id = model.vm_id(desired);
    let parts = [id.id, ".", id.scope.environment, ".", id.scope.project];
    let mut key = spec
        .reborrow()
        .init_id(count(parts.iter().map(|part| part.len()).sum())?);
    for part in parts {
        key.push_str(part);
    }
    write_placement(desired.worker(), spec.reborrow().init_placement());
    write_labels(id, spec.reborrow().init_labels());

    let routes = || {
        model
            .services_of(vm)
            .flat_map(|(service, _)| model.routes_of(service))
    };
    let mut list = spec.reborrow().init_routes(count(routes().count())?);
    for (index, route) in (0..).zip(routes()) {
        write_route(model, route, list.reborrow().get(index));
    }

    let mut services = spec
        .reborrow()
        .init_services(count(model.services_of(vm).count())?);
    for (index, (service, _)) in (0..).zip(model.services_of(vm)) {
        write_service(model, service, services.reborrow().get(index))?;
    }

    let mut config: vm_config::Builder<'_> = spec.init_spec().init_as();
    let mut payload = config.reborrow().init_payload();
    payload.set_kernel(&*desired.kernel);
    payload.set_initramfs(&*desired.initramfs);
    payload.set_cmdline(&*desired.cmdline);
    let mut cpus = config.reborrow().init_cpus();
    cpus.set_boot_vcpus(desired.cpus);
    // Why the same: the worker raises the maximum to its hotplug ceiling.
    cpus.set_max_vcpus(desired.cpus);
    config
        .reborrow()
        .init_memory()
        .set_size(desired.memory_mib.saturating_mul(MIB));
    let mut disks = config
        .reborrow()
        .init_disks(count(model.volumes_of(vm).count())?);
    for (index, volume) in (0..).zip(model.volumes_of(vm)) {
        let mut disk = disks.reborrow().get(index);
        disk.set_role(VOLUME);
        disk.set_serial(&*volume.serial);
        disk.set_size_mi_b(volume.size_mib);
        disk.set_mount(&*volume.mount);
    }
    config.reborrow().init_console().set_mode(CONSOLE_OFF);
    config.init_serial().set_mode(CONSOLE_OFF);
    Ok(())
}

/// Start or restart: the VM and the whole service.
fn service_command(
    model: &Model<'_>,
    service: ServiceIx,
    mut command: service_command::Builder<'_>,
) -> Result<(), capnp::Error> {
    write_labels(vm_of(model, service), command.reborrow().init_vm());
    write_service(model, service, command.init_service())
}

/// The services `service` calls: host and port name.
fn write_calls(
    model: &Model<'_>,
    service: ServiceIx,
    mut out: capnp::struct_list::Builder<'_, call::Owned>,
) {
    for (index, call) in (0..).zip(model.calls_of(service)) {
        let mut entry = out.reborrow().get(index);
        entry.set_host(&*call.target);
        entry.set_port(&*call.port);
    }
}

fn write_service(
    model: &Model<'_>,
    service: ServiceIx,
    mut out: service::Builder<'_>,
) -> Result<(), capnp::Error> {
    let desired = &model.services[service.0];
    out.set_name(&*desired.name);
    out.set_package(&*desired.package);
    let mut command = out.reborrow().init_command(count(desired.command.len())?);
    for (index, arg) in (0..).zip(&desired.command) {
        command.set(index, &**arg);
    }
    out.set_config(desired.config.as_deref().unwrap_or_default());
    if let Reload::Signal(signal) = desired.reload {
        out.set_reload_signal(signal.as_str());
    }
    let mut secrets = out
        .reborrow()
        .init_secrets(count(model.secrets_of(service).count())?);
    for (index, secret) in (0..).zip(model.secrets_of(service)) {
        secrets.set(index, &*secret.name);
    }
    write_ports(
        model,
        service,
        out.reborrow().init_ports(ports_len(model, service)?),
    );
    write_calls(
        model,
        service,
        out.reborrow()
            .init_calls(count(model.calls_of(service).count())?),
    );
    if let Some(health) = &desired.health {
        write_endpoint(model, health, out.reborrow().init_health());
    }
    if let Some(metrics) = &desired.metrics {
        write_endpoint(model, metrics, out.init_metrics());
    }
    Ok(())
}

fn ports_len(model: &Model<'_>, service: ServiceIx) -> Result<u32, capnp::Error> {
    count(model.ports_of(service).count())
}

fn write_ports(
    model: &Model<'_>,
    service: ServiceIx,
    mut list: capnp::struct_list::Builder<'_, port::Owned>,
) {
    for (index, wanted) in (0..).zip(model.ports_of(service)) {
        let mut port = list.reborrow().get(index);
        port.set_name(&*wanted.name);
        port.set_number(wanted.number);
    }
}

fn write_routes<'m>(
    model: &'m Model<'_>,
    routes: impl Iterator<Item = &'m Route<'m>>,
    mut list: capnp::struct_list::Builder<'_, route::Owned>,
) {
    for (index, wanted) in (0..).zip(routes) {
        write_route(model, wanted, list.reborrow().get(index));
    }
}

/// A route with its port resolved to the number and its service named.
fn write_route(model: &Model<'_>, wanted: &Route<'_>, mut out: route::Builder<'_>) {
    let port = &model.ports[wanted.port.0];
    out.set_host(&*wanted.host);
    out.set_service(&*model.services[port.service.0].name);
    out.set_port(port.number);
}

fn write_endpoint(model: &Model<'_>, wanted: &Endpoint<'_>, mut out: endpoint::Builder<'_>) {
    out.set_port(model.ports[wanted.port.0].number);
    out.set_path(&*wanted.path);
}

fn write_placement(worker: &str, mut out: placement::Builder<'_>) {
    out.set_strategy(commands::common_capnp::PlacementStrategy::Static);
    out.set_worker(worker);
}

fn write_labels(vm: VmId<'_>, mut out: labels::Builder<'_>) {
    out.set_project(vm.scope.project);
    out.set_environment(vm.scope.environment);
    out.set_vm(vm.id);
}

fn vm_of<'m>(model: &'m Model<'_>, service: ServiceIx) -> VmId<'m> {
    model.vm_id(&model.vms[model.services[service.0].vm.0])
}

fn count(len: usize) -> Result<u32, capnp::Error> {
    u32::try_from(len).map_err(|_| capnp::Error::failed(String::from("list too long")))
}
