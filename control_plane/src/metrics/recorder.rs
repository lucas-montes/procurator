//! The node hands what it sees to [`Recorder`]; [`run`] writes it to the
//! store off the node's loop and prunes old history.
//! Why a channel: the node answers workers and must never wait on disk.

use crate::incidents::{Change, Incident};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::{Receiver, Sender, channel};

use super::sample::Measured;
use super::store::Store;

/// Records queued before new ones are dropped (with a warning).
const QUEUE: usize = 1024;
/// How often old history is pruned.
const PRUNE_EVERY: Duration = Duration::from_secs(300);

/// What the node reports.
#[derive(Debug)]
enum Record {
    Measured {
        worker: String,
        measured: Box<Measured>,
    },
    Generation {
        scope: String,
        generation: u64,
        revision: String,
        path: String,
    },
    Event {
        kind: &'static str,
        worker: String,
        vm: Option<String>,
        generation: Option<u64>,
        detail: Option<String>,
    },
    Incident(Change),
}

/// The node's side of the metrics module.
#[derive(Debug, Clone)]
pub struct Recorder {
    tx: Sender<Record>,
}

/// A recorder and the receiver [`run`] drains.
fn channel_pair() -> (Recorder, RecordReceiver) {
    let (tx, rx) = channel(QUEUE);
    (Recorder { tx }, RecordReceiver { rx })
}

/// What [`run`] reads.
#[derive(Debug)]
struct RecordReceiver {
    rx: Receiver<Record>,
}

impl Recorder {
    /// A new recorder writing to `store` from a task of its own.
    #[must_use]
    pub fn spawn(store: Store) -> Self {
        let (recorder, receiver) = channel_pair();
        tokio::spawn(run(store, receiver));
        recorder
    }

    fn send(&self, record: Record) {
        if self.tx.try_send(record).is_err() {
            tracing::warn!("metrics queue full or closed; a record was dropped");
        }
    }

    /// One sample pulled from `worker`: its host, VMs, services and events.
    pub fn measured(&self, worker: &str, measured: Measured) {
        self.send(Record::Measured {
            worker: worker.to_owned(),
            measured: Box::new(measured),
        });
    }

    /// Generation `generation` of `scope` (`project/environment`) became
    /// current: the deployment file at `path`, built from `revision`.
    pub fn generation(&self, scope: &str, generation: u64, revision: &str, path: &str) {
        self.send(Record::Generation {
            scope: scope.to_owned(),
            generation,
            revision: revision.to_owned(),
            path: path.to_owned(),
        });
    }

    /// An incident opened or resolved (`incidents.rs`).
    pub fn incident(&self, change: Change) {
        self.send(Record::Incident(change));
    }

    /// A change: `vm_failed`, `vm_running`, `vm_gone`, `worker_unhealthy`, …
    pub fn event(
        &self,
        kind: &'static str,
        worker: &str,
        vm: Option<&str>,
        generation: Option<u64>,
        detail: Option<&str>,
    ) {
        self.send(Record::Event {
            kind,
            worker: worker.to_owned(),
            vm: vm.map(str::to_owned),
            generation,
            detail: detail.map(str::to_owned),
        });
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Writes records to `store` until every [`Recorder`] is gone, pruning on
/// the way.
async fn run(store: Store, mut receiver: RecordReceiver) {
    let mut prune = tokio::time::interval(PRUNE_EVERY);
    loop {
        tokio::select! {
            record = receiver.rx.recv() => {
                let Some(record) = record else { return };
                if let Err(error) = write(&store, record).await {
                    tracing::warn!(%error, "metrics record not stored");
                }
            }
            _ = prune.tick() => match store.prune(now()).await {
                Ok(removed) => tracing::debug!(removed, "metrics pruned"),
                Err(error) => tracing::warn!(%error, "metrics prune failed"),
            },
        }
    }
}

async fn write(store: &Store, record: Record) -> Result<(), super::store::StoreError> {
    let at = now();
    match record {
        Record::Measured { worker, measured } => {
            // Why the worker's time: samples pulled late belong where taken.
            let at = measured.at();
            store.record_host(&worker, measured.host(), at).await?;
            for vm in measured.vms() {
                store.record_vm(&worker, vm, at).await?;
            }
            for service in measured.services() {
                store.record_service(&worker, service, at).await?;
            }
            for event in measured.events() {
                let detail = match (event.service(), event.detail()) {
                    ("", detail) => String::from(detail),
                    (service, "") => String::from(service),
                    (service, detail) => format!("{service}: {detail}"),
                };
                let vm = (!event.vm().is_empty()).then_some(event.vm());
                let detail = (!detail.is_empty()).then_some(detail.as_str());
                store
                    .record_event(event.kind(), &worker, vm, None, detail, event.at())
                    .await?;
            }
        }
        Record::Generation {
            scope,
            generation,
            revision,
            path,
        } => {
            store
                .record_generation(&scope, generation, &revision, &path, at)
                .await?;
        }
        Record::Event {
            kind,
            worker,
            vm,
            generation,
            detail,
        } => {
            store
                .record_event(
                    kind,
                    &worker,
                    vm.as_deref(),
                    generation,
                    detail.as_deref(),
                    at,
                )
                .await?;
        }
        Record::Incident(Change::Opened(incident)) => {
            store.open_incident(&incident).await?;
            let subject = incident.subject();
            store
                .record_event(
                    "incident_opened",
                    subject.worker(),
                    Some(subject.vm()),
                    None,
                    Some(&incident_detail(&incident)),
                    at,
                )
                .await?;
        }
        Record::Incident(Change::Resolved(incident, resolved_at)) => {
            let subject = incident.subject();
            store.resolve_incident(subject, resolved_at).await?;
            store
                .record_event(
                    "incident_resolved",
                    subject.worker(),
                    Some(subject.vm()),
                    None,
                    Some(&incident_detail(&incident)),
                    at,
                )
                .await?;
        }
    }
    Ok(())
}

/// An incident's event detail: `service: cause`, or the cause for a VM.
fn incident_detail(incident: &Incident) -> String {
    match incident.subject().service() {
        "" => String::from(incident.cause()),
        service => format!("{service}: {}", incident.cause()),
    }
}
