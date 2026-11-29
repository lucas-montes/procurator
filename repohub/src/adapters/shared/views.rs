use askama::Template;
use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use repo_outils::nix::FlakeMetadata;

use crate::domain::{Project, Repository, User};

pub struct HtmlTemplate<T>(pub T);

impl<T: Template> IntoResponse for HtmlTemplate<T> {
    fn into_response(self) -> Response {
        match self.0.render() {
            Ok(html) => Html(html).into_response(),
            Err(err) => {
                tracing::error!("Template error: {}", err);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Template error: {}", err),
                )
                    .into_response()
            }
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
    feature: String,
    description: String,
    back_url: String,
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
