//! The reconciler (plan T09): the node plans and keeps the ledger; the
//! executor calls each command on its worker's session.

mod executor;
mod ledger;
mod reconciler;

pub use executor::{Dispatch, Outcome, call, run as run_executor};

pub use reconciler::{Drift, Inputs, Note, Reconciler, encode};
