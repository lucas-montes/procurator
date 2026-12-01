use std::borrow::Cow;

use askama::Template;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};

use crate::{
    adapters::shared::{database::Database, views::HtmlTemplate},
    config::Config,
    domain::{Project, Repository, User},
    services::RepositoryService,
};
use repo_outils::nix::FlakeMetadata;

use super::dto::{
    CreateProjectRequest, CreateRepositoryRequest, CreateUserRequest, SaveConfigurationRequest,
};

#[derive(Clone)]
pub struct GithubAppState {
    db: Database,
    repo_service: RepositoryService,
}

impl GithubAppState {
    #[must_use]
    pub fn new(db: Database, config: &Config) -> Self {
        Self {
            db,
            repo_service: RepositoryService::new(config),
        }
    }
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    users: Vec<User>,
}

#[derive(Template)]
#[template(path = "user.html")]
struct UserTemplate {
    user: User,
    projects: Vec<Project>,
}

#[derive(Template)]
#[template(path = "project.html")]
struct ProjectTemplate {
    username: String,
    project: Project,
    repositories: Vec<Repository>,
}

#[derive(Template)]
#[template(path = "repository.html")]
struct RepositoryTemplate {
    username: String,
    project_name: String,
    repo: Repository,
}

#[derive(Template)]
#[template(path = "not_implemented.html")]
struct NotImplementedTemplate {
    feature: &'static str,
    description: Cow<'static, str>,
    back_url: Cow<'static, str>,
}

#[derive(Template)]
#[template(path = "flake.html")]
struct FlakeTemplate {
    username: String,
    project_name: String,
    repo_name: String,
    flake_metadata: Option<FlakeMetadata>,
}

#[derive(Template)]
#[template(path = "configuration_v2.html")]
struct ConfigurationTemplate {
    username: String,
    project_name: String,
    repositories: Vec<Repository>,
    repositories_json: String,
}

#[derive(Template)]
#[template(path = "agents.html")]
struct AgentsTemplate<'a> {
    username: String,
    project_name: &'a str,
    agents: Vec<AgentView>,
    runs: Vec<RunView>,
}

#[derive(Template)]
#[template(path = "documentation.html")]
struct DocumentationTemplate<'a> {
    username: String,
    project_name: &'a str,
    sources: Vec<DocSourceView>,
    documents: Vec<DocumentView>,
}

#[derive(Template)]
#[template(path = "stats.html")]
struct StatsTemplate<'a> {
    username: String,
    project_name: &'a str,
    kpis: Vec<KpiView>,
    build_series: Vec<ChartPoint>,
    failure_series: Vec<ChartPoint>,
    recent_runs: Vec<RunView>,
    monitors: Vec<MonitorView>,
    monitor_options: Vec<MonitorOptionView>,
}

#[derive(Template)]
#[template(path = "milestones.html")]
struct MilestonesTemplate<'a> {
    username: String,
    project_name: &'a str,
    milestones: Vec<MilestoneView>,
}

#[derive(Clone)]
struct AgentView {
    name: &'static str,
    status: &'static str,
    description: &'static str,
    last_run: &'static str,
    next_run: &'static str,
}

#[derive(Clone)]
struct RunView {
    name: &'static str,
    status: &'static str,
    duration: &'static str,
    started_at: &'static str,
}

#[derive(Clone)]
struct DocSourceView {
    name: &'static str,
    location: &'static str,
    updated_at: &'static str,
    status: &'static str,
}

#[derive(Clone)]
struct DocumentView {
    title: &'static str,
    repo: &'static str,
    updated_at: &'static str,
    status: &'static str,
}

#[derive(Clone)]
struct KpiView {
    label: &'static str,
    value: &'static str,
}

#[derive(Clone)]
struct ChartPoint {
    label: &'static str,
    value: u32,
    width_pct: u8,
}

#[derive(Clone)]
struct MonitorView {
    name: &'static str,
    target: &'static str,
    status: &'static str,
    latency_ms: u32,
    uptime: &'static str,
    last_check: &'static str,
    ssl_expires: &'static str,
    regions: &'static str,
    alerting: &'static str,
}

#[derive(Clone)]
struct MonitorOptionView {
    name: &'static str,
    description: &'static str,
}

