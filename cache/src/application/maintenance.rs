//! The service's periodic work: GC and writing lookup and upload counts.
//! Why here: the cache binary and the monolith run the same loop.

use std::sync::Arc;
use std::time::Duration;

use super::Service;
use super::ports::{BlobStore, Clock, Entropy, Index};

/// Runs GC every `gc_every` and writes counts every `stats_every`, for as
/// long as the future is polled. Failures are logged and retried next tick.
pub async fn maintain<B, I, E>(
    service: Arc<Service<B, I, E>>,
    gc_every: Duration,
    stats_every: Duration,
) where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    let mut gc = tokio::time::interval(gc_every);
    let mut stats = tokio::time::interval(stats_every);
    loop {
        tokio::select! {
            _ = gc.tick() => match service.collect_garbage().await {
                Ok(report) => tracing::info!(?report, "cache gc pass finished"),
                Err(error) => tracing::error!(%error, "cache gc pass failed"),
            },
            _ = stats.tick() => {
                if let Err(error) = service.flush_stats().await {
                    tracing::warn!(%error, "cache stats not written; those counts are lost");
                }
            }
        }
    }
}
