//! What runs next (decision `../../../context/decisions/deployment-pipeline.md`
//! P2): after each install, register, heartbeat and command outcome, the
//! node plans from the current files, the ledger and what heartbeats say
//! runs, and dispatches the steps it may run now.
//!
//! - **Order:** steps go out in plan order, one at a time per VM.
//! - **Bound:** at most `commands_in_flight` per worker.
//! - **Sessions:** a worker that has not registered on a live connection
//!   gets nothing.
//! - **Moves:** the old copy is deleted only once the new one is applied.
//! - **Retries:** `failed` backs off per VM; `busy` and a call lost with
//!   its connection are retried at the next plan.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use capnp::any_pointer;
use capnp::message::ReaderOptions;
use commands::common_capnp::{command, heartbeat, registration};
use deployment::{Ceiling, Cluster, ClusterError, Effect, Model, Status, Step, Worker};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::executor::{Dispatch, Outcome};
use super::ledger::{Change, Ledger, LedgerFileError};
use crate::deployments::DeploymentsConfig;

/// The first wait after a failure; it doubles per failure.
const BACKOFF: Duration = Duration::from_secs(2);
/// The longest wait between retries of one VM.
const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// What the plan reads, borrowed from the node.
pub struct Inputs<'a> {
    /// Each scope's current file: (store path, text).
    files: Vec<(&'a str, &'a str)>,
    /// Each declared worker, with its last registration message.
    workers: Vec<(&'a str, Option<&'a [u8]>)>,
    /// Each worker's last heartbeat message.
    heartbeats: Vec<&'a [u8]>,
}

impl<'a> Inputs<'a> {
    pub fn new(
        files: Vec<(&'a str, &'a str)>,
        workers: Vec<(&'a str, Option<&'a [u8]>)>,
        heartbeats: Vec<&'a [u8]>,
    ) -> Self {
        Self {
            files,
            workers,
            heartbeats,
        }
    }
}

/// Something worth an event in the history.
#[derive(Debug)]
pub struct Note {
    kind: &'static str,
    worker: String,
    vm: Option<String>,
    detail: Option<String>,
}

impl Note {
    /// `vm_missing`, `vm_orphan`, `plan_applied` or `command_failed`.
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn worker(&self) -> &str {
        &self.worker
    }

    pub fn vm(&self) -> Option<&str> {
        self.vm.as_deref()
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

/// A dispatched step waiting for its outcome.
#[derive(Debug)]
struct Pending {
    id: u64,
    worker: String,
    /// The VM's key.
    key: String,
    change: Change,
}

/// A step on its way to the executor, with the current file its change
/// needs kept: (store path, text).
struct Outgoing<'a> {
    pending: Pending,
    command: Vec<u8>,
    file: Option<(&'a str, &'a str)>,
}

/// The wait before a VM's next command, after failures.
#[derive(Debug)]
struct Backoff {
    worker: String,
    key: String,
    failures: u32,
    until: Instant,
}

/// The node's reconciler: ledger, in-flight steps, backoff.
#[derive(Debug)]
pub struct Reconciler {
    ledger: Ledger,
    /// Where the ledger is persisted.
    ledger_path: PathBuf,
    dispatch: UnboundedSender<Dispatch>,
    /// Commands in flight per worker, at most.
    limit: usize,
    /// Workers with a live session.
    connected: BTreeSet<String>,
    /// Workers an operator cordoned: no VM is created there (`Master.cordon`).
    /// Kept in memory: a restart clears it.
    cordoned: BTreeSet<String>,
    pending: Vec<Pending>,
    backoff: Vec<Backoff>,
    next_id: u64,
    /// Whether the last plan had steps, so `plan_applied` is noted once.
    planned: bool,
    /// The VMs the last plan found missing or orphaned.
    drift: Vec<Drift>,
    /// Why each scope the last plan held does not fit, so a held scope is
    /// logged when it starts or stops being held, not on every plan.
    held: Vec<String>,
}

/// A VM the last plan found missing on its worker, or running there
/// unrequested.
#[derive(Debug)]
pub struct Drift {
    worker: String,
    vm: String,
    missing: bool,
}

impl Drift {
    /// `vm` on `worker`: `missing` there, else running there unrequested.
    #[must_use]
    pub fn new(worker: String, vm: String, missing: bool) -> Self {
        Self {
            worker,
            vm,
            missing,
        }
    }
    #[must_use]
    pub fn worker(&self) -> &str {
        &self.worker
    }
    /// The VM's key.
    #[must_use]
    pub fn vm(&self) -> &str {
        &self.vm
    }
    /// `missing` or `orphan`.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        if self.missing { "missing" } else { "orphan" }
    }
}

