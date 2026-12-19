//! What changed between two models, field by field, with the spec's change
//! classes. The same comparison feeds [`Model::diff`] (generation N vs M)
//! and the plan (applied vs desired).

use std::borrow::Cow;
use std::fmt;

use super::facts::{self, Facts};
use super::{Call, Endpoint, Model, Reload, ScopeId, ServiceId, ServiceIx, VmId, VmIx};

#[cfg(test)]
mod tests;

impl<'x> Model<'x> {
    /// What changed from this model to `new`, two generations of one scope.
    #[must_use]
    pub fn diff(&'x self, new: &'x Model<'x>) -> Changes<'x> {
        let mut changes = Vec::new();
        let mut sink = |target, class, what| {
            changes.push(Change {
                target,
                class,
                what,
            });
        };
        if self.revision != new.revision {
            sink(
                Target::Scope(new.scope()),
                Class::Revision,
                What::field(
                    "revision",
                    Value::Text(&self.revision),
                    Value::Text(&new.revision),
                ),
            );
        }
        for (ix, vm) in self.vms.iter().enumerate() {
            match new.vm_by_id(&vm.id) {
                Some(new_ix) => compare_vm(self, VmIx(ix), new, new_ix, &mut sink),
                None => sink(Target::Vm(self.vm_id(vm)), Class::Presence, What::Removed),
            }
        }
        for vm in &new.vms {
            if self.vm_by_id(&vm.id).is_none() {
                sink(Target::Vm(new.vm_id(vm)), Class::Presence, What::Added);
            }
        }
        Changes { changes }
    }
}

/// Every change between two models, in file order.
#[derive(Debug)]
pub struct Changes<'x> {
    changes: Vec<Change<'x>>,
}

impl Changes<'_> {
    /// Whether nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

/// One line per change: `<target>: <field> <old> → <new> [<class>]`.
impl fmt::Display for Changes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for change in &self.changes {
            writeln!(f, "{}: {} [{}]", change.target, change.what, change.class)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Change<'x> {
    target: Target<'x>,
    class: Class,
    what: What<'x>,
}

/// The spec's change classes: they decide what a change does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// The file's `revision`.
    Revision,
    /// A VM or service added or removed.
    Presence,
    /// The worker a VM is placed on.
    Placement,
    /// `cpus`, `memoryMiB`.
    Size,
    /// `kernel`, `initramfs`, `cmdline`, `volumes`.
    Boot,
    /// `package`, `command`.
    Code,
    /// `config`.
    Config,
    /// `secrets`.
    Secrets,
    /// `reload`, `ports`, `routes`, `health`, `metrics`, `calls`.
    Meta,
    /// `tags` and `facts` (D4): for people and the atlas; never a step.
    Facts,
}

impl fmt::Display for Class {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Revision => "revision",
            Self::Presence => "presence",
            Self::Placement => "placement",
            Self::Size => "size",
            Self::Boot => "boot",
            Self::Code => "code",
            Self::Config => "config",
            Self::Secrets => "secrets",
            Self::Meta => "meta",
            Self::Facts => "facts",
        })
    }
}

/// What changed: an entity of the graph.
#[derive(Debug, Clone, Copy)]
pub enum Target<'x> {
    Scope(ScopeId<'x>),
    Vm(VmId<'x>),
    Volume(VmId<'x>, &'x str),
    Service(ServiceId<'x>),
    Secret(ServiceId<'x>, &'x str),
    Port(ServiceId<'x>, &'x str),
    Route(ServiceId<'x>, &'x str),
    /// A call: the called host and port.
    Call(ServiceId<'x>, &'x str, &'x str),
}

impl fmt::Display for Target<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scope(scope) => scope.fmt(f),
            Self::Vm(vm) => vm.fmt(f),
            Self::Volume(vm, serial) => write!(f, "{vm} volume {serial}"),
            Self::Service(service) => service.fmt(f),
            Self::Secret(service, name) => write!(f, "{service} secret {name}"),
            Self::Port(service, name) => write!(f, "{service} port {name}"),
            Self::Route(service, host) => write!(f, "{service} route {host}"),
            Self::Call(service, host, port) => write!(f, "{service} call {host} {port}"),
        }
    }
}

/// How it changed.
#[derive(Debug, Clone, Copy)]
pub enum What<'x> {
    Added,
    Removed,
    Field {
        name: &'static str,
        old: Value<'x>,
        new: Value<'x>,
    },
}

impl<'x> What<'x> {
    fn field(name: &'static str, old: Value<'x>, new: Value<'x>) -> Self {
        Self::Field { name, old, new }
    }
}

impl fmt::Display for What<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Added => f.write_str("added"),
            Self::Removed => f.write_str("removed"),
            Self::Field { name, old, new } => write!(f, "{name} {old} → {new}"),
        }
    }
}

