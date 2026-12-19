//! Repohub's delivery pages: a repo's runs, a run, its deployments, a
//! service, the cache, and a project's service map and insights
//! (spec `context/specs/observability-ui.md`).
//!
//! | Page | Path |
//! |---|---|
//! | runs | `/{user}/{project}/{repo}/-/runs` |
//! | run | `/{user}/{project}/{repo}/-/runs/{id}` |
//! | deployments | `/{user}/{project}/{repo}/-/deployments` |
//! | service | `/{user}/{project}/{repo}/-/services/{service}` |
//! | cache | `/{user}/{project}/{repo}/-/cache` |
//! | service map | `/{user}/{project}/-/map` |
//! | insights | `/{user}/{project}/-/insights` |
//!
//! Why `/-/`: a repo or project may be named `runs` or `map`.
//!
//! Access (D6): whoever may read the repo sees its pages, logs included. The
//! viewer is anonymous, or the owner of the repohub token sent as
//! `Authorization: Bearer`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use askama::Template;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;

use super::views::{self, MapEdge, MapNode, Placed};
use crate::adapters::cluster::{
    Cluster, ClusterClient, ClusterEvent, EndpointStats, GenerationRecord, VmState,
};
use crate::adapters::shared::database::Database;
use crate::adapters::shared::views::HtmlTemplate;
use crate::application::delivery::{CacheReads, CiReads, ReadError, Viewer};
use crate::domain::{
    CachePoint, Deploy, DeploymentView, Incident, Insights, InsightsConfig, InsightsInput,
    RequestSample, RunDetail, RunSummary, RunTiming, ServiceDecl,
};
use crate::services::AccessService;

/// Runs listed on a page.
const RUNS_PAGE: u32 = 50;
/// Deployments read for history and the map.
const DEPLOYMENTS_PAGE: u32 = 20;
/// Default chart range.
const DEFAULT_HOURS: i64 = 6;
/// Journal entries read for a service's logs.
const LOG_LINES: u32 = 1000;
/// Insights look this far back.
const INSIGHTS_DAYS: i64 = 28;

/// What the delivery pages read from: the CI and the cache through their
/// ports, the cluster through its Cap'n Proto client.
pub struct DeliveryState<C, K> {
    db: Database,
    access: AccessService,
    /// Bare repos, for tags (`git for-each-ref`).
    repos_base: String,
    ci: Option<C>,
    cache: Option<K>,
    cluster: Option<ClusterClient>,
    insights: Option<InsightsConfig>,
}

impl<C: CiReads, K: CacheReads> DeliveryState<C, K> {
    #[must_use]
    pub fn new(db: Database, repos_base: &str) -> Self {
        Self {
            access: AccessService::new(db.clone()),
            db,
            repos_base: repos_base.to_owned(),
            ci: None,
            cache: None,
            cluster: None,
            insights: None,
        }
    }

    #[must_use]
    pub fn with_ci(mut self, ci: C) -> Self {
        self.ci = Some(ci);
        self
    }

    #[must_use]
    pub fn with_cache(mut self, cache: K) -> Self {
        self.cache = Some(cache);
        self
    }

    #[must_use]
    pub fn with_cluster(mut self, cluster: ClusterClient) -> Self {
        self.cluster = Some(cluster);
        self
    }

    #[must_use]
    pub fn with_insights(mut self, config: Option<InsightsConfig>) -> Self {
        self.insights = config;
        self
    }
}

/// The routes, for `Router::merge` next to repohub's others.
pub fn routes<C: CiReads, K: CacheReads>() -> Router<Arc<DeliveryState<C, K>>> {
    Router::new()
        .route("/assets/charts.js", get(charts_js))
        .route("/assets/charts.css", get(charts_css))
        .route("/{username}/{project}/{repo}/-/runs", get(runs::<C, K>))
        .route("/{username}/{project}/{repo}/-/runs/{id}", get(run::<C, K>))
        .route(
            "/{username}/{project}/{repo}/-/deployments",
            get(deployments::<C, K>),
        )
        .route(
            "/{username}/{project}/{repo}/-/services/{service}",
            get(service::<C, K>),
        )
        .route("/{username}/{project}/{repo}/-/cache", get(cache::<C, K>))
        .route("/{username}/{project}/-/map", get(map::<C, K>))
        .route("/{username}/{project}/-/insights", get(insights::<C, K>))
        .route(
            "/-/repos/{owner}/{repo}/runs/{id}",
            get(run_by_repo::<C, K>),
        )
}

async fn charts_js() -> impl IntoResponse {
    ([("content-type", "text/javascript")], ui::CHARTS_JS)
}

async fn charts_css() -> impl IntoResponse {
    ([("content-type", "text/css")], ui::CHARTS_STYLESHEET)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// A page that says why there is nothing to show.
#[derive(Template)]
#[template(path = "delivery/problem.html")]
struct ProblemTemplate<'a> {
    title: &'a str,
    message: String,
}

fn problem(status: StatusCode, title: &str, message: String) -> Response {
    (
        status,
        HtmlTemplate::new(ProblemTemplate { title, message }),
    )
        .into_response()
}

/// [`problem`], boxed for `Result` errors.
#[allow(
    clippy::unnecessary_box_returns,
    reason = "keeps the Err of `Result`s small (clippy::result_large_err)"
)]
fn denied(status: StatusCode, title: &str, message: String) -> Box<Response> {
    Box::new(problem(status, title, message))
}

