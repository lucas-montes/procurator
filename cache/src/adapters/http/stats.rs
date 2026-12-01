//! A cache's lookup and upload counts for its owners:
//! `GET /_api/v1/caches/{cache}/stats?since=<unix seconds>` (default: a day
//! ago), with a token that may write to the cache.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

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
    Router::new().route("/_api/v1/caches/{cache}/stats", get(stats::<B, I, E>))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    #[serde(default)]
    since: Option<i64>,
}

#[derive(Serialize)]
struct PointBody {
    at: i64,
    hits: u64,
    misses: u64,
    uploads: u64,
    upload_bytes: u64,
}

#[derive(Serialize)]
struct StatsBody {
    /// Seconds per bucket; 0 when the cache keeps no history.
    resolution_secs: i64,
    points: Vec<PointBody>,
}

async fn stats<B, I, E>(
    State(service): State<Arc<Service<B, I, E>>>,
    caller: Caller,
    Path(cache): Path<String>,
    Query(range): Query<Range>,
) -> Result<Json<StatsBody>, HttpError>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    let series = service
        .stats(caller.principal(), &cache, range.since)
        .await?;
    Ok(Json(StatsBody {
        resolution_secs: series.resolution_secs(),
        points: series
            .points()
            .iter()
            .map(|point| PointBody {
                at: point.at(),
                hits: point.hits(),
                misses: point.misses(),
                uploads: point.uploads(),
                upload_bytes: point.upload_bytes(),
            })
            .collect(),
    }))
}
