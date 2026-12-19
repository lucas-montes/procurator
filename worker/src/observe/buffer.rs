//! The samples kept for `metrics(since)`: the newest ones whose sizes add up
//! to at most `metrics.buffer` bytes, each a serialized `MetricsSample`
//! numbered by a seq that grows from 1. It survives a disconnect, so the
//! control plane catches up on what it missed when it pulls again.

use std::collections::VecDeque;

#[derive(Debug)]
pub struct SampleBuffer {
    samples: VecDeque<(u64, Vec<u8>)>,
    bytes: usize,
    cap: usize,
    /// The seq the next sample gets.
    next: u64,
}

/// What `since` reads: the kept samples after a seq, oldest first.
#[derive(Debug)]
pub struct Batch<'a> {
    samples: Vec<&'a [u8]>,
    /// The seq to pass as `since` next time.
    next: u64,
    /// Samples after the asked seq were already evicted.
    dropped: bool,
}

impl<'a> Batch<'a> {
    pub fn samples(&self) -> &[&'a [u8]] {
        &self.samples
    }

    pub fn next(&self) -> u64 {
        self.next
    }

    pub fn dropped(&self) -> bool {
        self.dropped
    }
}

impl SampleBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            samples: VecDeque::new(),
            bytes: 0,
            cap,
            next: 1,
        }
    }

    /// The seq the next pushed sample must carry.
    pub fn next_seq(&self) -> u64 {
        self.next
    }

    /// Keeps `sample` as the next seq, evicting the oldest until the rest
    /// fit; the newest one is always kept.
    pub fn push(&mut self, sample: Vec<u8>) {
        self.bytes += sample.len();
        self.samples.push_back((self.next, sample));
        self.next += 1;
        while self.bytes > self.cap
            && self.samples.len() > 1
            && let Some((_, evicted)) = self.samples.pop_front()
        {
            self.bytes -= evicted.len();
        }
    }

    /// The newest sample, if any.
    pub fn latest(&self) -> Option<&[u8]> {
        self.samples.back().map(|(_, sample)| sample.as_slice())
    }

    /// Every sample after `since`. A seq this buffer never gave (from before
    /// a worker restart) reads from the oldest kept, as dropped.
    pub fn since(&self, since: u64) -> Batch<'_> {
        let oldest = self.samples.front().map_or(self.next, |(seq, _)| *seq);
        let (since, restarted) = if since >= self.next {
            (0, true)
        } else {
            (since, false)
        };
        let start = usize::try_from((since + 1).saturating_sub(oldest)).unwrap_or(usize::MAX);
        Batch {
            samples: self
                .samples
                .iter()
                .skip(start)
                .map(|(_, sample)| sample.as_slice())
                .collect(),
            next: self.next - 1,
            dropped: restarted || since + 1 < oldest,
        }
    }
}