fn read_problem(what: &str, error: &ReadError) -> Response {
    let status = match error {
        ReadError::NotFound => StatusCode::NOT_FOUND,
        ReadError::Forbidden => StatusCode::FORBIDDEN,
        ReadError::Unavailable(_) => StatusCode::BAD_GATEWAY,
    };
    problem(status, what, error.to_string())
}

/// The breadcrumb names of a repo page.
#[derive(Debug, Clone)]
struct RepoPath {
    user: String,
    project: String,
    repo: String,
}

impl RepoPath {
    /// `/{user}/{project}/{repo}`.
    fn base(&self) -> String {
        format!("/{}/{}/{}", self.user, self.project, self.repo)
    }

    /// The CI's and the control plane's name for it: `user/repo`.
    fn full(&self) -> String {
        format!("{}/{}", self.user, self.repo)
    }
}

impl<C: CiReads, K: CacheReads> DeliveryState<C, K> {
    /// Whether the viewer may read `owner/repo`; the response to send when not.
    async fn may_read(
        &self,
        headers: &HeaderMap,
        owner: &str,
        repo: &str,
    ) -> Result<(), Box<Response>> {
        let user = match bearer(headers) {
            Some(token) => match self.access.authenticate(token).await {
                Ok(Some(user)) => Some(user),
                Ok(None) => {
                    return Err(denied(
                        StatusCode::UNAUTHORIZED,
                        "Unknown token",
                        String::from("The bearer token is not a repohub token."),
                    ));
                }
                Err(error) => {
                    return Err(denied(StatusCode::BAD_GATEWAY, "Access", error.to_string()));
                }
            },
            None => None,
        };
        match self.access.can_read(user.as_deref(), owner, repo).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(denied(
                StatusCode::NOT_FOUND,
                "Not found",
                format!("No repo {owner}/{repo} you may read."),
            )),
            Err(error) => Err(denied(StatusCode::BAD_GATEWAY, "Access", error.to_string())),
        }
    }

    fn ci(&self) -> Result<&C, Box<Response>> {
        self.ci.as_ref().ok_or_else(|| {
            Box::new(problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "No CI",
                String::from("Repohub has no CI to read (ci_url in its config, or the monolith)."),
            ))
        })
    }

    /// Tags per commit in the repo's bare repository.
    async fn tags(&self, owner: &str, repo: &str) -> BTreeMap<String, Vec<String>> {
        let dir = format!("{}/{owner}/{repo}.git", self.repos_base);
        let output = tokio::process::Command::new("git")
            .args([
                "-C",
                &dir,
                "for-each-ref",
                "refs/tags",
                "--format=%(objectname) %(*objectname) %(refname:short)",
            ])
            .output()
            .await;
        let mut tags: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let Ok(output) = output else {
            return tags;
        };
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mut fields = line.split(' ');
            let (Some(object), Some(peeled), Some(name)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            // An annotated tag points at a tag object; `*objectname` is its commit.
            let commit = if peeled.is_empty() { object } else { peeled };
            tags.entry(commit.to_owned())
                .or_default()
                .push(name.to_owned());
        }
        tags
    }

    /// The cluster now.
    async fn cluster_now(&self) -> Option<Cluster> {
        self.cluster.as_ref()?.status().await.ok()
    }

    /// Generations of `scopes` (`project/environment`), newest first.
    async fn generations_of(&self, scopes: &[String]) -> Vec<GenerationRecord> {
        let Some(cluster) = &self.cluster else {
            return Vec::new();
        };
        cluster
            .generations(200)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|g| scopes.iter().any(|scope| scope == g.scope()))
            .collect()
    }

    /// The services the current files of `scopes` declare, read from the
    /// control plane.
    async fn services_of(&self, cluster: Option<&Cluster>, scopes: &[String]) -> Vec<ServiceDecl> {
        let (Some(client), Some(cluster)) = (&self.cluster, cluster) else {
            return Vec::new();
        };
        let mut services = Vec::new();
        for current in cluster
            .deployments()
            .iter()
            .filter(|d| in_scopes(scopes, d.project(), d.environment()))
        {
            let file = client
                .deployment(
                    current.project(),
                    current.environment(),
                    current.generation(),
                )
                .await;
            let Ok(file) = file else {
                continue;
            };
            let Ok(model) = deployment::Model::parse(&file) else {
                continue;
            };
            services.extend(model.services().map(|service| {
                ServiceDecl::new(
                    String::from(service.name()),
                    service.vm().to_string(),
                    service
                        .ports()
                        .map(|(name, port)| (String::from(name), port))
                        .collect(),
                    service.checked(),
                )
            }));
        }
        services
    }

    /// Events since `since` on `vms`.
    async fn events_of(&self, vms: &[&str], since: i64) -> Vec<ClusterEvent> {
        let Some(cluster) = &self.cluster else {
            return Vec::new();
        };
        cluster
            .events(since, 1000)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.vm().is_some_and(|vm| vms.contains(&vm)))
            .collect()
    }
}

// ── Scopes ───────────────────────────────────────────────────────────────

/// The scopes (`project/environment`) `deployments` name, without repeats,
/// newest first.
fn scopes_of(deployments: &[DeploymentView]) -> Vec<String> {
    let mut scopes: Vec<String> = Vec::new();
    for deployment in deployments {
        if !in_scopes(&scopes, deployment.project(), deployment.environment()) {
            scopes.push(format!(
                "{}/{}",
                deployment.project(),
                deployment.environment()
            ));
        }
    }
    scopes
}

