//! VM keys: the stable name of a VM across the cluster,
//! `<id>.<environment>.<project>` (`deployment::VmId`'s display), as desired
//! by a scope's current file and as workers report it.

use std::fmt::{Display, Formatter};

/// Stable logical identity of one VM.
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

#[cfg(test)]
mod tests {
    use super::{StoreError, VmKey};

    #[test]
    fn rejects_empty_vm_key() {
        assert_eq!(VmKey::new(""), Err(StoreError::EmptyVmKey));
        assert_eq!(VmKey::new("  "), Err(StoreError::EmptyVmKey));
    }
}
