//! The deployment file (schema 3) and the model every consumer works from.
//! Spec: `context/specs/deployment-schema.md`.

mod model;

pub use model::cluster::{Cluster, ClusterError};
pub use model::resolve::{Invalid, ParseError, Path, Rule};
pub use model::{Model, ScopeId, VmId};