/// Whether `project`/`environment` is one of `scopes`.
fn in_scopes(scopes: &[String], project: &str, environment: &str) -> bool {
    scopes
        .iter()
        .any(|scope| scope.split_once('/') == Some((project, environment)))
}

/// Whether VM key `vm` (`<id>.<environment>.<project>`) is in one of
/// `scopes`.
fn vm_in(scopes: &[String], vm: &str) -> bool {
    let mut parts = vm.rsplitn(3, '.');
    let (Some(project), Some(environment), Some(_)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    in_scopes(scopes, project, environment)
}

/// The CI run that sent `generation`: the newest record of its scope and
/// revision.
fn run_of(generation: &GenerationRecord, deployments: &[DeploymentView]) -> Option<i64> {
    deployments
        .iter()
        .find(|d| {
            generation.scope().split_once('/') == Some((d.project(), d.environment()))
                && d.revision() == generation.revision()
        })
        .map(DeploymentView::run)
}

// ── Runs ─────────────────────────────────────────────────────────────────

/// One row of the runs table.
struct RunRow {
    id: i64,
    status: String,
    ref_name: String,
    commit: String,
    short: String,
    tags: Vec<String>,
    pusher: String,
    checks: Vec<(String, u32)>,
    duration: String,
    created: String,
}

fn run_row(run: &RunSummary, tags: &BTreeMap<String, Vec<String>>) -> RunRow {
    RunRow {
        id: run.id(),
        status: run.status().to_owned(),
        ref_name: run.ref_name().to_owned(),
        commit: run.commit().to_owned(),
        short: run.short_commit().to_owned(),
        tags: tags.get(run.commit()).cloned().unwrap_or_default(),
        pusher: run.pusher().unwrap_or("–").to_owned(),
        checks: run.checks().to_vec(),
        duration: run
            .duration()
            .map_or_else(|| String::from("–"), views::span),
        created: views::when(run.created_at()),
    }
}

#[derive(Template)]
#[template(path = "delivery/runs.html")]
struct RunsTemplate {
    path: RepoPath,
    base: String,
    rows: Vec<RunRow>,
    chart: String,
}

async fn runs<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((user, project, repo)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(denied) = state.may_read(&headers, &user, &repo).await {
        return *denied;
    }
    let ci = match state.ci() {
        Ok(ci) => ci,
        Err(response) => return *response,
    };
    let viewer = Viewer::new(bearer(&headers));
    let (runs, tags, sent) = futures::join!(
        ci.runs(viewer, &user, &repo, RUNS_PAGE),
        state.tags(&user, &repo),
        ci.deployments(viewer, &user, &repo, DEPLOYMENTS_PAGE)
    );
    let runs = match runs {
        Ok(runs) => runs,
        Err(error) => return read_problem("Runs", &error),
    };
    let path = RepoPath {
        user,
        project,
        repo,
    };
    let markers: Vec<i64> = state
        .generations_of(&scopes_of(&sent.unwrap_or_default()))
        .await
        .iter()
        .map(GenerationRecord::at)
        .collect();
    let mut timeline: Vec<(i64, Option<i64>, Option<i64>)> = runs
        .iter()
        .map(|r| (r.created_at(), r.duration(), r.queued_for()))
        .collect();
    timeline.sort_by_key(|r| r.0);
    HtmlTemplate::new(RunsTemplate {
        base: path.base(),
        rows: runs.iter().map(|run| run_row(run, &tags)).collect(),
        chart: views::run_chart(&timeline, &markers).json(),
        path,
    })
    .into_response()
}

// ── Run ──────────────────────────────────────────────────────────────────

#[derive(Template)]
#[template(path = "delivery/run.html")]
struct RunTemplate {
    path: RepoPath,
    base: String,
    run: RunRow,
    queued: String,
    detail: RunDetail,
    deployment: Option<DeploymentView>,
    generation: Option<u64>,
}

async fn run<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((user, project, repo, id)): Path<(String, String, String, i64)>,
    headers: HeaderMap,
) -> Response {
    if let Err(denied) = state.may_read(&headers, &user, &repo).await {
        return *denied;
    }
    let ci = match state.ci() {
        Ok(ci) => ci,
        Err(response) => return *response,
    };
    let viewer = Viewer::new(bearer(&headers));
    let (detail, deployments, tags) = futures::join!(
        ci.run(viewer, id),
        ci.deployments(viewer, &user, &repo, DEPLOYMENTS_PAGE),
        state.tags(&user, &repo)
    );
    let detail = match detail {
        Ok(detail) => detail,
        Err(error) => return read_problem("Run", &error),
    };
    let path = RepoPath {
        user,
        project,
        repo,
    };
    let deployment = deployments
        .unwrap_or_default()
        .into_iter()
        .find(|d| d.run() == id);
    let generation = match &deployment {
        Some(sent) => state
            .generations_of(&scopes_of(std::slice::from_ref(sent)))
            .await
            .iter()
            .find(|g| g.revision() == sent.revision())
            .map(GenerationRecord::generation),
        None => None,
    };
    HtmlTemplate::new(RunTemplate {
        base: path.base(),
        run: run_row(detail.summary(), &tags),
        queued: detail
            .summary()
            .queued_for()
            .map_or_else(|| String::from("–"), views::span),
        deployment,
        generation,
        detail,
        path,
    })
    .into_response()
}

