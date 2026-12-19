//! Incidents (plan T28): something stays bad longer than a threshold. The
//! node hands every reading of the cluster to `Watch::observe`: each VM that
//! failed or is missing, each service whose health check fails. A subject
//! bad for `after` opens an incident, dated from when it turned bad; one
//! that reads good again resolves it. The owner group comes from the
//! service's facts (D4); who is on call is the directory's answer at the
//! incident's start, given at read time.

use std::collections::HashMap;

/// What an incident is about: one VM (`service` empty) or one service.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Subject {
    worker: String,
    vm: String,
    service: String,
}

impl Subject {
    #[must_use]
    pub fn new(worker: &str, vm: &str, service: &str) -> Self {
        Self {
            worker: String::from(worker),
            vm: String::from(vm),
            service: String::from(service),
        }
    }

    #[must_use]
    pub fn worker(&self) -> &str {
        &self.worker
    }

    #[must_use]
    pub fn vm(&self) -> &str {
        &self.vm
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }
}

/// One subject that reads bad now, and why.
#[derive(Debug)]
pub struct Bad {
    subject: Subject,
    cause: String,
}

impl Bad {
    #[must_use]
    pub fn new(subject: Subject, cause: String) -> Self {
        Self { subject, cause }
    }
}

/// An incident as opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incident {
    subject: Subject,
    cause: String,
    owner: String,
    opened_at: i64,
}

impl Incident {
    /// An incident already open in the history, at start.
    #[must_use]
    pub fn new(subject: Subject, (cause, owner): (String, String), opened_at: i64) -> Self {
        Self {
            subject,
            cause,
            owner,
            opened_at,
        }
    }

    #[must_use]
    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    #[must_use]
    pub fn cause(&self) -> &str {
        &self.cause
    }

    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    #[must_use]
    pub fn opened_at(&self) -> i64 {
        self.opened_at
    }
}

/// What one reading changed.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Opened(Incident),
    /// The incident, and when it was resolved.
    Resolved(Incident, i64),
}

/// The subjects that read bad, and the incidents open.
#[derive(Debug)]
pub struct Watch {
    /// Seconds a subject stays bad before an incident opens.
    after: i64,
    /// Bad but not yet for `after`: since when, and why.
    pending: HashMap<Subject, (i64, String)>,
    open: HashMap<Subject, Incident>,
}

impl Default for Watch {
    /// Opens nothing: no threshold configured.
    fn default() -> Self {
        Self {
            after: i64::MAX,
            pending: HashMap::new(),
            open: HashMap::new(),
        }
    }
}

impl Watch {
    #[must_use]
    pub fn new(after: std::time::Duration, open: Vec<Incident>) -> Self {
        Self {
            after: i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
            pending: HashMap::new(),
            open: open
                .into_iter()
                .map(|incident| (incident.subject.clone(), incident))
                .collect(),
        }
    }

    /// One reading of the whole cluster at `now`; `owner` names a subject's
    /// owner group ("" when none).
    pub fn observe(
        &mut self,
        now: i64,
        bad: Vec<Bad>,
        owner: impl Fn(&Subject) -> String,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        let mut still: Vec<Subject> = Vec::with_capacity(bad.len());
        for Bad { subject, cause } in bad {
            still.push(subject.clone());
            if self.open.contains_key(&subject) {
                continue;
            }
            let (since, cause) = self.pending.entry(subject.clone()).or_insert((now, cause));
            if now - *since >= self.after {
                let incident = Incident {
                    owner: owner(&subject),
                    cause: std::mem::take(cause),
                    opened_at: *since,
                    subject,
                };
                self.pending.remove(&incident.subject);
                self.open.insert(incident.subject.clone(), incident.clone());
                changes.push(Change::Opened(incident));
            }
        }
        self.pending.retain(|subject, _| still.contains(subject));
        let recovered: Vec<Subject> = self
            .open
            .keys()
            .filter(|subject| !still.contains(subject))
            .cloned()
            .collect();
        for subject in recovered {
            if let Some(incident) = self.open.remove(&subject) {
                changes.push(Change::Resolved(incident, now));
            }
        }
        changes
    }
}