#[derive(Clone)]
struct MilestoneView {
    title: &'static str,
    due_date: &'static str,
    status: &'static str,
    progress: u8,
    description: &'static str,
}

async fn index(State(state): State<GithubAppState>) -> impl IntoResponse {
    match state.db.list_users().await {
        Ok(users) => {
            let users: Vec<User> = users.into_iter().map(User::from).collect();
            HtmlTemplate::new(IndexTemplate { users }).into_response()
        }
        Err(e) => {
            tracing::error!("Failed to list users: {}", e);
            HtmlTemplate::new(NotImplementedTemplate {
                feature: "Error",
                description: format!("Failed to list users: {e}").into(),
                back_url: "/".into(),
            })
            .into_response()
        }
    }
}

async fn create_user(
    State(state): State<GithubAppState>,
    Json(req): Json<CreateUserRequest>,
) -> impl IntoResponse {
    match state.db.create_user(req.username(), req.email()).await {
        Ok(id) => {
            tracing::info!(user_id = id, username = req.username(), "User created");
            (StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response()
        }
        Err(e) => {
            tracing::error!("Failed to create user: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to create user: {e}"),
            )
                .into_response()
        }
    }
}

async fn user(
    State(state): State<GithubAppState>,
    Path(username): Path<String>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => User::from(user),
        Err(e) => {
            tracing::error!("Failed to get user '{}': {}", username, e);
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    match state.db.list_projects_by_owner(user.id()).await {
        Ok(projects) => {
            let projects: Vec<Project> = projects.into_iter().map(Project::from).collect();
            HtmlTemplate::new(UserTemplate { user, projects }).into_response()
        }
        Err(e) => {
            tracing::error!("Failed to list projects for user '{}': {}", username, e);
            HtmlTemplate::new(NotImplementedTemplate {
                feature: "Error",
                description: format!("Failed to list projects: {e}").into(),
                back_url: "/".into(),
            })
            .into_response()
        }
    }
}

async fn create_project(
    State(state): State<GithubAppState>,
    Path(username): Path<String>,
    Json(req): Json<CreateProjectRequest>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(e) => {
            return (StatusCode::NOT_FOUND, format!("User not found: {e}")).into_response();
        }
    };

    match state
        .db
        .create_project(req.name(), user.id(), req.description())
        .await
    {
        Ok(id) => {
            tracing::info!(
                project_id = id,
                owner = username,
                project_name = req.name(),
                "Project created"
            );
            (StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response()
        }
        Err(e) => {
            tracing::error!("Failed to create project: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to create project: {e}"),
            )
                .into_response()
        }
    }
}

