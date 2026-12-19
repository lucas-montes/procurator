//! `Master.getTopology`: what is published and where it runs (plan T18).
//!
//! Built by the node from the current files, each worker's last
//! registration, heartbeat report and inventory, and the reconciler's
//! drift. Metrics are not in it: they stay in the series reads; each VM's
//! flows are, judged against its declarations (plan T24).

use capnp::message::ReaderOptions;
use commands::{common_capnp, master_capnp};
use deployment::{Model, ServiceFacts, ServiceInfo, Value, VmInfo};

use crate::cost::{MachineCost, share};
use crate::devices::Device;
use crate::dto::Installed;
use crate::facts::FactRules;
use crate::metrics::{FlowSample, VmSample};
use crate::reconcile::Drift;

/// One declared worker as the node last heard from it.
pub struct MachineInput<'a> {
    id: &'a str,
    /// Registered on a connection that is still open.
    connected: bool,
    /// Its last `Common.Registration`, serialized.
    registration: Option<&'a [u8]>,
    /// Its last `Common.Inventory`, serialized.
    inventory: Option<&'a [u8]>,
    /// The VMs of its last heartbeat, with the last pulled health.
    vms: &'a [VmSample],
    /// Its month, when the config prices it.
    cost: Option<MachineCost<'a>>,
}

impl<'a> MachineInput<'a> {
    #[must_use]
    pub fn new(
        id: &'a str,
        connected: bool,
        (registration, inventory): (Option<&'a [u8]>, Option<&'a [u8]>),
        vms: &'a [VmSample],
    ) -> Self {
        Self {
            id,
            connected,
            registration,
            inventory,
            vms,
            cost: None,
        }
    }

    /// The same machine, priced.
    #[must_use]
    pub fn with_cost(mut self, cost: Option<MachineCost<'a>>) -> Self {
        self.cost = cost;
        self
    }
}

/// A stored message, framed as `capnp::serialize::write_message` wrote it.
fn message(
    bytes: &[u8],
) -> Option<capnp::message::Reader<capnp::serialize::BufferSegments<&[u8]>>> {
    capnp::serialize::read_message_from_flat_slice(&mut &bytes[..], ReaderOptions::new()).ok()
}

