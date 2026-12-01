//! Lookup and upload counts per cache: counted in memory as requests come,
//! flushed into the index's buckets by [`Service::flush_stats`], read by
//! [`Service::stats`].
//! Why in memory first: a narinfo lookup must not become an index write.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};

use super::Service;
use crate::application::ServiceError;
use crate::application::ports::{BlobStore, Clock, Entropy, Index};
use crate::domain::access::{Action, Principal};
use crate::domain::stats::{StatsPoint, StatsTier, tier_for};

/// The range [`Service::stats`] reads without a `since`.
const DEFAULT_SPAN_SECS: i64 = 86_400;

/// One cache's counts since the last flush.
#[derive(Debug, Default)]
pub struct Counters {
    hits: AtomicU64,
    misses: AtomicU64,
    uploads: AtomicU64,
    upload_bytes: AtomicU64,
}

impl Counters {
    pub fn lookup(&self, hit: bool) {
        let counter = if hit { &self.hits } else { &self.misses };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn upload(&self, bytes: u64) {
        self.uploads.fetch_add(1, Ordering::Relaxed);
        self.upload_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// The counts so far, resetting them.
    fn take(&self) -> StatsPoint {
        StatsPoint::new(
            0,
            self.hits.swap(0, Ordering::Relaxed),
            self.misses.swap(0, Ordering::Relaxed),
            self.uploads.swap(0, Ordering::Relaxed),
            self.upload_bytes.swap(0, Ordering::Relaxed),
        )
    }
}

/// One cache's buckets at one resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsSeries {
    /// Seconds per bucket; 0 when no history is kept.
    resolution_secs: i64,
    points: Vec<StatsPoint>,
}

impl StatsSeries {
    #[must_use]
    pub fn resolution_secs(&self) -> i64 {
        self.resolution_secs
    }

    #[must_use]
    pub fn points(&self) -> &[StatsPoint] {
        &self.points
    }
}

impl<B, I, E> Service<B, I, E>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    /// Keep lookup and upload counts in `tiers` (none: counted, not kept).
    #[must_use]
    pub fn with_stats(mut self, tiers: Vec<StatsTier>) -> Self {
        self.stats_tiers = tiers;
        self
    }

    /// Adds the counts since the last flush to every tier's current bucket,
    /// and drops buckets past each tier's retention.
    ///
    /// # Errors
    /// Fails when the index does; the counts taken are then lost.
    pub fn flush_stats(&self) -> impl Future<Output = Result<(), ServiceError>> + Send {
        async move {
            let now = self.env.now();
            for (spec, counters) in self.caches.iter().zip(&self.counters) {
                let point = counters.take();
                if point.is_empty() {
                    continue;
                }
                for tier in &self.stats_tiers {
                    self.index
                        .add_stats(
                            spec.name().as_str(),
                            tier.resolution_secs(),
                            point.at_bucket(tier.bucket(now)),
                        )
                        .await?;
                }
            }
            for tier in &self.stats_tiers {
                self.index
                    .prune_stats(tier.resolution_secs(), now - tier.keep_secs())
                    .await?;
            }
            Ok(())
        }
    }

    /// `cache`'s counts from `since` (unix seconds; default a day ago), at the
    /// finest tier that covers the range. For its owners: a token that may write to it.
    ///
    /// # Errors
    /// Fails when the cache is unknown, the caller may not write to it, or
    /// the index fails.
    pub fn stats(
        &self,
        who: &Principal,
        cache: &str,
        since: Option<i64>,
    ) -> impl Future<Output = Result<StatsSeries, ServiceError>> + Send {
        async move {
            let spec = self.authorized(who, cache, Action::Write)?;
            let now = self.env.now();
            let since = since.unwrap_or(now - DEFAULT_SPAN_SECS);
            let Some(tier) = tier_for(&self.stats_tiers, since, now) else {
                return Ok(StatsSeries {
                    resolution_secs: 0,
                    points: Vec::new(),
                });
            };
            let points = self
                .index
                .stats(spec.name().as_str(), tier.resolution_secs(), since)
                .await?;
            Ok(StatsSeries {
                resolution_secs: tier.resolution_secs(),
                points,
            })
        }
    }
}
