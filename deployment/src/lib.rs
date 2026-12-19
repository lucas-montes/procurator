//! The deployment file (schema 3) and the model every consumer works from.
//! Spec: `context/specs/deployment-schema.md`.

mod model;

pub use model::cluster::plan::report::ReportError;
pub use model::cluster::plan::{
    Applied, Effect, LedgerError, Plan, Status, Step, UnitState, VmState,
};
pub use model::cluster::{Ceiling, Cluster, ClusterError, Worker};
pub use model::diff::Changes;
pub use model::facts::{External, Fact, FactsError, ServiceFacts, Settings, Source, Value};
pub use model::resolve::{Invalid, ParseError, Path, Rule};
pub use model::{Model, Reload, ScopeId, ServiceId, ServiceInfo, VmId, VmInfo};