async fn project(
    State(state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(error) => {
            tracing::error!(username, project_name, %error, "Failed to get user");
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => Project::from(project),
        Err(error) => {
            tracing::error!(username, project_name, %error, "Failed to get project");
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "Project Not Found",
                description: format!("Project '{project_name}' not found").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response();
        }
    };

    match state.db.list_repositories_by_project(project.id()).await {
        Ok(repos) => {
            let repositories: Vec<Repository> = repos.into_iter().map(Repository::from).collect();
            HtmlTemplate::new(ProjectTemplate {
                username,
                project,
                repositories,
            })
            .into_response()
        }
        Err(error) => {
            tracing::error!(username, project_name, %error, "Failed to list repositories");
            HtmlTemplate::new(NotImplementedTemplate {
                feature: "Error",
                description: format!("Failed to list repositories: {error}").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response()
        }
    }
}

async fn create_repository(
    State(state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
    Json(req): Json<CreateRepositoryRequest>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(e) => {
            return (StatusCode::NOT_FOUND, format!("User not found: {e}")).into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => project,
        Err(e) => {
            return (StatusCode::NOT_FOUND, format!("Project not found: {e}")).into_response();
        }
    };

    let git_url =
        match state
            .repo_service
            .create_or_clone_repository(&username, req.name(), req.git_url())
        {
            Ok(url) => url,
            Err(e) => {
                tracing::error!(error = ?e, "Failed to create/clone repository");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Failed to create repository: {e}"),
                )
                    .into_response();
            }
        };

    match state
        .db
        .create_repository(project.id(), req.name(), &git_url)
        .await
    {
        Ok(id) => {
            tracing::info!(
                repo_id = id,
                project = project_name,
                repo_name = req.name(),
                "Repository created"
            );
            (StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response()
        }
        Err(e) => {
            tracing::error!("Failed to create repository: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to create repository: {e}"),
            )
                .into_response()
        }
    }
}

async fn configuration(
    State(state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => project,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "Project Not Found",
                description: format!("Project '{project_name}' not found").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response();
        }
    };

    let repositories = match state.db.list_repositories_by_project(project.id()).await {
        Ok(repos) => repos.into_iter().map(Repository::from).collect::<Vec<_>>(),
        Err(_error) => Vec::new(),
    };

    let repositories_json =
        serde_json::to_string(&repositories).unwrap_or_else(|_| "[]".to_string());

    HtmlTemplate::new(ConfigurationTemplate {
        username,
        project_name,
        repositories,
        repositories_json,
    })
    .into_response()
}

async fn save_configuration(
    State(_state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
    Json(req): Json<SaveConfigurationRequest>,
) -> impl IntoResponse {
    tracing::info!(
        username = username,
        project = project_name,
        "Saving project configuration"
    );

    tracing::debug!(config = ?req.configuration(), "Received configuration");

    (StatusCode::OK, Json(serde_json::json!({ "success": true }))).into_response()
}

async fn testing(
    State(_state): State<GithubAppState>,
    Path((username, project)): Path<(String, String)>,
) -> impl IntoResponse {
    HtmlTemplate::new(NotImplementedTemplate {
		feature: "E2E Testing & Monitoring",
		description: "Define and run end-to-end tests across all services in this project. Monitor performance, measure service health, and validate integration points.".into(),
		back_url: format!("/{username}/{project}").into(),
	})
}

async fn agents(
    State(state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => project,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "Project Not Found",
                description: format!("Project '{project_name}' not found").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response();
        }
    };

    let agents = vec![
        AgentView {
            name: "Build Orchestrator",
            status: "Healthy",
            description: "Schedules CI builds and fan-out jobs",
            last_run: "5 min ago",
            next_run: "Every 10 min",
        },
        AgentView {
            name: "Dependency Watcher",
            status: "Paused",
            description: "Tracks upstream updates across repos",
            last_run: "Yesterday",
            next_run: "Manual",
        },
        AgentView {
            name: "Release Assistant",
            status: "Healthy",
            description: "Prepares release notes and changelog",
            last_run: "2 hours ago",
            next_run: "Daily",
        },
    ];

    let runs = vec![
        RunView {
            name: "Build Orchestrator",
            status: "Success",
            duration: "2m 14s",
            started_at: "2026-05-05 09:12",
        },
        RunView {
            name: "Release Assistant",
            status: "Success",
            duration: "54s",
            started_at: "2026-05-05 07:02",
        },
        RunView {
            name: "Dependency Watcher",
            status: "Skipped",
            duration: "--",
            started_at: "2026-05-04 20:20",
        },
    ];

    HtmlTemplate::new(AgentsTemplate {
        username,
        project_name: project.name(),
        agents,
        runs,
    })
    .into_response()
}

async fn documentation(
    State(state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => project,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "Project Not Found",
                description: format!("Project '{project_name}' not found").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response();
        }
    };

    let sources = vec![
        DocSourceView {
            name: "Main Docs",
            location: "repo/docs",
            updated_at: "2026-05-05",
            status: "Healthy",
        },
        DocSourceView {
            name: "API Reference",
            location: "repo/openapi",
            updated_at: "2026-05-04",
            status: "Syncing",
        },
        DocSourceView {
            name: "Runbooks",
            location: "repo/runbooks",
            updated_at: "2026-05-01",
            status: "Healthy",
        },
    ];

    let documents = vec![
        DocumentView {
            title: "Architecture Overview",
            repo: "core-services",
            updated_at: "2026-05-05",
            status: "Published",
        },
        DocumentView {
            title: "CI Workflow",
            repo: "ci-pipelines",
            updated_at: "2026-05-04",
            status: "Draft",
        },
        DocumentView {
            title: "Ops Runbook",
            repo: "runbooks",
            updated_at: "2026-05-01",
            status: "Published",
        },
    ];

    HtmlTemplate::new(DocumentationTemplate {
        username,
        project_name: project.name(),
        sources,
        documents,
    })
    .into_response()
}

#[allow(
    clippy::too_many_lines,
    reason = "the page's placeholder content, inline"
)]
async fn stats(
    State(state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => project,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "Project Not Found",
                description: format!("Project '{project_name}' not found").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response();
        }
    };

    let kpis = vec![
        KpiView {
            label: "Build Success",
            value: "93%",
        },
        KpiView {
            label: "Avg Build Time",
            value: "6m 42s",
        },
        KpiView {
            label: "Queued Jobs",
            value: "4",
        },
        KpiView {
            label: "Active Repos",
            value: "12",
        },
    ];

    let build_series = vec![
        ChartPoint {
            label: "Mon",
            value: 12,
            width_pct: 55,
        },
        ChartPoint {
            label: "Tue",
            value: 18,
            width_pct: 85,
        },
        ChartPoint {
            label: "Wed",
            value: 15,
            width_pct: 70,
        },
        ChartPoint {
            label: "Thu",
            value: 21,
            width_pct: 100,
        },
        ChartPoint {
            label: "Fri",
            value: 16,
            width_pct: 75,
        },
    ];

    let failure_series = vec![
        ChartPoint {
            label: "Infra",
            value: 4,
            width_pct: 60,
        },
        ChartPoint {
            label: "Tests",
            value: 2,
            width_pct: 30,
        },
        ChartPoint {
            label: "Deps",
            value: 1,
            width_pct: 15,
        },
        ChartPoint {
            label: "Timeout",
            value: 3,
            width_pct: 45,
        },
    ];

    let recent_runs = vec![
        RunView {
            name: "backend-service",
            status: "Success",
            duration: "5m 02s",
            started_at: "2026-05-05 08:50",
        },
        RunView {
            name: "worker",
            status: "Failed",
            duration: "7m 45s",
            started_at: "2026-05-05 07:30",
        },
        RunView {
            name: "frontend",
            status: "Success",
            duration: "4m 18s",
            started_at: "2026-05-05 07:05",
        },
    ];

    let monitors = vec![
        MonitorView {
            name: "Public API",
            target: "https://api.repohub.local/health",
            status: "Up",
            latency_ms: 182,
            uptime: "99.98%",
            last_check: "45s ago",
            ssl_expires: "89 days",
            regions: "6 regions",
            alerting: "Slack + Email",
        },
        MonitorView {
            name: "Docs Site",
            target: "https://docs.repohub.local",
            status: "Degraded",
            latency_ms: 840,
            uptime: "99.62%",
            last_check: "2m ago",
            ssl_expires: "41 days",
            regions: "4 regions",
            alerting: "PagerDuty",
        },
        MonitorView {
            name: "Internal CI",
            target: "https://ci.repohub.local/",
            status: "Down",
            latency_ms: 0,
            uptime: "98.01%",
            last_check: "now",
            ssl_expires: "15 days",
            regions: "3 regions",
            alerting: "Slack",
        },
    ];

    let monitor_options = vec![
        MonitorOptionView {
            name: "HTTP/HTTPS Checks",
            description: "Status code, response time, and content validation",
        },
        MonitorOptionView {
            name: "SSL Monitoring",
            description: "Certificate expiry and chain validation alerts",
        },
        MonitorOptionView {
            name: "Multi-Region Probes",
            description: "Run checks from multiple regions for latency insights",
        },
        MonitorOptionView {
            name: "Alerting Policies",
            description: "Slack, email, PagerDuty, and webhook notifications",
        },
        MonitorOptionView {
            name: "Status Pages",
            description: "Public or private status visibility for stakeholders",
        },
        MonitorOptionView {
            name: "Latency & Uptime SLOs",
            description: "Targets and historical uptime reporting",
        },
    ];

    HtmlTemplate::new(StatsTemplate {
        username,
        project_name: project.name(),
        kpis,
        build_series,
        failure_series,
        recent_runs,
        monitors,
        monitor_options,
    })
    .into_response()
}

