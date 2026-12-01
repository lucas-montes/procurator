//! A service's last health check result, as the guest logged it.

/// One service's last check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHealth {
    service: String,
    /// "passing", "retrying" or "failing" (`nix/lib/system/vm.nix`).
    status: String,
    /// Consecutive failed checks.
    failures: u32,
    /// Unix seconds, the guest's clock.
    checked_at: i64,
    /// The check's output, truncated by the guest.
    output: String,
}

impl ServiceHealth {
    #[must_use]
    pub fn new(
        service: String,
        status: String,
        failures: u32,
        checked_at: i64,
        output: String,
    ) -> Self {
        Self {
            service,
            status,
            failures,
            checked_at,
            output,
        }
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    #[must_use]
    pub fn failures(&self) -> u32 {
        self.failures
    }

    #[must_use]
    pub fn checked_at(&self) -> i64 {
        self.checked_at
    }

    #[must_use]
    pub fn output(&self) -> &str {
        &self.output
    }
}
