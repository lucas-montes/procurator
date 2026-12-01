//! What repohub shows of the CI and the cache: its own read model, filled
//! by the ports in `application::delivery` (in process in the monolith, over
//! HTTP otherwise).

/// One run of a repo's CI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    id: i64,
    commit: String,
    /// `refs/heads/main`, `refs/tags/v1`.
    git_ref: String,
    pusher: Option<String>,
    /// queued, running, passed, failed, cancelled, error.
    status: String,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    /// How many checks ended in each status.
    checks: Vec<(String, u32)>,
}

impl RunSummary {
    #[must_use]
    pub fn new(id: i64, commit: String, git_ref: String, status: String, created_at: i64) -> Self {
        Self {
            id,
            commit,
            git_ref,
            pusher: None,
            status,
            created_at,
            started_at: None,
            finished_at: None,
            checks: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_pusher(mut self, pusher: Option<String>) -> Self {
        self.pusher = pusher;
        self
    }

    #[must_use]
    pub fn with_times(mut self, started_at: Option<i64>, finished_at: Option<i64>) -> Self {
        self.started_at = started_at;
        self.finished_at = finished_at;
        self
    }

    #[must_use]
    pub fn with_checks(mut self, checks: Vec<(String, u32)>) -> Self {
        self.checks = checks;
        self
    }

    #[must_use]
    pub fn id(&self) -> i64 {
        self.id
    }

    #[must_use]
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// The first 12 characters of the commit.
    #[must_use]
    pub fn short_commit(&self) -> &str {
        self.commit.get(..12).unwrap_or(&self.commit)
    }

    #[must_use]
    pub fn git_ref(&self) -> &str {
        &self.git_ref
    }

    /// The branch or tag name, without `refs/heads/` or `refs/tags/`.
    #[must_use]
    pub fn ref_name(&self) -> &str {
        self.git_ref
            .strip_prefix("refs/heads/")
            .or_else(|| self.git_ref.strip_prefix("refs/tags/"))
            .unwrap_or(&self.git_ref)
    }

    #[must_use]
    pub fn pusher(&self) -> Option<&str> {
        self.pusher.as_deref()
    }

    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    #[must_use]
    pub fn created_at(&self) -> i64 {
        self.created_at
    }

    #[must_use]
    pub fn started_at(&self) -> Option<i64> {
        self.started_at
    }

    #[must_use]
    pub fn finished_at(&self) -> Option<i64> {
        self.finished_at
    }

    #[must_use]
    pub fn checks(&self) -> &[(String, u32)] {
        &self.checks
    }

    /// Seconds from start to finish, once finished.
    #[must_use]
    pub fn duration(&self) -> Option<i64> {
        Some(self.finished_at? - self.started_at?)
    }

    /// Seconds from push to start, once started.
    #[must_use]
    pub fn queued_for(&self) -> Option<i64> {
        Some(self.started_at? - self.created_at)
    }
}

/// One check of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckView {
    attr: String,
    system: String,
    status: String,
    /// The `.drv`, once evaluated.
    drv: Option<String>,
    outputs: Vec<String>,
}

impl CheckView {
    #[must_use]
    pub fn new(
        attr: String,
        system: String,
        status: String,
        drv: Option<String>,
        outputs: Vec<String>,
    ) -> Self {
        Self {
            attr,
            system,
            status,
            drv,
            outputs,
        }
    }

    #[must_use]
    pub fn attr(&self) -> &str {
        &self.attr
    }

    #[must_use]
    pub fn system(&self) -> &str {
        &self.system
    }

    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    #[must_use]
    pub fn drv(&self) -> Option<&str> {
        self.drv.as_deref()
    }

    #[must_use]
    pub fn outputs(&self) -> &[String] {
        &self.outputs
    }
}

/// What a run uploaded to a cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushView {
    /// built (check outputs) or closure (a deployment's).
    kind: String,
    cache: String,
    paths: u64,
    error: Option<String>,
    at: i64,
}

impl PushView {
    #[must_use]
    pub fn new(kind: String, cache: String, paths: u64, error: Option<String>, at: i64) -> Self {
        Self {
            kind,
            cache,
            paths,
            error,
            at,
        }
    }

    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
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

/// A run with its checks and uploads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDetail {
    summary: RunSummary,
    checks: Vec<CheckView>,
    pushes: Vec<PushView>,
}

