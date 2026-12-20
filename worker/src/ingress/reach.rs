//! What the VMs of this worker may call through the ingress, and the named
//! ports they answer on. The executor keeps it in step with every command;
//! the ingress reads it for each request from a VM.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use commands::common_capnp::{call, port};

/// One service's ports and calls.
#[derive(Debug, Clone, Default)]
pub struct ServiceReach {
    name: String,
    /// (port name, number).
    ports: Vec<(String, u16)>,
    /// (route host of the called service, its port name).
    calls: Vec<(String, String)>,
}

impl ServiceReach {
    /// Reads a service's name, ports and calls from the wire.
    ///
    /// # Errors
    ///
    /// When a field is not UTF-8.
    pub fn read(
        name: &str,
        ports: capnp::struct_list::Reader<'_, port::Owned>,
        calls: capnp::struct_list::Reader<'_, call::Owned>,
    ) -> Result<Self, capnp::Error> {
        let mut reach = Self {
            name: name.to_owned(),
            ports: Vec::with_capacity(ports.len() as usize),
            calls: Vec::with_capacity(calls.len() as usize),
        };
        for port in ports {
            reach
                .ports
                .push((port.get_name()?.to_str()?.to_owned(), port.get_number()));
        }
        for call in calls {
            reach.calls.push((
                call.get_host()?.to_str()?.to_ascii_lowercase(),
                call.get_port()?.to_str()?.to_owned(),
            ));
        }
        Ok(reach)
    }
}

/// Where a call from a VM goes.
#[derive(Debug, PartialEq, Eq)]
pub struct CallTarget {
    /// The called VM's key.
    vm: String,
    service: String,
    port: u16,
}

impl CallTarget {
    pub fn vm(&self) -> &str {
        &self.vm
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

/// Why a call from a VM was not served here.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The calling VM did not declare this host.
    Undeclared,
    /// Declared, but the called service does not run on this worker: the
    /// called route host and port name, to forward it.
    Elsewhere { host: String, port: String },
}

/// The table, shared by the executor (writer) and the ingress (reader).
/// Why an `Arc<RwLock>`: the ingress serves requests from its own tasks
/// while commands change it.
#[derive(Debug, Clone, Default)]
pub struct Reach(Arc<RwLock<HashMap<String, Vec<ServiceReach>>>>);

impl Reach {
    /// Sets one service of `vm`, replacing the one with its name.
    pub fn put(&self, vm: &str, service: ServiceReach) {
        let mut vms = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let services = vms.entry(vm.to_owned()).or_default();
        services.retain(|s| s.name != service.name);
        services.push(service);
    }

    /// Forgets one service of `vm`.
    pub fn drop_service(&self, vm: &str, name: &str) {
        let mut vms = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(services) = vms.get_mut(vm) {
            services.retain(|s| s.name != name);
        }
    }

    /// Forgets `vm`.
    pub fn drop_vm(&self, vm: &str) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(vm);
    }

    /// Where a request from `caller` (a VM key) for `host` goes. `host` is a
    /// declared call's host, or `<port name>.<host>` to pick one port when
    /// the VM calls several ports of one service.
    ///
    /// # Errors
    ///
    /// [`Refusal::Undeclared`] when no service of `caller` calls `host`;
    /// [`Refusal::Elsewhere`] when the called service is not on this worker.
    pub fn resolve(&self, caller: &str, host: &str) -> Result<CallTarget, Refusal> {
        let vms = self.0.read().unwrap_or_else(PoisonError::into_inner);
        let declared = vms.get(caller).into_iter().flatten().flat_map(|s| &s.calls);
        let mut call = None;
        for (target, port) in declared {
            if target.eq_ignore_ascii_case(host) {
                call = call.or(Some((target, port)));
            } else if host
                .strip_suffix(target.as_str())
                .and_then(|rest| rest.strip_suffix('.'))
                .is_some_and(|name| name.eq_ignore_ascii_case(port))
            {
                call = Some((target, port));
                break;
            }
        }
        let (target, port) = call.ok_or(Refusal::Undeclared)?;
        local(&vms, target, port).ok_or_else(|| Refusal::Elsewhere {
            host: target.clone(),
            port: port.clone(),
        })
    }

    /// The service of this worker with route host `host`, on its port named
    /// `port`: a call another worker forwarded.
    pub fn serve(&self, host: &str, port: &str) -> Option<CallTarget> {
        let vms = self.0.read().unwrap_or_else(PoisonError::into_inner);
        local(&vms, host, port)
    }
}

/// The VM of `vms` that runs the service with route host `host`
/// (`<service>.<environment>.<project>`), on its port named `port`.
fn local(vms: &HashMap<String, Vec<ServiceReach>>, host: &str, port: &str) -> Option<CallTarget> {
    let mut parts = host.splitn(2, '.');
    let (Some(service), Some(scope)) = (parts.next(), parts.next()) else {
        return None;
    };
    vms.iter()
        .filter(|(vm, _)| {
            vm.strip_suffix(scope)
                .is_some_and(|rest| rest.ends_with('.'))
        })
        .find_map(|(vm, services)| {
            let found = services.iter().find(|s| s.name == service)?;
            let number = found.ports.iter().find(|(name, _)| name == port)?.1;
            Some(CallTarget {
                vm: vm.clone(),
                service: found.name.clone(),
                port: number,
            })
        })
}
