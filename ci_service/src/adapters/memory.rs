//! In-memory run store.
//! Why: fast tests of the use cases, and embedding without `SQLite`.

use std::future::{Future, ready};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::application::ports::{NextAttempt, RunQuery, RunStore, StoreError};
use crate::domain::check::{Check, CheckId, CheckStatus, NewCheck};
use crate::domain::event::{Delivery, EventPayload, Target};
use crate::domain::log::{LogLine, LogOrigin, NewLogLine};
use crate::domain::record::{DeliveryState, DeploymentRecord, PushRecord};
use crate::domain::run::{GitRef, NewRun, RepoName, Run, RunId, RunStatus};

/// Everything stored, in id order.
#[derive(Debug, Default)]
struct State {
    runs: Vec<Run>,
    checks: Vec<Check>,
    /// Why: checks of re.filter(|queued| queued.state == `DeliveryState::Pending` && `queued.next_at` <= now) runs are dropped, so ids are not positions.
    last_check: i64,
    log: Vec<(RunId, LogLine)>,
    /// Why: lines of requeued or expired runs are dropped, so numbers are
    /// not positions.
    last_line: i64,
    links: Vec<(CheckId, String)>,
    /// When each finished run's logs expire.
    expiries: Vec<(RunId, i64)>,
    outbox: Vec<Queued>,
    pushes: Vec<(RunId, PushRecord)>,
}

/// A delivery, when it is next due, and how it went.
#[derive(Debug)]
struct Queued {
    delivery: Delivery,
    next_at: i64,
    state: DeliveryState,
    last_error: Option<String>,
    created_at: i64,
}

impl State {
    fn queue(&mut self, outbox: &[(Target, EventPayload)], now: i64) {
        for (target, payload) in outbox {
            let id = i64::try_from(self.outbox.len() + 1).unwrap_or(i64::MAX);
            self.outbox.push(Queued {
                delivery: Delivery::new(id, target.clone(), payload.clone(), 0),
                next_at: now,
                state: DeliveryState::Pending,
                last_error: None,
                created_at: now,
            });
        }
    }
}

/// Runs, checks and log lines held in vectors.
#[derive(Debug, Default)]
pub struct MemoryRunStore {
    state: Mutex<State>,
}

impl MemoryRunStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Lock the state, recovering it if a panicking thread poisoned the lock.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why: ids are positions + 1, so a lookup is an index.
fn index(id: i64) -> Option<usize> {
    usize::try_from(id).ok()?.checked_sub(1)
}

/// The next id for a vector of `len` items.
fn next_id(len: usize) -> Result<i64, StoreError> {
    i64::try_from(len + 1).map_err(StoreError::new)
}

impl RunStore for MemoryRunStore {
    fn insert(
        &self,
        run: NewRun,
        now: i64,
    ) -> impl Future<Output = Result<RunId, StoreError>> + Send {
        let mut state = self.state();
        let id = next_id(state.runs.len()).map(RunId::new);
        if let Ok(id) = id {
            state.runs.push(Run::queued(id, run, now));
        }
        ready(id)
    }

    fn claim_next(&self, now: i64) -> impl Future<Output = Result<Option<Run>, StoreError>> + Send {
        let mut state = self.state();
        let claimed = state
            .runs
            .iter_mut()
            .find(|run| run.status() == RunStatus::Queued)
            .map(|run| {
                run.start(now);
                run.clone()
            });
        ready(Ok(claimed))
    }

    fn requeue_running(&self) -> impl Future<Output = Result<u64, StoreError>> + Send {
        let mut state = self.state();
        let requeued: Vec<RunId> = state
            .runs
            .iter_mut()
            .filter_map(|run| run.requeue().then_some(run.id()))
            .collect();
        let dropped: Vec<CheckId> = state
            .checks
            .iter()
            .filter(|check| requeued.contains(&check.run()))
            .map(Check::id)
            .collect();
        state.links.retain(|(check, _)| !dropped.contains(check));
        state
            .checks
            .retain(|check| !requeued.contains(&check.run()));
        state.log.retain(|(run, _)| !requeued.contains(run));
        ready(Ok(u64::try_from(requeued.len()).unwrap_or(u64::MAX)))
    }

    fn finish_with_outbox(
        &self,
        id: RunId,
        status: RunStatus,
        now: i64,
        outbox: &[(Target, EventPayload)],
        keep_logs_until: Option<i64>,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        let mut state = self.state();
        let finished = index(id.get())
            .and_then(|i| state.runs.get_mut(i))
            .is_some_and(|run| run.finish(status, now));
        if finished {
            state.queue(outbox, now);
            if let Some(until) = keep_logs_until {
                state.expiries.push((id, until));
            }
        }
        ready(Ok(finished))
    }

