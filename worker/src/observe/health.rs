//! A service's last health check result, from the worker's prober.

/// One service's last check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHealth {
    service: String,
    /// "passing", "retrying" (failed fewer than `retries` times in a row)
    /// or "failing".
    status: &'static str,
    /// Consecutive failed checks.
    failures: u32,
    /// Unix seconds.
    checked_at: i64,
    /// The check's output, truncated.
    output: String,
    /// From the service's start to its first pass; 0: none yet.
    first_pass_ms: u64,
}

impl ServiceHealth {
    #[must_use]
    pub fn new(
        service: String,
        status: &'static str,
        failures: u32,
        checked_at: i64,
        output: String,
        first_pass_ms: u64,
    ) -> Self {
        Self {
            service,
            status,
            failures,
            checked_at,
            output,
            first_pass_ms,
        }
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    #[must_use]
    pub fn status(&self) -> &'static str {
        self.status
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

    #[must_use]
    pub fn first_pass_ms(&self) -> u64 {
        self.first_pass_ms
    }
}