impl Reconciler {
    /// The reconciler of `section`, and the commands it dispatches, for the
    /// executor on the RPC thread.
    ///
    /// # Errors
    ///
    /// When the ledger file exists but cannot be read.
    pub fn open(
        section: &DeploymentsConfig,
    ) -> Result<(Self, UnboundedReceiver<Dispatch>), LedgerFileError> {
        let (dispatch, dispatched) = unbounded_channel();
        let ledger_path = section.ledger();
        let reconciler = Self {
            ledger: Ledger::load(&ledger_path)?,
            ledger_path,
            dispatch,
            limit: usize::try_from(section.commands_in_flight().max(1)).unwrap_or(1),
            connected: BTreeSet::new(),
            cordoned: BTreeSet::new(),
            pending: Vec::new(),
            backoff: Vec::new(),
            next_id: 0,
            planned: false,
            drift: Vec::new(),
            held: Vec::new(),
        };
        Ok((reconciler, dispatched))
    }

    /// The VMs the last plan found missing or orphaned.
    #[must_use]
    pub fn drift(&self) -> &[Drift] {
        &self.drift
    }

    /// What each worker applied, as the next plan reads it.
    #[must_use]
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// `worker` registered on a live connection.
    pub fn connected(&mut self, worker: &str) {
        if !self.connected.contains(worker) {
            self.connected.insert(worker.to_owned());
        }
    }

    /// Cordons `worker` (or lifts it); false when it already was so.
    pub fn cordon(&mut self, worker: &str, cordoned: bool) -> bool {
        if cordoned {
            self.cordoned.insert(worker.to_owned())
        } else {
            self.cordoned.remove(worker)
        }
    }

    /// `worker`'s connection closed. Its calls come back lost.
    pub fn disconnected(&mut self, worker: &str) {
        self.connected.remove(worker);
    }

    /// Plans and dispatches what may run now.
    pub fn reconcile(&mut self, inputs: &Inputs<'_>) -> Vec<Note> {
        let mut current: Vec<Model<'_>> = Vec::new();
        let mut current_files: Vec<(&str, &str)> = Vec::new();
        for (path, text) in &inputs.files {
            if let Ok(model) = Model::parse(text) {
                current.push(model);
                current_files.push((path, text));
            }
        }
        let kept: Vec<(&str, Model<'_>)> = self
            .ledger
            .files()
            .filter_map(|(path, text)| Model::parse(text).ok().map(|model| (path, model)))
            .collect();
        let registrations: Vec<_> = inputs
            .workers
            .iter()
            .map(|(_, bytes)| bytes.and_then(message))
            .collect();
        let workers = workers_of(&inputs.workers, &registrations);
        let heartbeats: Vec<_> = inputs
            .heartbeats
            .iter()
            .filter_map(|b| message(b))
            .collect();
        let status = status_of(&heartbeats);
        let cluster = match Cluster::new(&current, &workers) {
            Ok(cluster) => cluster,
            Err(error) => {
                tracing::error!(%error, "the current files do not fit together; nothing reconciled");
                self.drift.clear();
                return Vec::new();
            }
        };
        note_held(&mut self.held, cluster.held());
        let applied = self.ledger.applied(&kept);
        let plan = cluster.plan(&applied, &status);
        self.drift = drift_of(&plan);
        let mut notes = Vec::new();
        if plan.is_empty() {
            if self.planned {
                notes.push(Note {
                    kind: "plan_applied",
                    worker: String::new(),
                    vm: None,
                    detail: None,
                });
            }
            self.planned = false;
            return notes;
        }
        self.planned = true;
        let now = Instant::now();
        let mut outgoing: Vec<Outgoing<'_>> = Vec::new();
        for step in plan.steps() {
            let key = step.vm().to_string();
            if self.waits(step, &key, &outgoing, now) {
                continue;
            }
            let command = match encode(step) {
                Ok(command) => command,
                Err(error) => {
                    tracing::error!(%error, worker = step.worker(), vm = %key, "step not encoded");
                    continue;
                }
            };
            let (change, file) = change_of(step, &current, &current_files, &kept);
            if step.missing() || step.orphan() {
                notes.push(Note {
                    kind: if step.missing() {
                        "vm_missing"
                    } else {
                        "vm_orphan"
                    },
                    worker: step.worker().to_owned(),
                    vm: Some(key.clone()),
                    detail: None,
                });
            }
            self.next_id += 1;
            outgoing.push(Outgoing {
                pending: Pending {
                    id: self.next_id,
                    worker: step.worker().to_owned(),
                    key,
                    change,
                },
                command,
                file,
            });
        }
        drop(plan);
        drop(applied);
        drop(kept);
        self.send(outgoing);
        notes
    }

    /// Whether `step` (on VM `key`) has to wait: its worker has no session
    /// or is at its bound, its VM has a command in flight or is backing
    /// off, or it deletes a moved VM whose new copy is not applied yet.
    fn waits(&self, step: &Step<'_>, key: &str, outgoing: &[Outgoing<'_>], now: Instant) -> bool {
        let worker = step.worker();
        let same = |other_worker: &str, other_key: &str| other_worker == worker && other_key == key;
        let in_flight = self
            .pending
            .iter()
            .chain(outgoing.iter().map(|o| &o.pending));
        !self.connected.contains(worker)
            || in_flight.clone().any(|p| same(&p.worker, &p.key))
            || self
                .backoff
                .iter()
                .any(|b| same(&b.worker, &b.key) && b.until > now)
            || in_flight.filter(|p| p.worker == worker).count() >= self.limit
            || (self.cordoned.contains(worker) && matches!(step.effect(), Effect::Created { .. }))
            || (step.moved()
                && matches!(step.effect(), Effect::Deleted)
                && !self.ledger.elsewhere(key, worker))
    }

