//! A cache's GC roots, for tokens with `root` on it (and admins):
//! `GET /_api/v1/caches/{cache}/roots` lists them,
//! `PUT /_api/v1/caches/{cache}/roots/{hash}` roots a store path by its hash
//! part, `DELETE` on the same path unroots it.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::Serialize;

use super::auth::Caller;
use super::error::HttpError;
use crate::application::Service;
use crate::application::ports::{BlobStore, Clock, Entropy, Index};

pub fn routes<B, I, E>() -> Router<Arc<Service<B, I, E>>>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    Router::new()
        .route("/_api/v1/caches/{cache}/roots", get(list::<B, I, E>))
        .route(
            "/_api/v1/caches/{cache}/roots/{hash}",
            put(add::<B, I, E>).delete(remove::<B, I, E>),
        )
}

#[derive(Serialize)]
struct RootsBody {
    roots: Vec<String>,
}

async fn list<B, I, E>(
    State(service): State<Arc<Service<B, I, E>>>,
    caller: Caller,
    Path(cache): Path<String>,
) -> Result<Json<RootsBody>, HttpError>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    let roots = service.roots(caller.principal(), &cache).await?;
    Ok(Json(RootsBody { roots }))
}

async fn add<B, I, E>(
    State(service): State<Arc<Service<B, I, E>>>,
    caller: Caller,
    Path((cache, hash)): Path<(String, String)>,
) -> Result<StatusCode, HttpError>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    service.add_root(caller.principal(), &cache, &hash).await?;
    tracing::info!(cache, hash, "root added");
    Ok(StatusCode::NO_CONTENT)
}

async fn remove<B, I, E>(
    State(service): State<Arc<Service<B, I, E>>>,
    caller: Caller,
    Path((cache, hash)): Path<(String, String)>,
) -> Result<StatusCode, HttpError>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    if service
        .remove_root(caller.principal(), &cache, &hash)
        .await?
    {
        tracing::info!(cache, hash, "root removed");
        Ok(StatusCode::NO_CONTENT)
    } else {
        Ok(StatusCode::NOT_FOUND)
    }
}