    fn delete_expired_logs(
        &self,
        now: i64,
    ) -> impl Future<Output = Result<u64, StoreError>> + Send {
        let mut state = self.state();
        let expired: Vec<RunId> = state
            .expiries
            .iter()
            .filter(|(_, until)| *until <= now)
            .map(|(run, _)| *run)
            .collect();
        state.expiries.retain(|(run, _)| !expired.contains(run));
        let checks: Vec<CheckId> = state
            .checks
            .iter()
            .filter(|check| expired.contains(&check.run()))
            .map(Check::id)
            .collect();
        state.links.retain(|(check, _)| !checks.contains(check));
        let before = state.log.len();
        state.log.retain(|(run, _)| !expired.contains(run));
        let deleted = before - state.log.len();
        ready(Ok(u64::try_from(deleted).unwrap_or(u64::MAX)))
    }

    fn queue_deliveries(
        &self,
        outbox: &[(Target, EventPayload)],
        now: i64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        self.state().queue(outbox, now);
        ready(Ok(()))
    }

    fn due_deliveries(
        &self,
        now: i64,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<Delivery>, StoreError>> + Send {
        let state = self.state();
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let due = state
            .outbox
            .iter()
            .filter(|queued| queued.state == DeliveryState::Pending && queued.next_at <= now)
            .take(limit)
            .map(|queued| queued.delivery.clone())
            .collect();
        ready(Ok(due))
    }

    fn record_attempt(
        &self,
        id: i64,
        next: NextAttempt,
        error: Option<&str>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let mut state = self.state();
        if let Some(queued) = state
            .outbox
            .iter_mut()
            .find(|queued| queued.delivery.id() == id)
        {
            queued.delivery.attempted();
            queued.last_error = error.map(String::from);
            match next {
                NextAttempt::Delivered => queued.state = DeliveryState::Delivered,
                NextAttempt::GiveUp => queued.state = DeliveryState::GivenUp,
                NextAttempt::RetryAt(at) => queued.next_at = at,
            }
        }
        ready(Ok(()))
    }

    fn previous_status<'a>(
        &'a self,
        repo: &'a RepoName,
        git_ref: &'a GitRef,
        before: RunId,
    ) -> impl Future<Output = Result<Option<RunStatus>, StoreError>> + Send + 'a {
        let state = self.state();
        let previous = state
            .runs
            .iter()
            .rev()
            .filter(|run| run.id() < before)
            .filter(|run| run.request().repo() == repo && run.request().git_ref() == git_ref)
            .map(Run::status)
            .find(|status| status.is_final() && *status != RunStatus::Errored);
        ready(Ok(previous))
    }

    fn run(&self, id: RunId) -> impl Future<Output = Result<Option<Run>, StoreError>> + Send {
        let state = self.state();
        ready(Ok(index(id.get()).and_then(|i| state.runs.get(i)).cloned()))
    }

    fn runs(
        &self,
        query: RunQuery<'_>,
    ) -> impl Future<Output = Result<Vec<Run>, StoreError>> + Send {
        let state = self.state();
        let limit = usize::try_from(query.limit()).unwrap_or(usize::MAX);
        let page = state
            .runs
            .iter()
            .rev()
            .filter(|run| query.before().is_none_or(|before| run.id() < before))
            .filter(|run| query.repo().is_none_or(|repo| run.request().repo() == repo))
            .take(limit)
            .cloned()
            .collect();
        ready(Ok(page))
    }

    fn insert_checks(
        &self,
        run: RunId,
        checks: Vec<NewCheck>,
    ) -> impl Future<Output = Result<Vec<Check>, StoreError>> + Send {
        let mut state = self.state();
        let mut inserted = Vec::with_capacity(checks.len());
        for check in checks {
            state.last_check += 1;
            let id = CheckId::new(state.last_check);
            inserted.push(Check::inserted(id, run, check));
        }
        state.checks.extend(inserted.iter().cloned());
        ready(Ok(inserted))
    }

    fn update_check(
        &self,
        id: CheckId,
        status: CheckStatus,
        machine: Option<&str>,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        let mut state = self.state();
        let updated = state
            .checks
            .iter_mut()
            .find(|check| check.id() == id)
            .is_some_and(|check| check.advance(status, machine));
        ready(Ok(updated))
    }

    fn retry_check(&self, id: CheckId) -> impl Future<Output = Result<bool, StoreError>> + Send {
        let mut state = self.state();
        let retried = state
            .checks
            .iter_mut()
            .find(|check| check.id() == id)
            .is_some_and(Check::retry);
        ready(Ok(retried))
    }

    fn close_open_checks(
        &self,
        run: RunId,
        status: CheckStatus,
    ) -> impl Future<Output = Result<u64, StoreError>> + Send {
        let mut state = self.state();
        let closed = state
            .checks
            .iter_mut()
            .filter(|check| check.run() == run && !check.status().is_final())
            .map(|check| check.advance(status, None))
            .filter(|&closed| closed)
            .count();
        ready(Ok(u64::try_from(closed).unwrap_or(u64::MAX)))
    }

    fn checks(&self, run: RunId) -> impl Future<Output = Result<Vec<Check>, StoreError>> + Send {
        let state = self.state();
        let checks = state
            .checks
            .iter()
            .filter(|check| check.run() == run)
            .cloned()
            .collect();
        ready(Ok(checks))
    }

    fn link_derivations(
        &self,
        links: &[(CheckId, &str)],
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let mut state = self.state();
        for &(check, drv) in links {
            if !state
                .links
                .iter()
                .any(|(linked, path)| *linked == check && path == drv)
            {
                state.links.push((check, String::from(drv)));
            }
        }
        ready(Ok(()))
    }

    fn linked_derivations(
        &self,
        check: CheckId,
    ) -> impl Future<Output = Result<Vec<String>, StoreError>> + Send {
        let state = self.state();
        let drvs = state
            .links
            .iter()
            .filter(|(linked, _)| *linked == check)
            .map(|(_, drv)| drv.clone())
            .collect();
        ready(Ok(drvs))
    }

    fn append_log(
        &self,
        run: RunId,
        lines: &[NewLogLine<'_>],
    ) -> impl Future<Output = Result<i64, StoreError>> + Send {
        let mut state = self.state();
        let first = state.last_line + 1;
        for line in lines {
            state.last_line += 1;
            let stored = LogLine::new(
                state.last_line,
                String::from(line.origin().key()),
                String::from(line.text()),
            );
            state.log.push((run, stored));
        }
        ready(Ok(first))
    }

    fn log(
        &self,
        run: RunId,
        origins: &[LogOrigin<'_>],
    ) -> impl Future<Output = Result<Vec<LogLine>, StoreError>> + Send {
        let state = self.state();
        let lines = state
            .log
            .iter()
            .filter(|(line_run, line)| {
                *line_run == run && (origins.is_empty() || origins.contains(&line.origin()))
            })
            .map(|(_, line)| line.clone())
            .collect();
        ready(Ok(lines))
    }

    fn record_push<'a>(
        &'a self,
        run: RunId,
        push: &'a PushRecord,
    ) -> impl Future<Output = Result<(), StoreError>> + Send + 'a {
        self.state().pushes.push((run, push.clone()));
        ready(Ok(()))
    }

    fn pushes(
        &self,
        run: RunId,
    ) -> impl Future<Output = Result<Vec<PushRecord>, StoreError>> + Send {
        let pushes = self
            .state()
            .pushes
            .iter()
            .filter(|(of, _)| *of == run)
            .map(|(_, push)| push.clone())
            .collect();
        ready(Ok(pushes))
    }

    fn deployments<'a>(
        &'a self,
        repo: &'a RepoName,
        before: Option<i64>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<DeploymentRecord>, StoreError>> + Send + 'a {
        let state = self.state();
        let records = state
            .outbox
            .iter()
            .rev()
            .filter(|queued| matches!(queued.delivery.target(), Target::Deploy(_)))
            .filter(|queued| before.is_none_or(|before| queued.delivery.id() < before))
            .filter(|queued| queued.delivery.payload().repo() == repo.as_str())
            .filter_map(|queued| {
                let payload = queued.delivery.payload();
                let deployment = payload.deployment()?.clone();
                Some(DeploymentRecord::new(
                    queued.delivery.id(),
                    payload.run(),
                    String::from(payload.commit()),
                    queued.created_at,
                    queued.state,
                    queued.delivery.attempts(),
                    queued.last_error.clone(),
                    deployment,
                ))
            })
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect();
        ready(Ok(records))
    }

    fn check_counts<'a>(
        &'a self,
        runs: &'a [RunId],
    ) -> impl Future<Output = Result<Vec<(RunId, CheckStatus, u32)>, StoreError>> + Send + 'a {
        let state = self.state();
        let mut counts: Vec<(RunId, CheckStatus, u32)> = Vec::new();
        for check in state
            .checks
            .iter()
            .filter(|check| runs.contains(&check.run()))
        {
            match counts
                .iter_mut()
                .find(|(run, status, _)| *run == check.run() && *status == check.status())
            {
                Some((_, _, count)) => *count += 1,
                None => counts.push((check.run(), check.status(), 1)),
            }
        }
        counts.sort_by_key(|(run, status, _)| (run.get(), status.as_str()));
        ready(Ok(counts))
    }
}

#[cfg(test)]
mod tests {
    use super::MemoryRunStore;
    use crate::adapters::store_contract;

    #[tokio::test]
    async fn satisfies_the_store_contract() {
        store_contract::check(&MemoryRunStore::new()).await;
    }
}
