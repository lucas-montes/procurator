//! The newest part of a VM's journal, bounded in bytes.

use std::collections::VecDeque;

/// One journal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// Unix microseconds, the guest's clock.
    at_us: i64,
    /// The systemd unit, or the syslog identifier.
    unit: String,
    /// 0 emerg .. 7 debug.
    priority: u8,
    message: String,
}

impl LogEntry {
    #[must_use]
    pub fn new(at_us: i64, unit: String, priority: u8, message: String) -> Self {
        Self {
            at_us,
            unit,
            priority,
            message,
        }
    }

    #[must_use]
    pub fn at_us(&self) -> i64 {
        self.at_us
    }

    #[must_use]
    pub fn unit(&self) -> &str {
        &self.unit
    }

    #[must_use]
    pub fn priority(&self) -> u8 {
        self.priority
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// What the entry counts against the buffer's cap.
    fn size(&self) -> usize {
        self.unit.len() + self.message.len() + 16
    }
}

/// Entries after a seq, borrowed from the buffer.
#[derive(Debug)]
pub struct LogPage<'a> {
    entries: Vec<(u64, &'a LogEntry)>,
    /// The seq to resume after.
    next: u64,
    /// Entries after the asked seq were already evicted.
    dropped: bool,
}

impl<'a> LogPage<'a> {
    /// No entries: a VM without a guest channel.
    #[must_use]
    pub fn empty(after: u64) -> Self {
        Self {
            entries: Vec::new(),
            next: after,
            dropped: false,
        }
    }

    #[must_use]
    pub fn entries(&self) -> &[(u64, &'a LogEntry)] {
        &self.entries
    }

    #[must_use]
    pub fn next(&self) -> u64 {
        self.next
    }

    #[must_use]
    pub fn dropped(&self) -> bool {
        self.dropped
    }
}

/// The newest entries whose sizes add up to at most `cap` bytes, each with
/// a seq that grows from 1.
#[derive(Debug)]
pub struct LogBuffer {
    entries: VecDeque<(u64, LogEntry)>,
    bytes: usize,
    cap: usize,
    /// The seq the next entry gets.
    next: u64,
}

impl LogBuffer {
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            cap,
            next: 1,
        }
    }

    /// Keeps `entry`, evicting the oldest until the rest fit.
    pub fn push(&mut self, entry: LogEntry) {
        self.bytes += entry.size();
        self.entries.push_back((self.next, entry));
        self.next += 1;
        while self.bytes > self.cap
            && let Some((_, evicted)) = self.entries.pop_front()
        {
            self.bytes -= evicted.size();
        }
    }

    /// Up to `limit` entries after `after`, oldest first.
    #[cfg(test)]
    #[must_use]
    pub fn page(&self, after: u64, limit: usize) -> LogPage<'_> {
        self.page_of(after, limit, None)
    }

    /// Up to `limit` entries after `after`, oldest first, only from the unit
    /// `<service>.service` when `service` is given. A seq this buffer never
    /// gave (from before a worker restart) reads from the oldest kept. When
    /// fewer than `limit` match, `next` is the newest seq: the lines skipped
    /// are not read again.
    #[must_use]
    pub fn page_of(&self, after: u64, limit: usize, service: Option<&str>) -> LogPage<'_> {
        let oldest = self.entries.front().map_or(self.next, |(seq, _)| *seq);
        let (after, restarted) = if after >= self.next {
            (0, true)
        } else {
            (after, false)
        };
        let start = usize::try_from((after + 1).saturating_sub(oldest)).unwrap_or(usize::MAX);
        let entries: Vec<(u64, &LogEntry)> = self
            .entries
            .iter()
            .skip(start)
            .filter(|(_, entry)| {
                service.is_none_or(|service| entry.unit().strip_suffix(".service") == Some(service))
            })
            .take(limit)
            .map(|(seq, entry)| (*seq, entry))
            .collect();
        let newest = self.next - 1;
        LogPage {
            next: match entries.last() {
                Some((seq, _)) if entries.len() == limit => *seq,
                _ => newest,
            },
            dropped: restarted || after + 1 < oldest,
            entries,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LogBuffer, LogEntry};

    fn entry(message: &str) -> LogEntry {
        LogEntry::new(0, String::from("u"), 6, String::from(message))
    }

    #[test]
    fn pages_resume_after_the_last_seq() {
        let mut buffer = LogBuffer::new(1 << 20);
        for message in ["a", "b", "c"] {
            buffer.push(entry(message));
        }
        let page = buffer.page(0, 2);
        let seen: Vec<_> = page
            .entries()
            .iter()
            .map(|(seq, e)| (*seq, e.message()))
            .collect();
        assert_eq!(seen, [(1, "a"), (2, "b")]);
        assert_eq!(page.next(), 2);
        assert!(!page.dropped());
        let page = buffer.page(2, 10);
        assert_eq!(page.entries().len(), 1);
        assert_eq!(page.next(), 3);
        let page = buffer.page(3, 10);
        assert!(page.entries().is_empty(), "{:?}", page.entries());
        assert_eq!(page.next(), 3);
    }

    #[test]
    fn evicts_the_oldest_past_the_cap_and_says_so() {
        // Each entry counts 1 + 1 + 16 = 18 bytes: two fit in 40.
        let mut buffer = LogBuffer::new(40);
        for message in ["a", "b", "c"] {
            buffer.push(entry(message));
        }
        let page = buffer.page(0, 10);
        let seen: Vec<_> = page.entries().iter().map(|(seq, _)| *seq).collect();
        assert_eq!(seen, [2, 3]);
        assert!(page.dropped());
        assert!(!buffer.page(1, 10).dropped());
    }

    #[test]
    fn a_seq_from_before_a_restart_reads_from_the_oldest() {
        let mut buffer = LogBuffer::new(1 << 20);
        buffer.push(entry("a"));
        let page = buffer.page(99, 10);
        assert_eq!(page.entries().len(), 1);
        assert!(page.dropped());
        assert_eq!(page.next(), 1);
    }
}