/// `/-/repos/{owner}/{repo}/runs/{id}`: the run page, for links that know
/// the repo but not its project (the console's VM page).
async fn run_by_repo<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((owner, repo, id)): Path<(String, String, i64)>,
) -> Response {
    match state.db.project_of_repository(&owner, &repo).await {
        Ok(Some(project)) => {
            axum::response::Redirect::to(&format!("/{owner}/{project}/{repo}/-/runs/{id}"))
                .into_response()
        }
        Ok(None) => problem(
            StatusCode::NOT_FOUND,
            "Not found",
            format!("No repo {owner}/{repo}."),
        ),
        Err(error) => problem(StatusCode::BAD_GATEWAY, "Repohub", error.to_string()),
    }
}

// ── Deployments ──────────────────────────────────────────────────────────

/// One VM in the "now" table.
struct VmRow {
    id: String,
    worker: String,
    status: String,
    ip: String,
    uptime: String,
    /// (service, status).
    health: Vec<(String, String)>,
    requests: u64,
    errors: u64,
}

fn vm_row(vm: &VmState) -> VmRow {
    VmRow {
        id: vm.id().to_owned(),
        worker: vm.worker().to_owned(),
        status: vm.status().to_owned(),
        ip: if vm.ip().is_empty() {
            String::from("–")
        } else {
            vm.ip().to_owned()
        },
        uptime: views::span(i64::try_from(vm.uptime()).unwrap_or(0)),
        health: vm
            .health()
            .iter()
            .map(|h| (h.service().to_owned(), h.status().to_owned()))
            .collect(),
        requests: vm.requests().iter().map(EndpointStats::requests).sum(),
        errors: vm.requests().iter().map(EndpointStats::server_errors).sum(),
    }
}

/// One row of the generations history.
struct GenerationRow {
    generation: u64,
    scope: String,
    /// The CI run that sent it, when one did.
    run: Option<i64>,
    revision: String,
    path: String,
    at: String,
}

/// One scope's current generation.
struct ActiveRow {
    project: String,
    environment: String,
    generation: u64,
    run: Option<i64>,
    revision: String,
    path: String,
}

/// One row of the events list.
struct EventRow {
    at: String,
    kind: String,
    vm: String,
    worker: String,
    detail: String,
}

fn event_row(event: &ClusterEvent) -> EventRow {
    EventRow {
        at: views::when(event.at()),
        kind: event.kind().to_owned(),
        vm: event.vm().unwrap_or("–").to_owned(),
        worker: event.worker().to_owned(),
        detail: event.detail().unwrap_or("").to_owned(),
    }
}

#[derive(Template)]
#[template(path = "delivery/deployments.html")]
struct DeploymentsTemplate {
    path: RepoPath,
    base: String,
    /// The current generation of each scope this repo deploys.
    active: Vec<ActiveRow>,
    vms: Vec<VmRow>,
    services: Vec<ServiceDecl>,
    generations: Vec<GenerationRow>,
    deployments: Vec<DeploymentView>,
    events: Vec<EventRow>,
    note: Option<String>,
}

async fn deployments<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((user, project, repo)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(denied) = state.may_read(&headers, &user, &repo).await {
        return *denied;
    }
    let path = RepoPath {
        user,
        project,
        repo,
    };
    let viewer = Viewer::new(bearer(&headers));
    let history = match &state.ci {
        Some(ci) => ci
            .deployments(viewer, &path.user, &path.repo, DEPLOYMENTS_PAGE)
            .await
            .map_err(|e| e.to_string()),
        None => Err(String::from("no CI configured")),
    };
    let sent = history.as_deref().unwrap_or_default();
    let scopes = scopes_of(sent);
    let cluster = state.cluster_now().await;
    let (generations, services) = futures::join!(
        state.generations_of(&scopes),
        state.services_of(cluster.as_ref(), &scopes)
    );
    let vms: Vec<VmRow> = cluster.as_ref().map_or_else(Vec::new, |c| {
        c.vms()
            .iter()
            .filter(|vm| vm_in(&scopes, vm.id()))
            .map(vm_row)
            .collect()
    });
    let vm_ids: Vec<&str> = vms.iter().map(|vm| vm.id.as_str()).collect();
    let events = state.events_of(&vm_ids, now() - 7 * 86_400).await;
    let note = match (&state.cluster, &history) {
        (None, _) => Some(String::from(
            "No control plane configured (control_plane_addr): only the CI's records.",
        )),
        (_, Err(error)) => Some(format!("CI: {error}")),
        _ => None,
    };
    let active = cluster.as_ref().map_or_else(Vec::new, |c| {
        c.deployments()
            .iter()
            .filter(|d| in_scopes(&scopes, d.project(), d.environment()))
            .map(|d| ActiveRow {
                project: d.project().to_owned(),
                environment: d.environment().to_owned(),
                generation: d.generation(),
                run: sent
                    .iter()
                    .find(|s| s.is_of(d.project(), d.environment()) && s.revision() == d.revision())
                    .map(DeploymentView::run),
                revision: d.revision().to_owned(),
                path: d.path().to_owned(),
            })
            .collect()
    });
    let generations = generations
        .iter()
        .map(|g| GenerationRow {
            generation: g.generation(),
            scope: g.scope().to_owned(),
            run: run_of(g, sent),
            revision: g.revision().get(..12).unwrap_or(g.revision()).to_owned(),
            path: g.path().to_owned(),
            at: views::when(g.at()),
        })
        .collect();
    let events = events.iter().rev().take(50).map(event_row).collect();
    HtmlTemplate::new(DeploymentsTemplate {
        base: path.base(),
        active,
        vms,
        services,
        generations,
        deployments: history.unwrap_or_default(),
        events,
        note,
        path,
    })
    .into_response()
}