/// The topology as one serialized `Topology` message.
///
/// # Errors
///
/// When a list is longer than Cap'n Proto allows.
pub fn build(
    scopes: &[&Installed],
    machines: &[MachineInput<'_>],
    (drift, devices): (&[Drift], &[Device]),
    facts: &FactRules,
) -> Result<Vec<u8>, capnp::Error> {
    let inventories: Vec<_> = machines
        .iter()
        .map(|machine| machine.inventory.and_then(message))
        .collect();
    let mut networks: Vec<(&str, common_capnp::vm_network::Reader<'_>)> = Vec::new();
    for (machine, inventory) in machines.iter().zip(&inventories) {
        let Some(root) = inventory
            .as_ref()
            .and_then(|m| m.get_root::<common_capnp::inventory::Reader<'_>>().ok())
        else {
            continue;
        };
        for vm in root.get_vms()? {
            networks.push((machine.id, vm));
        }
    }

    let mut out = capnp::message::Builder::new_default();
    let mut topology = out.init_root::<master_capnp::topology::Builder<'_>>();

    let mut list = topology.reborrow().init_scopes(len(scopes.len())?);
    for (index, installed) in scopes.iter().enumerate() {
        let Ok(model) = Model::parse(installed.file()) else {
            continue;
        };
        let mut scope = list.reborrow().get(len(index)?);
        scope.set_project(model.project());
        scope.set_environment(model.environment());
        scope.set_generation(installed.generation());
        scope.set_revision(model.revision());
        scope.set_store_path(installed.path());
        let vms: Vec<VmInfo<'_, '_>> = model.vms().collect();
        facts.read(&model, |resolved| -> Result<(), capnp::Error> {
            let mut nodes = scope.reborrow().init_vms(len(vms.len())?);
            for (at, vm) in vms.iter().enumerate() {
                write_vm(
                    vm,
                    (machines, &networks, resolved),
                    nodes.reborrow().get(len(at)?),
                )?;
            }
            Ok(())
        })?;
    }

    let mut list = topology.reborrow().init_machines(len(machines.len())?);
    for (index, machine) in machines.iter().enumerate() {
        write_machine(machine, list.reborrow().get(len(index)?))?;
    }

    let mut list = topology.reborrow().init_devices(len(devices.len())?);
    for (index, device) in devices.iter().enumerate() {
        device.write(list.reborrow().get(len(index)?));
    }

    let mut list = topology.init_drift(len(drift.len())?);
    for (index, entry) in drift.iter().enumerate() {
        let mut out = list.reborrow().get(len(index)?);
        out.set_worker(entry.worker());
        out.set_vm(entry.vm());
        out.set_kind(entry.kind());
    }

    let mut bytes = Vec::new();
    capnp::serialize::write_message(&mut bytes, &out)?;
    Ok(bytes)
}

fn write_vm(
    vm: &VmInfo<'_, '_>,
    (machines, networks, resolved): (
        &[MachineInput<'_>],
        &[(&str, common_capnp::vm_network::Reader<'_>)],
        &[ServiceFacts<'_>],
    ),
    mut out: master_capnp::vm_node::Builder<'_>,
) -> Result<(), capnp::Error> {
    let key = vm.id().to_string();
    let worker = vm.worker();
    out.set_key(key.as_str());
    out.set_worker(worker);
    out.set_cpus(vm.cpus());
    out.set_memory_mi_b(vm.memory_mib());
    let sample = machines
        .iter()
        .find(|machine| machine.id == worker)
        .and_then(|machine| machine.vms.iter().find(|sample| sample.key() == key));
    out.set_state(sample.map_or("absent", VmSample::status));
    let host = machines.iter().find(|machine| machine.id == worker);
    if let Some(cost) = host.and_then(|machine| machine.cost)
        && let Some(share) = host
            .and_then(capacity)
            .and_then(|capacity| share((vm.cpus(), vm.memory_mib()), capacity))
    {
        cost.write(share, out.reborrow().init_cost());
    }
    if let Some((_, network)) = networks.iter().find(|(on, network)| {
        *on == worker && network.get_id().ok().and_then(|id| id.to_str().ok()) == Some(key.as_str())
    }) {
        out.reborrow().set_network(*network)?;
    }
    let services: Vec<ServiceInfo<'_, '_>> = vm.services().collect();
    let own: Vec<&ServiceFacts<'_>> = resolved
        .iter()
        .filter(|facts| facts.service().vm() == vm.id())
        .collect();
    let calls = services
        .iter()
        .any(|service| service.calls().next().is_some());
    if let Some(sample) = sample {
        let mut list = out.reborrow().init_flows(len(sample.flows().len())?);
        for (index, flow) in sample.flows().iter().enumerate() {
            let mut entry = list.reborrow().get(len(index)?);
            flow.write(entry.reborrow().init_flow());
            let (verdict, external) = judge(flow, calls, &own);
            entry.set_verdict(verdict);
            entry.set_external(external);
        }
    }
    let mut list = out.init_services(len(services.len())?);
    for (index, service) in services.iter().enumerate() {
        let health = sample.and_then(|sample| {
            sample
                .health()
                .iter()
                .find(|health| health.service() == service.name())
        });
        let facts = resolved.iter().find(|facts| {
            facts.service().vm() == vm.id() && facts.service().name() == service.name()
        });
        write_service(
            service,
            (health.map_or("", |health| health.status()), facts),
            list.reborrow().get(len(index)?),
        )?;
    }
    Ok(())
}

fn write_service(
    service: &ServiceInfo<'_, '_>,
    (health_state, facts): (&str, Option<&ServiceFacts<'_>>),
    mut out: master_capnp::service_node::Builder<'_>,
) -> Result<(), capnp::Error> {
    out.set_name(service.name());
    out.set_package(service.package());
    out.set_reload(service.reload().to_string().as_str());
    let ports: Vec<(&str, u16)> = service.ports().collect();
    let mut list = out.reborrow().init_ports(len(ports.len())?);
    for (index, (name, number)) in ports.iter().enumerate() {
        let mut port = list.reborrow().get(len(index)?);
        port.set_name(name);
        port.set_number(*number);
    }
    let routes: Vec<(&str, &str)> = service.routes().collect();
    let mut list = out.reborrow().init_routes(len(routes.len())?);
    for (index, (host, port)) in routes.iter().enumerate() {
        let mut route = list.reborrow().get(len(index)?);
        route.set_host(host);
        route.set_port(port);
    }
    let calls: Vec<(&str, &str)> = service.calls().collect();
    let mut list = out.reborrow().init_calls(len(calls.len())?);
    for (index, (host, port)) in calls.iter().enumerate() {
        let mut call = list.reborrow().get(len(index)?);
        call.set_host(host);
        call.set_port(port);
    }
    if let Some((port, path)) = service.health() {
        let mut endpoint = out.reborrow().init_health();
        endpoint.set_port(port);
        endpoint.set_path(path);
    }
    if let Some((port, path)) = service.metrics() {
        let mut endpoint = out.reborrow().init_metrics();
        endpoint.set_port(port);
        endpoint.set_path(path);
    }
    if let Some(facts) = facts {
        let mut list = out.reborrow().init_facts(len(facts.facts().len())?);
        for (index, fact) in facts.facts().iter().enumerate() {
            let mut entry = list.reborrow().get(len(index)?);
            entry.set_name(fact.name());
            entry.set_value(fact.value().to_string().as_str());
            entry.set_source(fact.source().to_string().as_str());
        }
        let mut list = out.reborrow().init_tags(len(facts.tags().len())?);
        for (index, tag) in facts.tags().iter().enumerate() {
            list.set(len(index)?, *tag);
        }
    }
    out.set_health_state(health_state);
    Ok(())
}

fn write_machine(
    machine: &MachineInput<'_>,
    mut out: master_capnp::machine::Builder<'_>,
) -> Result<(), capnp::Error> {
    out.set_id(machine.id);
    let registration = machine.registration.and_then(message);
    let root = registration
        .as_ref()
        .and_then(|m| m.get_root::<common_capnp::registration::Reader<'_>>().ok());
    out.set_state(match (machine.connected, root.is_some()) {
        (true, _) => "connected",
        (false, true) => "disconnected",
        (false, false) => "unseen",
    });
    if let Some(root) = root {
        if root.has_capacity() {
            out.reborrow().set_capacity(root.get_capacity()?)?;
        }
        if root.has_ceiling() {
            out.reborrow().set_ceiling(root.get_ceiling()?)?;
        }
        if root.has_subnet() {
            out.reborrow().set_subnet(root.get_subnet()?)?;
        }
    }
    let inventory = machine.inventory.and_then(message);
    if let Some(root) = inventory
        .as_ref()
        .and_then(|m| m.get_root::<common_capnp::inventory::Reader<'_>>().ok())
        .filter(common_capnp::inventory::Reader::has_hardware)
    {
        out.reborrow().set_hardware(root.get_hardware()?)?;
    }
    if let Some(cost) = machine.cost {
        cost.write(1.0, out.reborrow().init_cost());
    }
    let mut list = out.init_vms(len(machine.vms.len())?);
    for (index, vm) in machine.vms.iter().enumerate() {
        list.set(len(index)?, vm.key());
    }
    Ok(())
}

/// A list length or index as Cap'n Proto's `u32`.
fn len(n: usize) -> Result<u32, capnp::Error> {
    u32::try_from(n).map_err(|_| capnp::Error::failed(String::from("list too long")))
}

/// What a VM's flow is against its declarations: `declared` through the
/// ingress when the VM declares calls, or to a declared external system
/// (with its name); `platform` for DNS; anything else `undeclared`,
/// including a direct VM-to-VM connection (calls go through the ingress).
fn judge<'f>(
    flow: &FlowSample,
    calls: bool,
    facts: &[&'f ServiceFacts<'_>],
) -> (&'static str, &'f str) {
    match flow.peer() {
        "ingress" if calls => return ("declared", ""),
        "ingress" => return ("undeclared", ""),
        peer if peer.starts_with("vm:") => return ("undeclared", ""),
        _ => {}
    }
    if flow.port() == 53 {
        return ("platform", "");
    }
    for facts in facts {
        for fact in facts.facts() {
            let Value::External(systems) = fact.value() else {
                continue;
            };
            if let Some(system) = systems
                .iter()
                .find(|system| system.host() == flow.destination() && system.port() == flow.port())
            {
                return ("declared", system.name());
            }
        }
    }
    ("undeclared", "")
}

/// A machine's registered `(cpus, memory MiB)`.
fn capacity(machine: &MachineInput<'_>) -> Option<(u32, u64)> {
    let registration = machine.registration.and_then(message)?;
    let root = registration
        .get_root::<common_capnp::registration::Reader<'_>>()
        .ok()?;
    let capacity = root.get_capacity().ok()?;
    Some((capacity.get_cpus(), capacity.get_memory_mi_b()))
}
