//! [`CacheReads`] over the cache's HTTP API, for a repohub running apart
//! from it (`cache_url` and `cache_token` in repohub's TOML). The token must
//! be allowed to write to the caches whose stats repohub shows.

use serde::Deserialize;

use super::http_json::HttpJson;
use crate::application::delivery::{CacheReads, ReadError};
use crate::domain::CachePoint;

/// The cache at a base URL, read with one token.
#[derive(Debug, Clone)]
pub struct HttpCache {
    http: HttpJson,
    token: String,
}

impl HttpCache {
    #[must_use]
    pub fn new(base: &str, token: String) -> Self {
        Self {
            http: HttpJson::new(base),
            token,
        }
    }
}

#[derive(Deserialize)]
struct StatsBody {
    resolution_secs: i64,
    points: Vec<PointBody>,
}

#[derive(Deserialize)]
struct PointBody {
    at: i64,
    hits: u64,
    misses: u64,
    uploads: u64,
    upload_bytes: u64,
}

impl CacheReads for HttpCache {
    async fn stats(&self, cache: &str, since: i64) -> Result<(i64, Vec<CachePoint>), ReadError> {
        let body: StatsBody = self
            .http
            .get(
                &format!("/_api/v1/caches/{cache}/stats?since={since}"),
                Some(&self.token),
            )
            .await?;
        Ok((
            body.resolution_secs,
            body.points
                .into_iter()
                .map(|p| CachePoint::new(p.at, p.hits, p.misses, p.uploads, p.upload_bytes))
                .collect(),
        ))
    }
}
