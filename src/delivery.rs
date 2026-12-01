//! Repohub's delivery pages in the monolith read the CI and the cache in
//! process, through repohub's ports (decision D8 in
//! `context/plans/observability-ui.md`): the same use cases the services'
//! HTTP APIs call, without HTTP.

use std::sync::Arc;

use cache::adapters::fs::FsBlobStore;
use cache::adapters::sqlite::SqliteIndex;
use cache::adapters::system::SystemEnv;
use ci_service::adapters::nix::{GitConfigSource, NixBuilder};
use ci_service::adapters::notify::Routed;
use ci_service::adapters::secrets::FileSecretStore;
use ci_service::adapters::sqlite::SqliteRunStore;
use ci_service::adapters::system::SystemClock;
use ci_service::adapters::webhook::WebhookNotifier;
use ci_service::application::ServiceError;
use ci_service::domain::access::Credential;
use ci_service::domain::record::DeploymentRecord;
use ci_service::domain::run::{RepoName, Run, RunId};
use repohub::application::delivery::{CacheReads, CiReads, ReadError, Viewer};
use repohub::domain::{
    CachePoint, CheckView, DeploymentView, PushView, RunDetail, RunSummary, ServiceDecl,
};

use crate::access::RepohubAccess;
use crate::deploy::Deploys;

/// The CI's use cases as the monolith wires them.
#[allow(
    clippy::type_complexity,
    reason = "the CI's wiring, spelled out: the project uses no type aliases"
)]
pub struct InProcessCi {
    service: Arc<
        ci_service::application::Service<
            SqliteRunStore,
            SystemClock,
            NixBuilder,
            GitConfigSource,
            Routed<WebhookNotifier<FileSecretStore>, Deploys>,
            RepohubAccess,
        >,
    >,
}

impl InProcessCi {
    #[allow(
        clippy::type_complexity,
        reason = "the CI's wiring, spelled out: the project uses no type aliases"
    )]
    pub fn new(
        service: Arc<
            ci_service::application::Service<
                SqliteRunStore,
                SystemClock,
                NixBuilder,
                GitConfigSource,
                Routed<WebhookNotifier<FileSecretStore>, Deploys>,
                RepohubAccess,
            >,
        >,
    ) -> Self {
        Self { service }
    }
}

