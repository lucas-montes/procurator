mod process;
mod repo;

pub use process::{RepoPath, clone_into_bare, create_bare_repo};
pub use repo::{GitRepo, filter_submodules};
