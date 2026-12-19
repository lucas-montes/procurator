//! Each scope's deployment generations: Nix profiles on the control
//! plane's host, the files realised from the cache, roots in the cache, and
//! the label index.

mod book;
mod cache_roots;
mod config;
mod error;
mod labels;
mod nix;
mod profiles;

pub use book::{DeploymentFile, Deployments, GenerationInfo, Published};
pub use config::{CacheConfig, DeploymentsConfig};
pub use error::DeployError;
pub use labels::Label;
pub use profiles::Link;
