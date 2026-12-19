//! Why a publish, rollback or read failed.

use std::fmt;

/// Why a deployment operation failed. Every variant's text is safe to send
/// to the caller.
#[derive(Debug)]
pub enum DeployError {
    /// The request or the file was refused: bad path or name, a file that
    /// does not parse or does not fit the cluster.
    Invalid(String),
    /// No such scope, generation or label.
    NotFound(String),
    /// A Nix command failed.
    Command {
        /// The program run.
        program: &'static str,
        /// The end of what it wrote to stderr.
        detail: String,
    },
    /// Reading the file or a profile link failed.
    Io(String),
    /// The cache refused or did not answer a root change.
    Cache(String),
    /// The node is gone.
    Node(String),
}

impl fmt::Display for DeployError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) | Self::NotFound(reason) => f.write_str(reason),
            Self::Command { program, detail } => write!(f, "{program} failed: {detail}"),
            Self::Io(detail) => write!(f, "io: {detail}"),
            Self::Cache(detail) => write!(f, "cache: {detail}"),
            Self::Node(detail) => write!(f, "control plane node: {detail}"),
        }
    }
}

impl std::error::Error for DeployError {}