    /// Hands `outgoing` to the executor, keeping the files their changes
    /// name.
    fn send(&mut self, outgoing: Vec<Outgoing<'_>>) {
        for Outgoing {
            pending,
            command,
            file,
        } in outgoing
        {
            if let Some((path, text)) = file {
                self.ledger.keep(path, text);
            }
            let dispatch = Dispatch::new(pending.id, pending.worker.clone(), command);
            if self.dispatch.send(dispatch).is_err() {
                tracing::error!("the command executor is gone; nothing dispatched");
                return;
            }
            self.pending.push(pending);
        }
    }

    /// Applies the outcome of dispatched command `id`.
    pub fn settle(&mut self, id: u64, outcome: Outcome) -> Vec<Note> {
        let Some(index) = self.pending.iter().position(|p| p.id == id) else {
            return Vec::new();
        };
        let pending = self.pending.swap_remove(index);
        let same = |b: &Backoff| b.worker == pending.worker && b.key == pending.key;
        match outcome {
            Outcome::Applied => {
                self.backoff.retain(|b| !same(b));
                let pinned: Vec<&str> = self
                    .pending
                    .iter()
                    .filter_map(|p| p.change.path())
                    .collect();
                self.ledger
                    .record(&pending.worker, &pending.key, pending.change, &pinned);
                if let Err(error) = self.ledger.save(&self.ledger_path) {
                    tracing::error!(%error, "ledger not saved");
                }
                Vec::new()
            }
            Outcome::Failed(detail) => {
                let now = Instant::now();
                match self.backoff.iter_mut().find(|b| same(b)) {
                    Some(backoff) => {
                        backoff.failures = backoff.failures.saturating_add(1);
                        backoff.until = now + wait(backoff.failures);
                    }
                    None => self.backoff.push(Backoff {
                        worker: pending.worker.clone(),
                        key: pending.key.clone(),
                        failures: 1,
                        until: now + wait(1),
                    }),
                }
                tracing::warn!(
                    worker = pending.worker,
                    vm = pending.key,
                    detail,
                    "command failed"
                );
                vec![Note {
                    kind: "command_failed",
                    worker: pending.worker,
                    vm: Some(pending.key),
                    detail: Some(detail),
                }]
            }
            Outcome::Busy => Vec::new(),
            Outcome::Lost(error) => {
                tracing::info!(
                    worker = pending.worker,
                    vm = pending.key,
                    error,
                    "command lost; resent at the next plan"
                );
                Vec::new()
            }
        }
    }
}

