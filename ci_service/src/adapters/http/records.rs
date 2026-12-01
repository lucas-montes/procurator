//! A run's uploads and a repo's deployments, as JSON for repohub.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::credential::credential;
use super::error::HttpError;
use super::shared::Shared;
use crate::application::ServiceError;
use crate::application::ports::{Access, Builder, Clock, ConfigSource, Notifier, RunStore};
use crate::domain::record::{DeploymentRecord, PushRecord};
use crate::domain::run::{RepoName, RunId};

const DEFAULT_PAGE: u32 = 20;

#[derive(Serialize)]
struct PushesBody {
    pushes: Vec<PushRecord>,
}

#[derive(Serialize)]
struct DeploymentsBody {
    deployments: Vec<DeploymentRecord>,
}

/// Paging for deployment listings: ids below `before`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageParams {
    #[serde(default)]
    before: Option<i64>,
    #[serde(default)]
    limit: Option<u32>,
}

/// `GET /api/runs/{id}/pushes`: what the run uploaded to caches.
pub async fn pushes<S, C, B, R, N, A>(
    State(shared): State<Shared<S, C, B, R, N, A>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, HttpError>
where
    S: RunStore,
    C: Clock,
    B: Builder,
    R: ConfigSource,
    N: Notifier,
    A: Access,
{
    let credential = credential(&headers)?;
    let pushes = shared.service().pushes(credential, RunId::new(id)).await?;
    Ok(Json(PushesBody { pushes }).into_response())
}

/// `GET /api/repos/{owner}/{name}/deployments`: deployments the repo's runs
/// sent, newest first, each with its delivery state and the whole
/// deployment (VMs, and for a release its system and model).
pub async fn deployments<S, C, B, R, N, A>(
    State(shared): State<Shared<S, C, B, R, N, A>>,
    headers: HeaderMap,
    Path((owner, name)): Path<(String, String)>,
    Query(params): Query<PageParams>,
) -> Result<Response, HttpError>
where
    S: RunStore,
    C: Clock,
    B: Builder,
    R: ConfigSource,
    N: Notifier,
    A: Access,
{
    let credential = credential(&headers)?;
    let repo = RepoName::parse(format!("{owner}/{name}")).map_err(ServiceError::from)?;
    let deployments = shared
        .service()
        .deployments(
            credential,
            &repo,
            params.before,
            params.limit.unwrap_or(DEFAULT_PAGE),
        )
        .await?;
    Ok(Json(DeploymentsBody { deployments }).into_response())
}
