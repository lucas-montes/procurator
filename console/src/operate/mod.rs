//! Operator commands: the catalogue the console offers per
//! target, and the thread that runs them against the control plane.

mod catalogue;
mod thread;

pub use catalogue::{read_logs, resolve};
pub use thread::{Operator, Output};
