//! What the CI keeps about a run besides its checks and log: what it
//! uploaded to a cache, and the deployments it sent.
//! Why: repohub shows them per run and per repo (spec
//! `context/specs/observability-ui.md`).

use serde::Serialize;

use super::deploy::Deployment;

/// What a push uploaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    /// Outputs the run built, and what they reference that was made here.
    Built,
    /// A deployment's whole closure.
    Closure,
}

impl PushKind {
    /// Stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Built => "built",
            Self::Closure => "closure",
        }
    }

    /// Read a stored name.
    #[must_use]
    pub fn parse(stored: &str) -> Option<Self> {
        match stored {
            "built" => Some(Self::Built),
            "closure" => Some(Self::Closure),
            _ => None,
        }
    }
}

/// One upload of a run to a cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PushRecord {
    kind: PushKind,
    cache: String,
    /// Paths sent (for a closure: the paths it holds; the cache skips what it has).
    paths: u64,
    /// Why the upload failed; none when it went through.
    error: Option<String>,
    /// Unix seconds.
    at: i64,
}

impl PushRecord {
    #[must_use]
    pub fn new(kind: PushKind, cache: String, paths: u64, error: Option<String>, at: i64) -> Self {
        Self {
            kind,
            cache,
            paths,
            error,
            at,
        }
    }

    #[must_use]
    pub fn kind(&self) -> PushKind {
        self.kind
    }

    #[must_use]
    pub fn cache(&self) -> &str {
        &self.cache
    }

    #[must_use]
    pub fn paths(&self) -> u64 {
        self.paths
    }

    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }
}

/// Where a deployment's delivery to the deploy target stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    /// Not delivered yet; retried.
    Pending,
    Delivered,
    /// Retries ran out.
    GivenUp,
}

impl DeliveryState {
    /// Stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Delivered => "delivered",
            Self::GivenUp => "given_up",
        }
    }

    /// Read a stored name.
    #[must_use]
    pub fn parse(stored: &str) -> Option<Self> {
        match stored {
            "pending" => Some(Self::Pending),
            "delivered" => Some(Self::Delivered),
            "given_up" => Some(Self::GivenUp),
            _ => None,
        }
    }
}

/// A deployment a run sent, and how its delivery went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeploymentRecord {
    /// The delivery's id: newer deployments have higher ids.
    id: i64,
    run: i64,
    commit: String,
    /// Unix seconds when the run queued it.
    created_at: i64,
    state: DeliveryState,
    attempts: u32,
    last_error: Option<String>,
    deployment: Deployment,
}

impl DeploymentRecord {
    #[must_use]
    #[allow(clippy::too_many_arguments)] // one per stored column
    pub fn new(
        id: i64,
        run: i64,
        commit: String,
        created_at: i64,
        state: DeliveryState,
        attempts: u32,
        last_error: Option<String>,
        deployment: Deployment,
    ) -> Self {
        Self {
            id,
            run,
            commit,
            created_at,
            state,
            attempts,
            last_error,
            deployment,
        }
    }

    #[must_use]
    pub fn id(&self) -> i64 {
        self.id
    }

    #[must_use]
    pub fn run(&self) -> i64 {
        self.run
    }

    #[must_use]
    pub fn state(&self) -> DeliveryState {
        self.state
    }

    #[must_use]
    pub fn deployment(&self) -> &Deployment {
        &self.deployment
    }
}