// ── Service ──────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ServiceQuery {
    #[serde(default)]
    hours: Option<i64>,
    /// Every unit's log lines, not only the service's.
    #[serde(default)]
    all: Option<bool>,
}

/// One log line.
struct LogRow {
    at: String,
    unit: String,
    message: String,
    /// err for priority ≤ 3, dim for debug.
    tone: &'static str,
}

#[derive(Template)]
#[template(path = "delivery/service.html")]
struct ServiceTemplate {
    path: RepoPath,
    base: String,
    service: ServiceDecl,
    vm: Option<VmRow>,
    health: Vec<(String, String, u32, String, String)>,
    hours: i64,
    panels: Panels,
    all: bool,
}

/// A service page's charts (JSON for `charts.js`) and log lines.
struct Panels {
    cpu: String,
    memory: String,
    network: String,
    requests: String,
    latency: String,
    logs: Vec<LogRow>,
    logs_note: Option<String>,
}

impl Panels {
    /// Without a running VM: empty charts and a note.
    fn empty() -> Self {
        let empty = views::empty_chart();
        Self {
            cpu: empty.clone(),
            memory: empty.clone(),
            network: empty.clone(),
            requests: empty.clone(),
            latency: empty,
            logs: Vec::new(),
            logs_note: Some(String::from(
                "The VM isn't running here now (or no control plane is configured).",
            )),
        }
    }
}

/// The VM's charts since `since` and `service`'s log lines (every unit's
/// with `all`).
async fn panels(
    cluster: &ClusterClient,
    vm: &VmState,
    service: &str,
    since: i64,
    markers: &[i64],
    all: bool,
) -> Panels {
    let (series, served, page) = futures::join!(
        cluster.vm_series(vm.worker(), vm.id(), since),
        cluster.request_series(vm.worker(), vm.id(), since),
        cluster.logs(vm.worker(), vm.id(), 0, LOG_LINES)
    );
    let (cpu, memory, network) = views::vm_charts(&series.unwrap_or_default(), markers);
    let (requests, latency) = views::request_charts(&served.unwrap_or_default(), markers);
    let (logs, logs_note) = match page {
        Ok(page) => {
            let mut logs: Vec<LogRow> = page
                .lines()
                .iter()
                .rev()
                .filter(|line| all || belongs(line.unit(), line.message(), service))
                .take(300)
                .map(|line| LogRow {
                    at: chrono::DateTime::from_timestamp_micros(line.at_us())
                        .map_or_else(String::new, |t| t.format("%m-%d %H:%M:%S").to_string()),
                    unit: line.unit().to_owned(),
                    message: line.message().to_owned(),
                    tone: match line.priority() {
                        0..=3 => "err",
                        7 => "dim",
                        _ => "",
                    },
                })
                .collect();
            logs.reverse();
            let note = page
                .dropped()
                .then(|| String::from("Older lines were dropped by the worker (guest_log_bytes)."));
            (logs, note)
        }
        Err(error) => (Vec::new(), Some(format!("Logs: {error}"))),
    };
    Panels {
        cpu: cpu.json(),
        memory: memory.json(),
        network: network.json(),
        requests: requests.json(),
        latency: latency.json(),
        logs,
        logs_note,
    }
}

/// `service`'s health check results on `vm`: (status, checked, failures,
/// output, service).
fn health_rows(vm: Option<&VmState>, service: &str) -> Vec<(String, String, u32, String, String)> {
    vm.map_or_else(Vec::new, |vm| {
        vm.health()
            .iter()
            .filter(|h| h.service() == service)
            .map(|h| {
                (
                    h.status().to_owned(),
                    views::when(h.checked_at()),
                    h.failures(),
                    h.output().to_owned(),
                    h.service().to_owned(),
                )
            })
            .collect()
    })
}

/// Whether a journal line belongs to `service`: its unit, its health check,
/// or the ready-made unit it runs as.
fn belongs(unit: &str, message: &str, service: &str) -> bool {
    unit.strip_prefix("pcr-")
        .and_then(|rest| rest.strip_suffix(".service"))
        .is_some_and(|name| name == service || name == format!("health-{service}"))
        || (unit == "procurator-health" && message.starts_with(&format!("health {service} ")))
}

async fn service<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((user, project, repo, name)): Path<(String, String, String, String)>,
    Query(query): Query<ServiceQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(denied) = state.may_read(&headers, &user, &repo).await {
        return *denied;
    }
    let ci = match state.ci() {
        Ok(ci) => ci,
        Err(response) => return *response,
    };
    let viewer = Viewer::new(bearer(&headers));
    let scopes = match ci.deployments(viewer, &user, &repo, DEPLOYMENTS_PAGE).await {
        Ok(sent) if !sent.is_empty() => scopes_of(&sent),
        Ok(_) => {
            return problem(
                StatusCode::NOT_FOUND,
                "Service",
                String::from("Nothing deployed yet."),
            );
        }
        Err(error) => return read_problem("Service", &error),
    };
    let cluster = state.cluster_now().await;
    let Some(service) = state
        .services_of(cluster.as_ref(), &scopes)
        .await
        .into_iter()
        .find(|s| s.name() == name)
    else {
        return problem(
            StatusCode::NOT_FOUND,
            "Service",
            format!("No current deployment declares a service {name}."),
        );
    };
    let path = RepoPath {
        user,
        project,
        repo,
    };
    let hours = query.hours.unwrap_or(DEFAULT_HOURS).clamp(1, 24 * 90);
    let since = now() - hours * 3600;
    let all = query.all.unwrap_or(false);
    let vm = cluster
        .as_ref()
        .and_then(|c| c.vms().iter().find(|vm| vm.id() == service.vm()).cloned());
    let markers: Vec<i64> = state
        .generations_of(&scopes)
        .await
        .iter()
        .map(GenerationRecord::at)
        .filter(|at| *at >= since)
        .collect();
    let panels = match (&vm, &state.cluster) {
        (Some(vm), Some(cluster)) => {
            panels(cluster, vm, service.name(), since, &markers, all).await
        }
        _ => Panels::empty(),
    };
    HtmlTemplate::new(ServiceTemplate {
        base: path.base(),
        health: health_rows(vm.as_ref(), service.name()),
        vm: vm.as_ref().map(vm_row),
        service,
        hours,
        panels,
        all,
        path,
    })
    .into_response()
}