/// Each declared worker, read from its registration; a worker that has not
/// registered can grow nothing live.
fn workers_of<'w>(
    declared: &[(&'w str, Option<&[u8]>)],
    registrations: &'w [Option<capnp::message::Reader<capnp::serialize::BufferSegments<&[u8]>>>],
) -> Vec<Worker<'w>> {
    declared
        .iter()
        .zip(registrations)
        .map(|((id, _), registration)| {
            registration
                .as_ref()
                .and_then(|message| message.get_root::<registration::Reader<'_>>().ok())
                .and_then(|root| Worker::read(root).ok())
                .unwrap_or_else(|| Worker::new(id, Ceiling::new(0, 0)))
        })
        .collect()
}

/// What the heartbeats say runs.
fn status_of<'m>(
    heartbeats: &'m [capnp::message::Reader<capnp::serialize::BufferSegments<&[u8]>>],
) -> Status<'m> {
    let mut status = Status::new();
    for heartbeat in heartbeats {
        if let Ok(root) = heartbeat.get_root::<heartbeat::Reader<'_>>() {
            // Why: a heartbeat that no longer reads adds nothing.
            let _ = status.read(root);
        }
    }
    status
}

/// The wait after `failures` failures in a row.
fn wait(failures: u32) -> Duration {
    BACKOFF
        .saturating_mul(2_u32.saturating_pow(failures.saturating_sub(1)))
        .min(MAX_BACKOFF)
}

/// One stored message, framed as `capnp::serialize::write_message` wrote it.
fn message(
    bytes: &[u8],
) -> Option<capnp::message::Reader<capnp::serialize::BufferSegments<&[u8]>>> {
    capnp::serialize::read_message_from_flat_slice(&mut &bytes[..], ReaderOptions::new()).ok()
}

/// `step` as a serialized `Common.Command` message.
pub fn encode(step: &Step<'_>) -> Result<Vec<u8>, capnp::Error> {
    let mut message = capnp::message::Builder::new_default();
    step.encode(message.init_root::<command::Builder<'_, any_pointer::Owned>>())?;
    let mut bytes = Vec::new();
    capnp::serialize::write_message(&mut bytes, &message)?;
    Ok(bytes)
}

/// The ledger change `step` makes once applied, and the current file it
/// needs kept: (store path, text).
fn change_of<'a>(
    step: &Step<'_>,
    current: &[Model<'_>],
    current_paths: &[(&'a str, &'a str)],
    kept: &[(&str, Model<'_>)],
) -> (Change, Option<(&'a str, &'a str)>) {
    // Why by address: the step points into one of these models.
    let file_of = |model: &Model<'_>| -> (String, Option<(&'a str, &'a str)>) {
        if let Some(index) = current.iter().position(|m| std::ptr::eq(m, model)) {
            let (path, text) = current_paths[index];
            return (path.to_owned(), Some((path, text)));
        }
        let path = kept
            .iter()
            .find(|(_, m)| std::ptr::eq(m, model))
            .map_or_else(String::new, |(path, _)| (*path).to_owned());
        (path, None)
    };
    match step.effect() {
        Effect::Created { model, vm } => {
            let (path, file) = file_of(model);
            let key = step.vm();
            let services = model
                .services()
                .filter(|service| service.vm() == key)
                .map(|service| service.name().to_owned())
                .collect();
            (
                Change::Created {
                    path,
                    vm: vm.to_owned(),
                    services,
                },
                file,
            )
        }
        Effect::Resized { model, vm } => {
            let (path, file) = file_of(model);
            (
                Change::Resized {
                    path,
                    vm: vm.to_owned(),
                },
                file,
            )
        }
        Effect::Deleted => (Change::Deleted, None),
        Effect::Service { model, service, .. } => {
            let (path, file) = file_of(model);
            (
                Change::Service {
                    path,
                    service: service.to_owned(),
                },
                file,
            )
        }
        Effect::Stopped { service } => (
            Change::Stopped {
                service: service.to_owned(),
            },
            None,
        ),
    }
}

/// Logs the scopes `held` when they differ from `known`, the last plan's:
/// a held scope's VMs are left as they are while the others carry on.
fn note_held(known: &mut Vec<String>, held: &[ClusterError<'_>]) {
    let same = held.len() == known.len()
        && held
            .iter()
            .zip(known.iter())
            .all(|(error, text)| error.to_string() == *text);
    if same {
        return;
    }
    *known = held.iter().map(ToString::to_string).collect();
    for error in known.iter() {
        tracing::error!(%error, "scope held: its VMs are left as they are");
    }
    if known.is_empty() {
        tracing::info!("no scope held");
    }
}

/// The VMs `plan` finds missing or orphaned.
fn drift_of(plan: &deployment::Plan<'_>) -> Vec<Drift> {
    plan.steps()
        .iter()
        .filter(|step| step.missing() || step.orphan())
        .map(|step| Drift {
            worker: step.worker().to_owned(),
            vm: step.vm().to_string(),
            missing: step.missing(),
        })
        .collect()
}
