//! What a cache served over time: lookups that hit or missed, and uploads.
//! Why counters and not a log: Nix queries narinfos by the hundred per
//! build; buckets keep the history small.

/// One retention tier: a bucket every `resolution_secs`, kept `keep_secs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsTier {
    resolution_secs: i64,
    keep_secs: i64,
}

impl StatsTier {
    /// # Errors
    /// Returns a message when either value is not positive, or the tier keeps
    /// less than one bucket.
    pub fn new(resolution_secs: i64, keep_secs: i64) -> Result<Self, &'static str> {
        if resolution_secs <= 0 || keep_secs <= 0 {
            return Err("stats retention values must be positive");
        }
        if keep_secs < resolution_secs {
            return Err("a stats tier must keep at least one bucket");
        }
        Ok(Self {
            resolution_secs,
            keep_secs,
        })
    }

    #[must_use]
    pub fn resolution_secs(&self) -> i64 {
        self.resolution_secs
    }

    #[must_use]
    pub fn keep_secs(&self) -> i64 {
        self.keep_secs
    }

    /// The start of the bucket holding `at`.
    #[must_use]
    pub fn bucket(&self, at: i64) -> i64 {
        at - at.rem_euclid(self.resolution_secs)
    }
}

/// The finest of `tiers` that still covers `since..now`, or the longest kept.
#[must_use]
pub fn tier_for(tiers: &[StatsTier], since: i64, now: i64) -> Option<StatsTier> {
    let span = now - since;
    tiers
        .iter()
        .filter(|tier| tier.keep_secs >= span)
        .min_by_key(|tier| tier.resolution_secs)
        .or_else(|| tiers.iter().max_by_key(|tier| tier.keep_secs))
        .copied()
}

/// Counts over one bucket (or, unflushed, since the last flush).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatsPoint {
    /// Bucket start, unix seconds.
    at: i64,
    /// Narinfo lookups answered.
    hits: u64,
    /// Narinfo lookups for paths the cache doesn't hold.
    misses: u64,
    /// Narinfos stored.
    uploads: u64,
    /// NAR bytes those uploads added.
    upload_bytes: u64,
}

impl StatsPoint {
    #[must_use]
    pub fn new(at: i64, hits: u64, misses: u64, uploads: u64, upload_bytes: u64) -> Self {
        Self {
            at,
            hits,
            misses,
            uploads,
            upload_bytes,
        }
    }

    /// The same counts in the bucket starting at `at`.
    #[must_use]
    pub fn at_bucket(self, at: i64) -> Self {
        Self { at, ..self }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hits == 0 && self.misses == 0 && self.uploads == 0
    }

    #[must_use]
    pub fn at(&self) -> i64 {
        self.at
    }

    #[must_use]
    pub fn hits(&self) -> u64 {
        self.hits
    }

    #[must_use]
    pub fn misses(&self) -> u64 {
        self.misses
    }

    #[must_use]
    pub fn uploads(&self) -> u64 {
        self.uploads
    }

    #[must_use]
    pub fn upload_bytes(&self) -> u64 {
        self.upload_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::{StatsTier, tier_for};

    #[test]
    fn picks_the_finest_tier_covering_the_range() {
        let minute = StatsTier::new(60, 7 * 86_400).unwrap();
        let hour = StatsTier::new(3600, 90 * 86_400).unwrap();
        let tiers = [hour, minute];
        assert_eq!(tier_for(&tiers, 0, 3600), Some(minute));
        assert_eq!(tier_for(&tiers, 0, 30 * 86_400), Some(hour));
        assert_eq!(tier_for(&tiers, 0, 365 * 86_400), Some(hour));
        assert_eq!(tier_for(&[], 0, 1), None);
        assert_eq!(minute.bucket(125), 120);
        assert!(StatsTier::new(60, 30).is_err());
    }
}
