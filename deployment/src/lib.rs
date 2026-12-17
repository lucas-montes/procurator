//! The deployment file (schema 3) and the model every consumer works from.
//! Spec: `context/specs/deployment-schema.md`.

mod model;

pub use model::cluster::plan::{Applied, LedgerError, Plan, Status, UnitState, VmState};
pub use model::cluster::{Ceiling, Cluster, ClusterError, Worker};
pub use model::diff::Changes;
pub use model::resolve::{Invalid, ParseError, Path, Rule};
pub use model::{Model, ScopeId, ServiceId, VmId};