// ── Cache ────────────────────────────────────────────────────────────────

/// One cache the repo's runs pushed to, with its counts.
struct CacheBlock {
    name: String,
    resolution: String,
    hits: u64,
    misses: u64,
    hit_rate: String,
    uploads: u64,
    upload_bytes: String,
    chart: String,
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "delivery/cache.html")]
struct CacheTemplate {
    path: RepoPath,
    base: String,
    hours: i64,
    caches: Vec<CacheBlock>,
    /// (run, kind, cache, paths, error).
    pushes: Vec<(i64, String, String, u64, String)>,
    note: Option<String>,
}

#[derive(Deserialize)]
struct RangeQuery {
    #[serde(default)]
    hours: Option<i64>,
}

#[allow(clippy::cast_precision_loss)]
fn cache_block(name: String, answer: Result<(i64, Vec<CachePoint>), ReadError>) -> CacheBlock {
    match answer {
        Ok((resolution, points)) => {
            let hits: u64 = points.iter().map(CachePoint::hits).sum();
            let misses: u64 = points.iter().map(CachePoint::misses).sum();
            CacheBlock {
                name,
                resolution: if resolution == 0 {
                    String::from("no history kept")
                } else {
                    views::span(resolution)
                },
                hits,
                misses,
                hit_rate: views::percent(
                    (hits + misses > 0).then(|| hits as f64 / (hits + misses) as f64),
                ),
                uploads: points.iter().map(CachePoint::uploads).sum(),
                upload_bytes: views::bytes(points.iter().map(CachePoint::upload_bytes).sum()),
                chart: views::cache_chart(&points).json(),
                error: None,
            }
        }
        Err(error) => CacheBlock {
            name,
            resolution: String::new(),
            hits: 0,
            misses: 0,
            hit_rate: String::from("–"),
            uploads: 0,
            upload_bytes: String::from("–"),
            chart: String::new(),
            error: Some(error.to_string()),
        },
    }
}

async fn cache<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((user, project, repo)): Path<(String, String, String)>,
    Query(query): Query<RangeQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(denied) = state.may_read(&headers, &user, &repo).await {
        return *denied;
    }
    let ci = match state.ci() {
        Ok(ci) => ci,
        Err(response) => return *response,
    };
    let viewer = Viewer::new(bearer(&headers));
    let hours = query.hours.unwrap_or(24).clamp(1, 24 * 90);
    // The caches the newest runs pushed to.
    let runs = ci.runs(viewer, &user, &repo, 10).await.unwrap_or_default();
    let mut pushes = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for run in &runs {
        if let Ok(detail) = ci.run(viewer, run.id()).await {
            for push in detail.pushes() {
                if !names.iter().any(|n| n == push.cache()) {
                    names.push(push.cache().to_owned());
                }
                pushes.push((
                    run.id(),
                    push.kind().to_owned(),
                    push.cache().to_owned(),
                    push.paths(),
                    push.error().unwrap_or("").to_owned(),
                ));
            }
        }
    }
    let mut caches = Vec::new();
    let note = match &state.cache {
        Some(reader) => {
            for name in names {
                let answer = reader.stats(&name, now() - hours * 3600).await;
                caches.push(cache_block(name, answer));
            }
            None
        }
        None => Some(String::from(
            "Repohub has no cache to read (cache_url in its config, or the monolith).",
        )),
    };
    let path = RepoPath {
        user,
        project,
        repo,
    };
    HtmlTemplate::new(CacheTemplate {
        base: path.base(),
        hours,
        caches,
        pushes,
        note,
        path,
    })
    .into_response()
}

// ── Project: service map and insights ────────────────────────────────────

/// A project's repos the viewer may read, as `RepoPath`s.
async fn readable_repos<C: CiReads, K: CacheReads>(
    state: &DeliveryState<C, K>,
    headers: &HeaderMap,
    user: &str,
    project: &str,
) -> Result<Vec<RepoPath>, Box<Response>> {
    let owner = state
        .db
        .get_user_by_username(user)
        .await
        .map_err(|_| denied(StatusCode::NOT_FOUND, "Project", format!("No user {user}.")))?;
    let found = state
        .db
        .get_project(owner.id(), project)
        .await
        .map_err(|_| {
            denied(
                StatusCode::NOT_FOUND,
                "Project",
                format!("No project {project}."),
            )
        })?;
    let repos = state
        .db
        .list_repositories_by_project(found.id())
        .await
        .map_err(|e| denied(StatusCode::BAD_GATEWAY, "Project", e.to_string()))?;
    let mut readable = Vec::new();
    for repo in repos {
        if state.may_read(headers, user, repo.name()).await.is_ok() {
            readable.push(RepoPath {
                user: user.to_owned(),
                project: project.to_owned(),
                repo: repo.name().to_owned(),
            });
        }
    }
    Ok(readable)
}