async fn milestones(
    State(state): State<GithubAppState>,
    Path((username, project_name)): Path<(String, String)>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => project,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "Project Not Found",
                description: format!("Project '{project_name}' not found").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response();
        }
    };

    let milestones = vec![
        MilestoneView {
            title: "CI Stabilization",
            due_date: "2026-05-18",
            status: "In Progress",
            progress: 65,
            description: "Reduce flaky tests and improve build times",
        },
        MilestoneView {
            title: "Docs Revamp",
            due_date: "2026-05-25",
            status: "Planned",
            progress: 20,
            description: "Consolidate runbooks and API reference",
        },
        MilestoneView {
            title: "Release 2.3",
            due_date: "2026-06-05",
            status: "At Risk",
            progress: 45,
            description: "Finalize features and prep release notes",
        },
    ];

    HtmlTemplate::new(MilestonesTemplate {
        username,
        project_name: project.name(),
        milestones,
    })
    .into_response()
}

async fn repo_flake(
    State(state): State<GithubAppState>,
    Path((username, project_name, repo_name)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let flake_metadata = state
        .repo_service
        .parse_flake_metadata(&username, &repo_name);

    HtmlTemplate::new(FlakeTemplate {
        username,
        project_name,
        repo_name,
        flake_metadata,
    })
}

async fn builds(
    State(_state): State<GithubAppState>,
    Path((username, project, repo, _id)): Path<(String, String, String, i64)>,
) -> impl IntoResponse {
    HtmlTemplate::new(NotImplementedTemplate {
		feature: "Build Details",
		description: "View build logs, status, and artifacts. This will integrate with the CI service to display build information.".into(),
		back_url: format!("/{username}/{project}/{repo}").into(),
	})
}

async fn repo(
    State(state): State<GithubAppState>,
    Path((username, project_name, repo_name)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let user = match state.db.get_user_by_username(&username).await {
        Ok(user) => user,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "User Not Found",
                description: format!("User '{username}' not found").into(),
                back_url: "/".into(),
            })
            .into_response();
        }
    };

    let project = match state.db.get_project(user.id(), &project_name).await {
        Ok(project) => project,
        Err(_error) => {
            return HtmlTemplate::new(NotImplementedTemplate {
                feature: "Project Not Found",
                description: format!("Project '{project_name}' not found").into(),
                back_url: format!("/{username}").into(),
            })
            .into_response();
        }
    };

    match state.db.get_repository(project.id(), &repo_name).await {
        Ok(repo) => {
            let repo = Repository::from(repo);
            HtmlTemplate::new(RepositoryTemplate {
                username,
                project_name,
                repo,
            })
            .into_response()
        }
        Err(_error) => {
            tracing::error!("Failed to get repository: {}", repo_name);
            HtmlTemplate::new(NotImplementedTemplate {
                feature: "Repository Not Found",
                description: format!("Repository '{repo_name}' not found").into(),
                back_url: format!("/{username}/{project_name}").into(),
            })
            .into_response()
        }
    }
}

/// The shared design system (`ui/css/`), linked from `base.html`.
async fn ui_css() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
        ui::STYLESHEET,
    )
}

pub fn routes() -> Router<GithubAppState> {
    Router::new()
        .route("/", get(index))
        .route(ui::STYLESHEET_PATH, get(ui_css))
        .route("/users", post(create_user))
        .route("/{username}", get(user))
        .route("/{username}/projects", post(create_project))
        .route("/{username}/{project}", get(project))
        .route(
            "/{username}/{project}/repositories",
            post(create_repository),
        )
        .route("/{username}/{project}/testing", get(testing))
        .route(
            "/{username}/{project}/configuration",
            get(configuration).post(save_configuration),
        )
        .route("/{username}/{project}/agents", get(agents))
        .route("/{username}/{project}/documentation", get(documentation))
        .route("/{username}/{project}/stats", get(stats))
        .route("/{username}/{project}/milestones", get(milestones))
        .route("/{username}/{project}/{repo}", get(repo))
        .route("/{username}/{project}/{repo}/builds/{id}", get(builds))
        .route("/{username}/{project}/{repo}/flake", get(repo_flake))
}