/// A field's value, borrowed from its model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'x> {
    Text(&'x str),
    Number(u64),
    Args(&'x [Cow<'x, str>]),
    Reload(Reload),
    /// A health or metrics endpoint: port name and path.
    Endpoint(Option<(&'x str, &'x str)>),
    /// A fact a layer sets; none: it does not.
    Fact(Option<facts::Value<'x>>),
    Absent,
}

impl fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::Number(number) => number.fmt(f),
            Self::Args(args) => {
                f.write_str("[")?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    f.write_str(arg)?;
                }
                f.write_str("]")
            }
            Self::Reload(reload) => reload.fmt(f),
            Self::Endpoint(Some((port, path))) => write!(f, "{port} {path}"),
            Self::Fact(Some(value)) => value.fmt(f),
            Self::Endpoint(None) | Self::Absent => f.write_str("none"),
            // Why not "none": `auth = "none"` is a value.
            Self::Fact(None) => f.write_str("unset"),
        }
    }
}

/// Emits one change: the target, its class, and what happened.
pub trait Sink<'x>: FnMut(Target<'x>, Class, What<'x>) {}

impl<'x, F: FnMut(Target<'x>, Class, What<'x>)> Sink<'x> for F {}

/// Compare a field and emit it when it differs.
fn field<'x>(
    sink: &mut impl Sink<'x>,
    target: Target<'x>,
    class: Class,
    name: &'static str,
    old: Value<'x>,
    new: Value<'x>,
) {
    if old != new {
        sink(target, class, What::field(name, old, new));
    }
}

/// A VM's own fields and volumes, then its services by name.
fn compare_vm<'x>(
    old: &'x Model<'x>,
    old_vm: VmIx,
    new: &'x Model<'x>,
    new_vm: VmIx,
    sink: &mut impl Sink<'x>,
) {
    compare_vm_own(old, old_vm, new, new_vm, sink);
    for (old_ix, service) in old.services_of(old_vm) {
        match new.service_by_name(new_vm, &service.name) {
            Some(new_ix) => compare_service(old, old_ix, new, new_ix, sink),
            None => sink(
                Target::Service(old.service_id(old_ix)),
                Class::Presence,
                What::Removed,
            ),
        }
    }
    for (new_ix, service) in new.services_of(new_vm) {
        if old.service_by_name(old_vm, &service.name).is_none() {
            sink(
                Target::Service(new.service_id(new_ix)),
                Class::Presence,
                What::Added,
            );
        }
    }
}

/// A VM's own fields and volumes, without its services.
pub fn compare_vm_own<'x>(
    old: &'x Model<'x>,
    old_vm: VmIx,
    new: &'x Model<'x>,
    new_vm: VmIx,
    sink: &mut impl Sink<'x>,
) {
    let (a, b) = (&old.vms[old_vm.0], &new.vms[new_vm.0]);
    let vm = new.vm_id(b);
    let target = Target::Vm(vm);
    field(
        sink,
        target,
        Class::Placement,
        "worker",
        Value::Text(a.worker()),
        Value::Text(b.worker()),
    );
    field(
        sink,
        target,
        Class::Size,
        "cpus",
        Value::Number(u64::from(a.cpus)),
        Value::Number(u64::from(b.cpus)),
    );
    field(
        sink,
        target,
        Class::Size,
        "memoryMiB",
        Value::Number(a.memory_mib),
        Value::Number(b.memory_mib),
    );
    for (name, x, y) in [
        ("kernel", &a.kernel, &b.kernel),
        ("initramfs", &a.initramfs, &b.initramfs),
        ("cmdline", &a.cmdline, &b.cmdline),
    ] {
        field(
            sink,
            target,
            Class::Boot,
            name,
            Value::Text(x),
            Value::Text(y),
        );
    }
    for volume in old.volumes_of(old_vm) {
        let target = Target::Volume(vm, &volume.serial);
        match new.volumes_of(new_vm).find(|v| v.serial == volume.serial) {
            Some(other) => {
                field(
                    sink,
                    target,
                    Class::Boot,
                    "sizeMiB",
                    Value::Number(volume.size_mib),
                    Value::Number(other.size_mib),
                );
                field(
                    sink,
                    target,
                    Class::Boot,
                    "mount",
                    Value::Text(&volume.mount),
                    Value::Text(&other.mount),
                );
            }
            None => sink(target, Class::Boot, What::Removed),
        }
    }
    for volume in new.volumes_of(new_vm) {
        if !old.volumes_of(old_vm).any(|v| v.serial == volume.serial) {
            sink(Target::Volume(vm, &volume.serial), Class::Boot, What::Added);
        }
    }
    compare_layer(sink, target, (&a.tags, &a.facts), (&b.tags, &b.facts));
}

