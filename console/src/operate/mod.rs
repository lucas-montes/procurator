//! Operator commands (plan T32): the catalogue the console offers per
//! target, and the thread that runs them against the control plane.

mod catalogue;
mod thread;

pub use catalogue::resolve;
pub use thread::{Operator, Output};
