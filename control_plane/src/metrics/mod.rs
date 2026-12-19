//! Metric history for the control plane: rollups of what heartbeats carry,
//! the generations it published, and VM and worker events, in its own
//! `SQLite` file with configurable retention.
//! Why its own module and store: the user asked for it to be extractable
//! into a service of its own later (spec `context/specs/observability-ui.md`).

mod config;
mod recorder;
mod sample;
mod store;

pub use config::{MetricsConfig, Tier};
pub use recorder::Recorder;
pub use sample::{
    EndpointSample, FlowSample, HealthSample, HostSample, Measured, ServiceSample, TapSample,
    VmSample, WorkerEvent,
};
pub use store::{
    DevicePoint, EventRow, FlowPoint, GenerationRow, HostPoint, IncidentRow, RequestPoint, Store,
    VmPoint,
};
