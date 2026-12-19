//! Procurator's services as systemd units (plan T12): the worker runs each
//! service of a VM through `ServiceRuntime`, the same way on a host and
//! inside a VM (`context/specs/deployment-schema.md`, "The VM is a base,
//! the services run on it").

mod proxies;
mod runtime;
mod systemd;
mod vsock;

pub use runtime::{
    Action, Credential, Reload, RuntimeError, ServiceRuntime, UnitMetrics, UnitSpec, UnitStatus,
};
pub use systemd::Systemd;
