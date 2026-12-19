//! The services of a VM, from its applied spec, and their unit states.

use capnp::message::ReaderOptions;
use capnp::serialize::BufferSegments;
use commands::common_capnp::{UnitState, vm_spec};

use crate::applied::Applied;
use crate::spec::ServiceRef;
use crate::vmm::Factory;

/// The applied spec of `vm`; `None` while it is being created (not saved
/// yet) or when it can't be read.
pub fn applied(applied: &Applied, vm: &str) -> Option<Vec<u8>> {
    applied.read(vm).ok()
}

/// Reads the serialized `spec`.
///
/// # Errors
///
/// When it is not a Cap'n Proto message.
pub fn read(spec: &[u8]) -> Result<capnp::message::Reader<BufferSegments<&[u8]>>, capnp::Error> {
    let mut bytes = spec;
    capnp::serialize::read_message_from_flat_slice(&mut bytes, ReaderOptions::new())
}

/// Calls `visit` with each service of `spec`, a `VmSpec`.
///
/// # Errors
///
/// When the message does not read as one.
pub fn each_of<'a, 's, F: Factory>(
    spec: &'a capnp::message::Reader<BufferSegments<&'s [u8]>>,
    mut visit: impl FnMut(ServiceRef<'a>),
) -> Result<(), capnp::Error> {
    let spec: vm_spec::Reader<'a, F::BackendConfig> = spec.get_root()?;
    for service in spec.get_services()? {
        visit(ServiceRef::read(service)?);
    }
    Ok(())
}

/// A unit's `ActiveState` as the three states the control plane plans on.
pub fn unit_state(active: &str) -> UnitState {
    match active {
        "active" | "activating" | "reloading" => UnitState::Active,
        "failed" => UnitState::Failed,
        _ => UnitState::Inactive,
    }
}
