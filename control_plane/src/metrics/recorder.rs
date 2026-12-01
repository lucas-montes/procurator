//! The node hands what it sees to [`Recorder`]; [`run`] writes it to the
//! store off the node's loop and prunes old history.
//! Why a channel: the node answers workers and must never wait on disk.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::{Receiver, Sender, channel};

use super::sample::{HostSample, VmSample};
use super::store::Store;

/// Records queued before new ones are dropped (with a warning).
const QUEUE: usize = 1024;
/// How often old history is pruned.
const PRUNE_EVERY: Duration = Duration::from_secs(300);

/// What the node reports.
#[derive(Debug)]
enum Record {
    Heartbeat {
        worker: String,
        host: HostSample,
        vms: Vec<VmSample>,
    },
    Generation {
        generation: u64,
        repo: Option<String>,
        run: Option<i64>,
        commit: String,
        intent: String,
    },
    Event {
        kind: &'static str,
        worker: String,
        vm: Option<String>,
        generation: Option<u64>,
        detail: Option<String>,
    },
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

    /// One heartbeat of `worker`.
    pub fn heartbeat(&self, worker: &str, host: HostSample, vms: &[VmSample]) {
        self.send(Record::Heartbeat {
            worker: worker.to_owned(),
            host,
            vms: vms.to_vec(),
        });
    }

    /// A published generation.
    pub fn generation(
        &self,
        generation: u64,
        repo: Option<&str>,
        run: Option<i64>,
        commit: &str,
        intent: &str,
    ) {
        self.send(Record::Generation {
            generation,
            repo: repo.map(str::to_owned),
            run,
            commit: commit.to_owned(),
            intent: intent.to_owned(),
        });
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
        Record::Heartbeat { worker, host, vms } => {
            store.record_host(&worker, host, at).await?;
            for vm in &vms {
                store.record_vm(&worker, vm, at).await?;
            }
        }
        Record::Generation {
            generation,
            repo,
            run,
            commit,
            intent,
        } => {
            store
                .record_generation(generation, repo.as_deref(), run, &commit, &intent, at)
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
    }
    Ok(())
}