#[derive(Template)]
#[template(path = "delivery/map.html")]
struct MapTemplate {
    user: String,
    project: String,
    nodes: Vec<MapNode>,
    edges: Vec<String>,
    width: i32,
    height: i32,
    /// (repo, why it has no services on the map).
    missing: Vec<(String, String)>,
}

/// The tone and word for a service on `vm` right now.
fn service_state(vm: Option<&VmState>, service: &str, checked: bool) -> (&'static str, String) {
    let Some(vm) = vm else {
        return ("idle", String::from("not running"));
    };
    let health = vm.health().iter().find(|h| h.service() == service);
    match (vm.status(), health) {
        ("pending", _) => ("pend", String::from("pending")),
        ("failed", _) => ("bad", String::from("vm failed")),
        (_, Some(h)) if h.status() == "failing" => ("bad", String::from("failing")),
        (_, Some(h)) if h.status() == "retrying" => ("pend", String::from("retrying")),
        (_, Some(_)) => ("ok", String::from("healthy")),
        (_, None) if checked => ("pend", String::from("not checked yet")),
        _ => ("ok", String::from(vm.status())),
    }
}

async fn map<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((user, project)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let repos = match readable_repos(&state, &headers, &user, &project).await {
        Ok(repos) => repos,
        Err(response) => return *response,
    };
    let viewer = Viewer::new(bearer(&headers));
    let cluster = match &state.cluster {
        Some(client) => client.status().await.ok(),
        None => None,
    };
    let mut declared: Vec<(String, Vec<ServiceDecl>)> = Vec::new();
    let mut missing = Vec::new();
    for repo in &repos {
        let latest = match &state.ci {
            Some(ci) => ci.deployments(viewer, &repo.user, &repo.repo, 1).await,
            None => Err(ReadError::Unavailable(String::from("no CI configured"))),
        };
        match latest {
            Ok(sent) if sent.is_empty() => {
                missing.push((repo.repo.clone(), String::from("nothing deployed")));
            }
            Ok(sent) => {
                let services = state.services_of(cluster.as_ref(), &scopes_of(&sent)).await;
                if services.is_empty() {
                    missing.push((
                        repo.repo.clone(),
                        String::from("its deployment is not current on the control plane"),
                    ));
                } else {
                    declared.push((repo.full(), services));
                }
            }
            Err(error) => missing.push((repo.repo.clone(), error.to_string())),
        }
    }
    let mut placed = Vec::new();
    for (full, services) in &declared {
        for service in services {
            let vm = cluster
                .as_ref()
                .and_then(|c| c.vms().iter().find(|vm| vm.id() == service.vm()));
            let (tone, word) = service_state(vm, service.name(), service.checked());
            let placement = vm.map_or_else(
                || format!("{} (not reported)", service.vm()),
                |vm| format!("{} @ {}", vm.id(), vm.worker()),
            );
            placed.push(Placed::new(service, full, placement, tone, word));
        }
    }
    // Why no lines: deployment files declare no dependencies between
    // services; the atlas draws the network instead.
    let (nodes, edges, width, height) = views::layout(&placed, &[]);
    HtmlTemplate::new(MapTemplate {
        user,
        project,
        nodes,
        edges: edges.iter().map(MapEdge::path).collect(),
        width,
        height,
        missing,
    })
    .into_response()
}

/// Insights' view of `runs` since `since`.
fn run_timings(runs: &[RunSummary], since: i64) -> Vec<RunTiming> {
    let count = |run: &RunSummary, status: &str| {
        run.checks()
            .iter()
            .filter(|(s, _)| s == status)
            .map(|(_, n)| *n)
            .sum::<u32>()
    };
    runs.iter()
        .filter(|r| r.created_at() >= since)
        .map(|r| {
            RunTiming::new(
                r.created_at(),
                r.started_at(),
                r.finished_at(),
                r.status() == "passed",
                count(r, "cached"),
                count(r, "passed") + count(r, "failed"),
            )
        })
        .collect()
}

impl<C: CiReads, K: CacheReads> DeliveryState<C, K> {
    /// Each of `vms`' request counters since `since`, and how many of them
    /// are still pending.
    async fn request_samples(
        &self,
        vms: &[&str],
        since: i64,
    ) -> (Vec<(String, Vec<RequestSample>)>, u32) {
        let Some(client) = &self.cluster else {
            return (Vec::new(), 0);
        };
        let Ok(cluster) = client.status().await else {
            return (Vec::new(), 0);
        };
        let mut requests = Vec::new();
        let mut pending = 0;
        for vm in cluster.vms().iter().filter(|vm| vms.contains(&vm.id())) {
            if vm.status() == "pending" {
                pending += 1;
            }
            let series = client
                .request_series(vm.worker(), vm.id(), since)
                .await
                .unwrap_or_default();
            requests.push((
                vm.id().to_owned(),
                series
                    .iter()
                    .map(|p| RequestSample::new(p.at(), p.requests(), p.server_errors()))
                    .collect(),
            ));
        }
        (requests, pending)
    }
}

/// One line of the insights table.
struct Metric {
    group: &'static str,
    name: &'static str,
    value: String,
    note: String,
}

