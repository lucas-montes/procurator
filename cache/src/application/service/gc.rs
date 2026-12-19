//! Garbage collection: retention, eviction, and the orphan sweep.

use std::collections::BTreeSet;
use std::future::Future;

use super::Service;
use crate::application::ServiceError;
use crate::application::ports::{BlobStore, Clock, Entropy, Index};
use crate::domain::cache::CacheSpec;
use crate::domain::nix::Narinfo;

/// Entries examined per index round trip.
const BATCH: u32 = 256;

/// A cache above this percentage of its quota gets evicted down…
const HIGH_WATER_PERCENT: u64 = 90;

/// …to this percentage, least-recently-read paths first.
const LOW_WATER_PERCENT: u64 = 75;

/// `percent`% of `quota`, without overflowing or rounding small quotas to 0.
fn percent_of(quota: u64, percent: u64) -> u64 {
    let scaled = u128::from(quota) * u128::from(percent) / 100;
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

/// What one GC pass removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GcReport {
    expired: u64,
    evicted: u64,
    unlinked_nars: u64,
    blobs_deleted: u64,
    bytes_freed: u64,
}

impl GcReport {
    /// Store paths removed for exceeding the retention age.
    #[must_use]
    pub fn expired(&self) -> u64 {
        self.expired
    }

    /// Store paths removed to bring a cache under its quota.
    #[must_use]
    pub fn evicted(&self) -> u64 {
        self.evicted
    }

    /// NAR uploads removed because no narinfo ever claimed them.
    #[must_use]
    pub fn unlinked_nars(&self) -> u64 {
        self.unlinked_nars
    }

    /// Blobs deleted from the store.
    #[must_use]
    pub fn blobs_deleted(&self) -> u64 {
        self.blobs_deleted
    }

    /// Bytes reclaimed from the store.
    #[must_use]
    pub fn bytes_freed(&self) -> u64 {
        self.bytes_freed
    }
}

impl<B, I, E> Service<B, I, E>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    /// Run one GC pass over every cache, keeping rooted closures, then sweep
    /// unreferenced blobs.
    /// Why: it takes no caller — only the embedding program schedules it.
    ///
    /// # Errors
    /// Fails when the index or blob store fails; a later pass resumes the work.
    pub fn collect_garbage(&self) -> impl Future<Output = Result<GcReport, ServiceError>> + Send {
        async move {
            let now = self.env.now();
            let mut report = GcReport::default();
            for spec in &self.caches {
                let kept = self.kept(spec.name().as_str(), spec.store_dir()).await?;
                report.expired += self.expire(spec, &kept, now).await?;
                report.evicted += self.evict(spec, &kept).await?;
            }
            report.unlinked_nars = self
                .index
                .prune_unlinked_nars(now - self.orphan_grace_secs)
                .await?;
            for blob in self.blobs.list().await? {
                // Why: exclusive per blob, so no upload sits between its
                // commit and its index link while we decide.
                let _gate = self.commit_gate.write().await;
                if self.index.blob_referenced(blob.digest()).await? {
                    continue;
                }
                self.blobs.delete(blob.digest()).await?;
                report.blobs_deleted += 1;
                report.bytes_freed += blob.size();
            }
            Ok(report)
        }
    }

    /// Every store hash in a rooted closure of `cache`, sorted: what GC
    /// keeps. Walked through the stored narinfos' `References`; a path not
    /// held stops its branch.
    fn kept(
        &self,
        cache: &str,
        store_dir: &str,
    ) -> impl Future<Output = Result<Vec<String>, ServiceError>> + Send {
        async move {
            let mut kept = BTreeSet::new();
            let mut pending = self.index.roots(cache).await?;
            while let Some(hash) = pending.pop() {
                if kept.contains(&hash) {
                    continue;
                }
                if let Some(body) = self.index.narinfo(cache, &hash).await? {
                    match Narinfo::parse(&body, store_dir) {
                        Ok(narinfo) => pending.extend(
                            narinfo
                                .reference_hashes()
                                .filter(|reference| !kept.contains(reference.as_str()))
                                .map(|reference| String::from(reference.as_str())),
                        ),
                        // Why: stored bodies passed `parse` on upload; one
                        // that no longer does keeps only itself.
                        Err(error) => {
                            tracing::warn!(cache, hash, %error, "stored narinfo does not parse");
                        }
                    }
                }
                kept.insert(hash);
            }
            Ok(kept.into_iter().collect())
        }
    }
    /// Drop paths not read within the cache's retention age, except `kept`.
    fn expire(
        &self,
        spec: &CacheSpec,
        kept: &[String],
        now: i64,
    ) -> impl Future<Output = Result<u64, ServiceError>> + Send {
        async move {
            let Some(retention) = spec.retention_secs() else {
                return Ok(0);
            };
            let cache = spec.name().as_str();
            let mut removed = 0;
            loop {
                let stale = self
                    .index
                    .stale_narinfos(cache, Some(now - retention), kept, BATCH)
                    .await?;
                if stale.is_empty() {
                    return Ok(removed);
                }
                for hash in &stale {
                    self.index.delete_narinfo(cache, hash).await?;
                    removed += 1;
                }
            }
        }
    }

    /// Evict least-recently-read paths, except `kept`, from a cache above its
    /// high-water mark. A cache whose kept paths alone exceed it stays above.
    fn evict(
        &self,
        spec: &CacheSpec,
        kept: &[String],
    ) -> impl Future<Output = Result<u64, ServiceError>> + Send {
        async move {
            let quota = spec.quota_bytes();
            let cache = spec.name().as_str();
            let mut used = self.index.usage(cache).await?.bytes();
            if quota == 0 || used <= percent_of(quota, HIGH_WATER_PERCENT) {
                return Ok(0);
            }
            let target = percent_of(quota, LOW_WATER_PERCENT);
            let mut removed = 0;
            while used > target {
                let oldest = self.index.stale_narinfos(cache, None, kept, BATCH).await?;
                if oldest.is_empty() {
                    break;
                }
                for hash in &oldest {
                    used = used.saturating_sub(self.index.delete_narinfo(cache, hash).await?);
                    removed += 1;
                    if used <= target {
                        break;
                    }
                }
            }
            Ok(removed)
        }
    }
}
