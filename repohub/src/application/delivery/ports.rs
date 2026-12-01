//! What repohub's delivery pages read from the CI and the cache (decision D8
//! in `context/plans/observability-ui.md`): ports, so the monolith calls the
//! services in process and a standalone repohub calls their HTTP APIs, with
//! the same pages.

use std::future::Future;

use crate::domain::{CachePoint, DeploymentView, RunDetail, RunSummary};

/// Why a read failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// No such run.
    NotFound,
    /// The viewer may not read the repo.
    Forbidden,
    /// The service is down, unreachable, or failed.
    Unavailable(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("not found"),
            Self::Forbidden => f.write_str("not visible to you"),
            Self::Unavailable(m) => write!(f, "unavailable: {m}"),
        }
    }
}

impl std::error::Error for ReadError {}

/// Who reads: the repohub token the viewer sent, if any. The CI decides
/// what it may see, as it does for its own API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewer<'a> {
    token: Option<&'a str>,
}

impl<'a> Viewer<'a> {
    #[must_use]
    pub fn new(token: Option<&'a str>) -> Self {
        Self { token }
    }

    #[must_use]
    pub fn token(&self) -> Option<&'a str> {
        self.token
    }
}

/// A repo's CI: runs, their checks and uploads, deployments.
pub trait CiReads: Send + Sync + 'static {
    /// `owner/repo`'s newest `limit` runs, each with its check counts.
    fn runs(
        &self,
        viewer: Viewer<'_>,
        owner: &str,
        repo: &str,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<RunSummary>, ReadError>> + Send;

    /// One run with its checks and uploads.
    fn run(
        &self,
        viewer: Viewer<'_>,
        id: i64,
    ) -> impl Future<Output = Result<RunDetail, ReadError>> + Send;

    /// The newest `limit` deployments `owner/repo`'s runs sent.
    fn deployments(
        &self,
        viewer: Viewer<'_>,
        owner: &str,
        repo: &str,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<DeploymentView>, ReadError>> + Send;
}

/// A cache's lookup and upload counts.
pub trait CacheReads: Send + Sync + 'static {
    /// `cache`'s buckets from `since` (unix seconds) and their resolution
    /// in seconds (0: no history kept).
    fn stats(
        &self,
        cache: &str,
        since: i64,
    ) -> impl Future<Output = Result<(i64, Vec<CachePoint>), ReadError>> + Send;
}
