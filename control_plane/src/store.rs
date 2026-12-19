//! The desired state: each VM of the active generation, pinned to its
//! worker. Every entry carries a stable [`VmKey`] and an explicit target
//! [`WorkerId`]; the store orders and filters by key and never reads the VM
//! payload. Publishing replaces the whole desired state; monotonicity is the
//! node's to check. Delivering it to workers is the reconciler's (T09).
//!
//! [`WorkerId`]: super::registry::WorkerId

use std::collections::HashMap;
use std::fmt::{Display, Formatter};

use super::registry::WorkerId;

/// Monotonic desired-state generation published by the control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Generation(u64);

impl Generation {
    /// Wraps a raw generation number.
    #[must_use]
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw generation number.
    #[must_use]
    pub fn value(self) -> u64 {
        self.0
    }

    /// Returns whether `self` is newer than the given generation.
    #[must_use]
    pub fn is_newer_than(self, other: u64) -> bool {
        self.0 > other
    }
}

impl Display for Generation {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Stable logical identity of one desired VM: the `VmSpec` id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VmKey(String);

impl VmKey {
    /// Creates a VM key from a raw identity string.
    ///
    /// # Errors
    ///
    /// Returns `StoreError::EmptyVmKey` when `key` is empty or whitespace-only.
    pub fn new(key: impl Into<String>) -> Result<Self, StoreError> {
        let key = key.into();
        if key.trim().is_empty() {
            return Err(StoreError::EmptyVmKey);
        }
        Ok(Self(key))
    }

    /// Borrows the raw key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for VmKey {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One desired VM pinned to an explicit target worker, with its encoded
/// `VmSpec` (checked at publish; not stored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredEntry {
    vm_key: VmKey,
    target: WorkerId,
    spec: Vec<u8>,
}

impl DesiredEntry {
    /// Pins `vm_key` to `target` for explicit placement (no spec bytes yet).
    #[must_use]
    pub fn new(vm_key: VmKey, target: WorkerId) -> Self {
        Self {
            vm_key,
            target,
            spec: Vec::new(),
        }
    }

    /// Attaches the opaque serialized `VmSpec` bytes.
    #[must_use]
    pub fn with_spec(mut self, spec: Vec<u8>) -> Self {
        self.spec = spec;
        self
    }

    /// Borrows the VM key.
    #[must_use]
    pub fn vm_key(&self) -> &VmKey {
        &self.vm_key
    }

    /// Borrows the explicit target worker.
    #[must_use]
    pub fn target(&self) -> &WorkerId {
        &self.target
    }

    /// Borrows the encoded spec, empty when none was given.
    #[must_use]
    pub fn spec(&self) -> &[u8] {
        &self.spec
    }
}

/// Store failures for key validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// VM key was empty or whitespace-only.
    EmptyVmKey,
}

impl Display for StoreError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyVmKey => f.write_str("vm key must not be empty"),
        }
    }
}

impl std::error::Error for StoreError {}

/// The desired VMs of the active generation, by worker, in key order.
#[derive(Debug, Default)]
pub struct DesiredState {
    per_worker: HashMap<WorkerId, Vec<VmKey>>,
}

impl DesiredState {
    /// Replaces the whole desired state with `entries`.
    pub fn publish(&mut self, entries: Vec<DesiredEntry>) {
        let mut per_worker: HashMap<WorkerId, Vec<VmKey>> = HashMap::new();
        for entry in entries {
            per_worker
                .entry(entry.target)
                .or_default()
                .push(entry.vm_key);
        }
        for vms in per_worker.values_mut() {
            vms.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        }
        self.per_worker = per_worker;
    }

    /// The VMs `worker` should run; none when it has nothing or is unknown.
    #[must_use]
    pub fn desired_for(&self, worker: &WorkerId) -> &[VmKey] {
        self.per_worker.get(worker).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::{DesiredEntry, DesiredState, StoreError, VmKey};
    use crate::registry::WorkerId;

    fn worker_id(name: &str) -> WorkerId {
        WorkerId::new(name).expect("test worker id must be valid")
    }

    fn vm_key(name: &str) -> VmKey {
        VmKey::new(name).expect("test vm key must be valid")
    }

    fn entry(vm: &str, worker: &str) -> DesiredEntry {
        DesiredEntry::new(vm_key(vm), worker_id(worker))
    }

    #[test]
    fn rejects_empty_vm_key() {
        assert_eq!(VmKey::new(""), Err(StoreError::EmptyVmKey));
        assert_eq!(VmKey::new("  "), Err(StoreError::EmptyVmKey));
    }

    #[test]
    fn nothing_is_desired_before_any_publish() {
        assert_eq!(DesiredState::default().desired_for(&worker_id("w1")), []);
    }

    #[test]
    fn filters_by_explicit_target_in_key_order() {
        let mut store = DesiredState::default();
        store.publish(vec![
            entry("vm-b", "w1"),
            entry("vm-a", "w1"),
            entry("vm-c", "w2"),
        ]);

        assert_eq!(
            store.desired_for(&worker_id("w1")),
            [vm_key("vm-a"), vm_key("vm-b")]
        );
        assert_eq!(store.desired_for(&worker_id("w2")), [vm_key("vm-c")]);
        assert_eq!(store.desired_for(&worker_id("ghost")), []);
    }

    #[test]
    fn republish_replaces_the_full_desired_state() {
        let mut store = DesiredState::default();
        store.publish(vec![entry("vm-a", "w1"), entry("vm-b", "w1")]);
        store.publish(vec![entry("vm-b", "w1")]);

        assert_eq!(store.desired_for(&worker_id("w1")), [vm_key("vm-b")]);
    }
}