fn credential(viewer: Viewer<'_>) -> Credential<'_> {
    viewer.token().map_or(Credential::None, Credential::Bearer)
}

fn read_error(error: ServiceError) -> ReadError {
    match error {
        ServiceError::NotFound => ReadError::NotFound,
        ServiceError::Forbidden | ServiceError::Unauthenticated => ReadError::Forbidden,
        other => ReadError::Unavailable(other.to_string()),
    }
}

fn repo_name(owner: &str, repo: &str) -> Result<RepoName, ReadError> {
    RepoName::parse(format!("{owner}/{repo}")).map_err(|_| ReadError::NotFound)
}

fn summary(run: &Run) -> RunSummary {
    let request = run.request();
    let times = run.times();
    RunSummary::new(
        run.id().get(),
        request.commit().as_str().to_owned(),
        request.git_ref().as_str().to_owned(),
        run.status().as_str().to_owned(),
        times.created_at(),
    )
    .with_pusher(request.pusher().map(|p| p.as_str().to_owned()))
    .with_times(times.started_at(), times.finished_at())
}

fn deployment_view(record: &DeploymentRecord) -> DeploymentView {
    let deployment = record.deployment();
    let view = DeploymentView::new(
        record.id(),
        record.run(),
        record.state().as_str().to_owned(),
        deployment.path().to_owned(),
        deployment
            .vms()
            .iter()
            .map(|vm| (vm.id().to_owned(), vm.worker().to_owned()))
            .collect(),
    );
    let Some(release) = deployment.release() else {
        return view;
    };
    let model = release.model();
    view.with_release(
        release.system().to_owned(),
        release.environment().to_owned(),
        model
            .services()
            .iter()
            .map(|service| {
                ServiceDecl::new(
                    service.name().to_owned(),
                    service.vm().map(str::to_owned),
                    service.kind().to_owned(),
                    service
                        .ports()
                        .iter()
                        .map(|(name, port)| (name.clone(), *port))
                        .collect(),
                    service.health().is_some(),
                )
            })
            .collect(),
        model
            .relationships()
            .iter()
            .map(|r| (r.from().to_owned(), r.to().to_owned()))
            .collect(),
    )
}

impl CiReads for InProcessCi {
    async fn runs(
        &self,
        viewer: Viewer<'_>,
        owner: &str,
        repo: &str,
        limit: u32,
    ) -> Result<Vec<RunSummary>, ReadError> {
        let repo = repo_name(owner, repo)?;
        let runs = self
            .service
            .runs(credential(viewer), &repo, None, limit)
            .await
            .map_err(read_error)?;
        let counts = self
            .service
            .check_counts(credential(viewer), &repo, &runs)
            .await
            .map_err(read_error)?;
        Ok(runs
            .iter()
            .map(|run| {
                let checks = counts
                    .iter()
                    .filter(|(id, _, _)| *id == run.id())
                    .map(|(_, status, count)| (status.as_str().to_owned(), *count))
                    .collect();
                summary(run).with_checks(checks)
            })
            .collect())
    }

    async fn run(&self, viewer: Viewer<'_>, id: i64) -> Result<RunDetail, ReadError> {
        let id = RunId::new(id);
        let run = self
            .service
            .run(credential(viewer), id)
            .await
            .map_err(read_error)?;
        let checks = self
            .service
            .checks(credential(viewer), id)
            .await
            .map_err(read_error)?;
        let pushes = self
            .service
            .pushes(credential(viewer), id)
            .await
            .map_err(read_error)?;
        let mut counts: Vec<(String, u32)> = Vec::new();
        for check in &checks {
            let status = check.status().as_str();
            match counts.iter_mut().find(|(s, _)| s == status) {
                Some((_, count)) => *count += 1,
                None => counts.push((status.to_owned(), 1)),
            }
        }
        Ok(RunDetail::new(
            summary(&run).with_checks(counts),
            checks
                .iter()
                .map(|check| {
                    CheckView::new(
                        check.attr().to_owned(),
                        check.system().to_owned(),
                        check.status().as_str().to_owned(),
                        check.derivation().map(|d| d.path().to_owned()),
                        check
                            .derivation()
                            .map_or_else(Vec::new, |d| d.outputs().to_vec()),
                    )
                })
                .collect(),
            pushes
                .iter()
                .map(|push| {
                    PushView::new(
                        push.kind().as_str().to_owned(),
                        push.cache().to_owned(),
                        push.paths(),
                        push.error().map(str::to_owned),
                        push.at(),
                    )
                })
                .collect(),
        ))
    }

    async fn deployments(
        &self,
        viewer: Viewer<'_>,
        owner: &str,
        repo: &str,
        limit: u32,
    ) -> Result<Vec<DeploymentView>, ReadError> {
        let repo = repo_name(owner, repo)?;
        let records = self
            .service
            .deployments(credential(viewer), &repo, None, limit)
            .await
            .map_err(read_error)?;
        Ok(records.iter().map(deployment_view).collect())
    }
}

/// The cache's use cases as the monolith wires them.
pub struct InProcessCache {
    service: Arc<cache::application::Service<FsBlobStore, SqliteIndex, SystemEnv>>,
}

impl InProcessCache {
    pub fn new(
        service: Arc<cache::application::Service<FsBlobStore, SqliteIndex, SystemEnv>>,
    ) -> Self {
        Self { service }
    }
}

impl CacheReads for InProcessCache {
    async fn stats(&self, cache: &str, since: i64) -> Result<(i64, Vec<CachePoint>), ReadError> {
        // Why System: repohub already decided the viewer may see the
        // repo whose cache this is (D6).
        let series = self
            .service
            .stats(
                &cache::domain::access::Principal::System,
                cache,
                Some(since),
            )
            .await
            .map_err(|error| ReadError::Unavailable(error.to_string()))?;
        Ok((
            series.resolution_secs(),
            series
                .points()
                .iter()
                .map(|p| {
                    CachePoint::new(p.at(), p.hits(), p.misses(), p.uploads(), p.upload_bytes())
                })
                .collect(),
        ))
    }
}