impl RunDetail {
    #[must_use]
    pub fn new(summary: RunSummary, checks: Vec<CheckView>, pushes: Vec<PushView>) -> Self {
        Self {
            summary,
            checks,
            pushes,
        }
    }

    #[must_use]
    pub fn summary(&self) -> &RunSummary {
        &self.summary
    }

    #[must_use]
    pub fn checks(&self) -> &[CheckView] {
        &self.checks
    }

    #[must_use]
    pub fn pushes(&self) -> &[PushView] {
        &self.pushes
    }
}

/// A service a release declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDecl {
    name: String,
    /// The VM that runs it in this environment.
    vm: Option<String>,
    /// app or ready-made.
    kind: String,
    ports: Vec<(String, u16)>,
    /// Whether it declares a health check.
    checked: bool,
}

impl ServiceDecl {
    #[must_use]
    pub fn new(
        name: String,
        vm: Option<String>,
        kind: String,
        ports: Vec<(String, u16)>,
        checked: bool,
    ) -> Self {
        Self {
            name,
            vm,
            kind,
            ports,
            checked,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn vm(&self) -> Option<&str> {
        self.vm.as_deref()
    }

    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    #[must_use]
    pub fn ports(&self) -> &[(String, u16)] {
        &self.ports
    }

    #[must_use]
    pub fn checked(&self) -> bool {
        self.checked
    }
}

/// A deployment a run sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentView {
    id: i64,
    run: i64,
    /// pending, delivered, failed.
    state: String,
    /// The deployment file (a release, for format 2).
    path: String,
    /// For a release: its system and environment.
    release: Option<(String, String)>,
    /// (VM, worker).
    vms: Vec<(String, String)>,
    services: Vec<ServiceDecl>,
    /// (from, to): `from` depends on `to`.
    relationships: Vec<(String, String)>,
}

impl DeploymentView {
    #[must_use]
    pub fn new(id: i64, run: i64, state: String, path: String, vms: Vec<(String, String)>) -> Self {
        Self {
            id,
            run,
            state,
            path,
            release: None,
            vms,
            services: Vec::new(),
            relationships: Vec::new(),
        }
    }

    /// The same deployment as a release (format 2) of `system` in
    /// `environment`, with its model.
    #[must_use]
    pub fn with_release(
        mut self,
        system: String,
        environment: String,
        services: Vec<ServiceDecl>,
        relationships: Vec<(String, String)>,
    ) -> Self {
        self.release = Some((system, environment));
        self.services = services;
        self.relationships = relationships;
        self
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
    pub fn state(&self) -> &str {
        &self.state
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn system(&self) -> Option<&str> {
        self.release.as_ref().map(|(system, _)| system.as_str())
    }

    #[must_use]
    pub fn environment(&self) -> Option<&str> {
        self.release
            .as_ref()
            .map(|(_, environment)| environment.as_str())
    }

    #[must_use]
    pub fn vms(&self) -> &[(String, String)] {
        &self.vms
    }

    #[must_use]
    pub fn services(&self) -> &[ServiceDecl] {
        &self.services
    }

    #[must_use]
    pub fn relationships(&self) -> &[(String, String)] {
        &self.relationships
    }
}

/// One bucket of a cache's lookups and uploads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachePoint {
    at: i64,
    hits: u64,
    misses: u64,
    uploads: u64,
    upload_bytes: u64,
}

impl CachePoint {
    #[must_use]
    pub fn new(at: i64, hits: u64, misses: u64, uploads: u64, upload_bytes: u64) -> Self {
        Self {
            at,
            hits,
            misses,
            uploads,
            upload_bytes,
        }
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }

    #[must_use]
    pub fn hits(&self) -> u64 {
        self.hits
    }

    #[must_use]
    pub fn misses(&self) -> u64 {
        self.misses
    }

    #[must_use]
    pub fn uploads(&self) -> u64 {
        self.uploads
    }

    #[must_use]
    pub fn upload_bytes(&self) -> u64 {
        self.upload_bytes
    }
}