#[derive(Template)]
#[template(path = "delivery/insights.html")]
struct InsightsTemplate {
    user: String,
    project: String,
    metrics: Vec<Metric>,
    chart: String,
    note: Option<String>,
}

fn metrics(insights: &Insights) -> Vec<Metric> {
    let duration = |value: Option<i64>| value.map_or_else(|| String::from("–"), views::span);
    vec![
        Metric {
            group: "Delivery",
            name: "Deployment frequency",
            value: format!("{:.1} / week", insights.deploys_per_week()),
            note: String::from("last 28 days"),
        },
        Metric {
            group: "Delivery",
            name: "Lead time to deploy",
            value: duration(insights.lead_time_to_deploy()),
            note: String::from("median, push → generation published"),
        },
        Metric {
            group: "Delivery",
            name: "Lead time to running",
            value: duration(insights.lead_time_to_running()),
            note: String::from("median, push → VM running"),
        },
        Metric {
            group: "Delivery",
            name: "Change failure rate",
            value: views::percent(insights.change_failure_rate()),
            note: format!(
                "{} of {} deploys",
                insights.failed_deploys(),
                insights.deploys()
            ),
        },
        Metric {
            group: "Delivery",
            name: "Time to restore",
            value: duration(insights.time_to_restore()),
            note: format!("median; {} not restored yet", insights.open_failures()),
        },
        Metric {
            group: "CI",
            name: "Run success rate",
            value: views::percent(insights.run_success_rate()),
            note: String::from("finished runs"),
        },
        Metric {
            group: "CI",
            name: "Run duration",
            value: duration(insights.median_run()),
            note: String::from("median"),
        },
        Metric {
            group: "CI",
            name: "Queue wait",
            value: duration(insights.median_queue()),
            note: String::from("median, push → start"),
        },
        Metric {
            group: "CI",
            name: "Cached checks",
            value: views::percent(insights.cached_ratio()),
            note: String::from("taken from the cache, not built"),
        },
        Metric {
            group: "Runtime",
            name: "VM failures",
            value: insights.vm_failures().to_string(),
            note: if insights.crash_looping().is_empty() {
                String::from("no crash loops")
            } else {
                format!("crash looping: {}", insights.crash_looping().join(", "))
            },
        },
    ]
}

async fn insights<C: CiReads, K: CacheReads>(
    State(state): State<Arc<DeliveryState<C, K>>>,
    Path((user, project)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let repos = match readable_repos(&state, &headers, &user, &project).await {
        Ok(repos) => repos,
        Err(response) => return *response,
    };
    let Some(config) = state.insights else {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "Insights",
            String::from(
                "Set [insights] in repohub's config: missing_grace_secs, failure_window_secs, error_rate_threshold.",
            ),
        );
    };
    let ci = match state.ci() {
        Ok(ci) => ci,
        Err(response) => return *response,
    };
    let viewer = Viewer::new(bearer(&headers));
    let now = now();
    let since = now - INSIGHTS_DAYS * 86_400;
    let mut runs: Vec<RunSummary> = Vec::new();
    let mut deploys = Vec::new();
    let mut vms: Vec<String> = Vec::new();
    let cluster = state.cluster_now().await;
    for repo in &repos {
        runs.extend(
            ci.runs(viewer, &repo.user, &repo.repo, 100)
                .await
                .unwrap_or_default(),
        );
        let sent = ci
            .deployments(viewer, &repo.user, &repo.repo, DEPLOYMENTS_PAGE)
            .await
            .unwrap_or_default();
        let scopes = scopes_of(&sent);
        for generation in state.generations_of(&scopes).await {
            if let Some(run) = run_of(&generation, &sent) {
                deploys.push(Deploy::new(
                    generation.at(),
                    run,
                    generation.revision().to_owned(),
                ));
            }
        }
        if let Some(cluster) = &cluster {
            vms.extend(
                cluster
                    .vms()
                    .iter()
                    .filter(|vm| vm_in(&scopes, vm.id()))
                    .map(|vm| vm.id().to_owned()),
            );
        }
    }
    let vm_refs: Vec<&str> = vms.iter().map(String::as_str).collect();
    let incidents: Vec<Incident> = state
        .events_of(&vm_refs, since)
        .await
        .iter()
        .map(|e| Incident::new(e.at(), e.kind().to_owned(), e.vm().unwrap_or("").to_owned()))
        .collect();
    let (requests, pending) = state.request_samples(&vm_refs, since).await;
    let timings = run_timings(&runs, since);
    let pushed = runs.iter().map(|r| (r.id(), r.created_at())).collect();
    let markers: Vec<i64> = deploys.iter().map(|d: &Deploy| d.at()).collect();
    let input = InsightsInput::new(now)
        .with_deploys(deploys)
        .with_incidents(incidents)
        .with_requests(requests)
        .with_pushes(pushed)
        .with_runs(timings)
        .with_pending(pending);
    let computed = Insights::compute(&input, &config);
    let mut timeline: Vec<(i64, Option<i64>, Option<i64>)> = runs
        .iter()
        .filter(|r| r.created_at() >= since)
        .map(|r| (r.created_at(), r.duration(), r.queued_for()))
        .collect();
    timeline.sort_by_key(|r| r.0);
    HtmlTemplate::new(InsightsTemplate {
        user,
        project,
        metrics: metrics(&computed),
        chart: views::run_chart(&timeline, &markers).json(),
        note: state.cluster.is_none().then(|| {
            String::from("No control plane configured: deploy and runtime numbers are empty.")
        }),
    })
    .into_response()
}