/// A layer's tags and facts.
fn compare_layer<'x>(
    sink: &mut impl Sink<'x>,
    target: Target<'x>,
    (old_tags, old): (&'x [Cow<'x, str>], &'x Facts<'x>),
    (new_tags, new): (&'x [Cow<'x, str>], &'x Facts<'x>),
) {
    field(
        sink,
        target,
        Class::Facts,
        "tags",
        Value::Args(old_tags),
        Value::Args(new_tags),
    );
    for (name, x, y) in old.pairs(new) {
        field(
            sink,
            target,
            Class::Facts,
            name,
            Value::Fact(x),
            Value::Fact(y),
        );
    }
}

/// One service's fields, secrets, ports and routes.
pub fn compare_service<'x>(
    old: &'x Model<'x>,
    old_ix: ServiceIx,
    new: &'x Model<'x>,
    new_ix: ServiceIx,
    sink: &mut impl Sink<'x>,
) {
    let (a, b) = (&old.services[old_ix.0], &new.services[new_ix.0]);
    let service = new.service_id(new_ix);
    let target = Target::Service(service);
    compare_layer(sink, target, (&a.tags, &a.facts), (&b.tags, &b.facts));
    field(
        sink,
        target,
        Class::Code,
        "package",
        Value::Text(&a.package),
        Value::Text(&b.package),
    );
    field(
        sink,
        target,
        Class::Code,
        "command",
        Value::Args(&a.command),
        Value::Args(&b.command),
    );
    field(
        sink,
        target,
        Class::Config,
        "config",
        a.config.as_deref().map_or(Value::Absent, Value::Text),
        b.config.as_deref().map_or(Value::Absent, Value::Text),
    );
    field(
        sink,
        target,
        Class::Meta,
        "reload",
        Value::Reload(a.reload),
        Value::Reload(b.reload),
    );
    let endpoint = |model: &'x Model<'x>, endpoint: Option<&'x Endpoint<'x>>| {
        Value::Endpoint(endpoint.map(|e| (model.port_name(e.port), &*e.path)))
    };
    field(
        sink,
        target,
        Class::Meta,
        "health",
        endpoint(old, a.health.as_ref()),
        endpoint(new, b.health.as_ref()),
    );
    field(
        sink,
        target,
        Class::Meta,
        "metrics",
        endpoint(old, a.metrics.as_ref()),
        endpoint(new, b.metrics.as_ref()),
    );
    compare_members(old, old_ix, new, new_ix, service, sink);
}

/// A service's secrets, ports, routes and calls, matched by name, host, or
/// host and port.
fn compare_members<'x>(
    old: &'x Model<'x>,
    old_ix: ServiceIx,
    new: &'x Model<'x>,
    new_ix: ServiceIx,
    service: ServiceId<'x>,
    sink: &mut impl Sink<'x>,
) {
    for secret in old.secrets_of(old_ix) {
        if !new.secrets_of(new_ix).any(|s| s.name == secret.name) {
            sink(
                Target::Secret(service, &secret.name),
                Class::Secrets,
                What::Removed,
            );
        }
    }
    for secret in new.secrets_of(new_ix) {
        if !old.secrets_of(old_ix).any(|s| s.name == secret.name) {
            sink(
                Target::Secret(service, &secret.name),
                Class::Secrets,
                What::Added,
            );
        }
    }

    for port in old.ports_of(old_ix) {
        let target = Target::Port(service, &port.name);
        match new.ports_of(new_ix).find(|p| p.name == port.name) {
            Some(other) => field(
                sink,
                target,
                Class::Meta,
                "port",
                Value::Number(u64::from(port.number)),
                Value::Number(u64::from(other.number)),
            ),
            None => sink(target, Class::Meta, What::Removed),
        }
    }
    for port in new.ports_of(new_ix) {
        if !old.ports_of(old_ix).any(|p| p.name == port.name) {
            sink(Target::Port(service, &port.name), Class::Meta, What::Added);
        }
    }

    for route in old.routes_of(old_ix) {
        let target = Target::Route(service, &route.host);
        match new.routes_of(new_ix).find(|r| r.host == route.host) {
            Some(other) => field(
                sink,
                target,
                Class::Meta,
                "port",
                Value::Text(old.port_name(route.port)),
                Value::Text(new.port_name(other.port)),
            ),
            None => sink(target, Class::Meta, What::Removed),
        }
    }
    for route in new.routes_of(new_ix) {
        if !old.routes_of(old_ix).any(|r| r.host == route.host) {
            sink(
                Target::Route(service, &route.host),
                Class::Meta,
                What::Added,
            );
        }
    }

    let same = |a: &Call<'_>, b: &Call<'_>| a.target == b.target && a.port == b.port;
    for call in old.calls_of(old_ix) {
        if !new.calls_of(new_ix).any(|c| same(c, call)) {
            sink(
                Target::Call(service, &call.target, &call.port),
                Class::Meta,
                What::Removed,
            );
        }
    }
    for call in new.calls_of(new_ix) {
        if !old.calls_of(old_ix).any(|c| same(c, call)) {
            sink(
                Target::Call(service, &call.target, &call.port),
                Class::Meta,
                What::Added,
            );
        }
    }
}
