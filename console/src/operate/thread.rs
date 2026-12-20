//! Runs operator commands against the control plane on a thread of its
//! own. Why: Cap'n Proto clients are `!Send` (as the atlas thread), and a
//! 30-second capture must not hold up the map's refresh. Each command dials
//! its own connection: commands are rare, and a broken connection then
//! never outlives one of them. Worker commands go through the control
//! plane's `getWorker`, never to a worker directly.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::time::Duration;

use capnp::any_pointer;
use commands::{common_capnp, master_capnp, worker_capnp};
use tokio::sync::{mpsc, oneshot};

use crate::atlas::dial;

/// Longest a command may take: a capture runs up to 60 s.
const TIMEOUT: Duration = Duration::from_secs(90);
/// Journal entries a `logs` command reads.
const LOG_LINES: u32 = 200;
/// Largest capture asked for.
const CAPTURE_BYTES: u32 = 16 * 1024 * 1024;

/// One command, its target already resolved (`super::resolve`).
#[derive(Debug)]
pub enum Call {
    PauseVm {
        worker: String,
        key: String,
    },
    ResumeVm {
        worker: String,
        key: String,
    },
    SnapshotVm {
        worker: String,
        key: String,
    },
    BackupDisk {
        worker: String,
        key: String,
    },
    Logs {
        worker: String,
        key: String,
        service: String,
    },
    /// A read, not a command: a page of the VM's journal as JSON.
    ReadLogs {
        worker: String,
        key: String,
        service: String,
        after: Option<u64>,
    },
    Capture {
        worker: String,
        key: String,
        seconds: u32,
    },
    Filter {
        worker: String,
        key: String,
        peer: String,
        throttle: Option<u32>,
        seconds: u32,
    },
    RestartService {
        scope: (String, String),
        vm: String,
        service: String,
    },
    RecreateVm {
        scope: (String, String),
        vm: String,
    },
    Cordon {
        worker: String,
        cordoned: bool,
    },
    Drain {
        worker: String,
    },
    PauseScope {
        scope: (String, String),
        paused: bool,
    },
    RollbackPlan {
        scope: (String, String),
        generation: u64,
    },
    Rollback {
        scope: (String, String),
        generation: u64,
    },
    Trace {
        trace_id: String,
    },
}

/// What a command answered.
#[derive(Debug)]
pub enum Output {
    Text(String),
    File { name: String, bytes: Vec<u8> },
}

struct Request {
    call: Call,
    reply: oneshot::Sender<Result<Output, String>>,
}

/// Sends commands to the command thread.
#[derive(Clone)]
pub struct Operator {
    requests: mpsc::UnboundedSender<Request>,
}

impl Operator {
    /// Starts the thread; none without a control plane address.
    ///
    /// # Errors
    ///
    /// When the thread can't start.
    pub fn spawn(master: Option<SocketAddr>) -> std::io::Result<Option<Self>> {
        let Some(addr) = master else {
            return Ok(None);
        };
        let (requests, mut received) = mpsc::unbounded_channel::<Request>();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name(String::from("operate"))
            .spawn(move || {
                tokio::task::LocalSet::new().block_on(&runtime, async move {
                    while let Some(Request { call, reply }) = received.recv().await {
                        tokio::task::spawn_local(async move {
                            let done = match tokio::time::timeout(TIMEOUT, run(addr, call)).await {
                                Ok(done) => done,
                                Err(_) => Err(String::from("no answer in time")),
                            };
                            let _ = reply.send(done);
                        });
                    }
                });
            })?;
        Ok(Some(Self { requests }))
    }

    /// Runs `call` and waits for its answer.
    ///
    /// # Errors
    ///
    /// What the control plane or the worker answered, or why there was no
    /// answer.
    pub async fn run(&self, call: Call) -> Result<Output, String> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(Request { call, reply })
            .map_err(|_| String::from("the command thread stopped"))?;
        answer
            .await
            .map_err(|_| String::from("the command thread dropped the command"))?
    }
}

/// A reply's `result :Common.Result(Text, Text)`, read.
macro_rules! text_of {
    ($response:expr) => {
        text_result(
            $response
                .get()
                .map_err(failed)?
                .get_result()
                .map_err(failed)?,
        )
    };
}

fn failed(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A `Common.Result(Text, Text)` as a Rust result.
fn text_result(
    result: common_capnp::result::Reader<'_, capnp::text::Owned, capnp::text::Owned>,
) -> Result<String, String> {
    match result.which().map_err(failed)? {
        common_capnp::result::Which::Ok(text) => {
            Ok(text.map_err(failed)?.to_string().map_err(failed)?)
        }
        common_capnp::result::Which::Err(text) => {
            Err(text.map_err(failed)?.to_string().map_err(failed)?)
        }
    }
}

async fn worker(
    master: &master_capnp::master::Client<any_pointer::Owned>,
    id: &str,
) -> Result<worker_capnp::worker::Client<any_pointer::Owned>, String> {
    let mut request = master.get_worker_request();
    request.get().set_worker_id(id);
    let response = request.send().promise.await.map_err(failed)?;
    response.get().map_err(failed)?.get_worker().map_err(failed)
}

async fn run(addr: SocketAddr, call: Call) -> Result<Output, String> {
    let (master, _) = dial(addr)
        .await
        .map_err(|error| format!("control plane unreachable: {error}"))?;
    match call {
        Call::PauseVm { worker: id, key } => {
            let mut request = worker(&master, &id).await?.pause_vm_request();
            request.get().set_id(key.as_str());
            request.send().promise.await.map_err(failed)?;
            Ok(Output::Text(format!("{key} paused")))
        }
        Call::ResumeVm { worker: id, key } => {
            let mut request = worker(&master, &id).await?.resume_vm_request();
            request.get().set_id(key.as_str());
            request.send().promise.await.map_err(failed)?;
            Ok(Output::Text(format!("{key} resumed")))
        }
        Call::SnapshotVm { worker: id, key } => {
            let mut request = worker(&master, &id).await?.snapshot_vm_request();
            request.get().set_id(key.as_str());
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response).map(Output::Text)
        }
        Call::BackupDisk { worker: id, key } => {
            let mut request = worker(&master, &id).await?.backup_disk_request();
            request.get().set_id(key.as_str());
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response).map(Output::Text)
        }
        Call::Logs {
            worker: id,
            key,
            service,
        } => logs(&worker(&master, &id).await?, &key, &service).await,
        Call::ReadLogs {
            worker: id,
            key,
            service,
            after,
        } => read_logs(&worker(&master, &id).await?, &key, &service, after).await,
        Call::Capture {
            worker: id,
            key,
            seconds,
        } => capture(&worker(&master, &id).await?, &key, seconds).await,
        Call::Filter {
            worker: id,
            key,
            peer,
            throttle,
            seconds,
        } => {
            let mut request = worker(&master, &id).await?.filter_flow_request();
            let mut params = request.get();
            params.set_id(key.as_str());
            params.set_peer(peer.as_str());
            params.set_seconds(seconds);
            match throttle {
                Some(kbytes) => {
                    params.set_action(worker_capnp::FlowAction::Throttle);
                    params.set_rate_kbytes(kbytes);
                }
                None => params.set_action(worker_capnp::FlowAction::Block),
            }
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response).map(Output::Text)
        }
        other => master_call(&master, other).await,
    }
}

/// Commands the control plane answers itself.
async fn master_call(
    master: &master_capnp::master::Client<any_pointer::Owned>,
    call: Call,
) -> Result<Output, String> {
    let text = match call {
        Call::RestartService { scope, vm, service } => {
            let mut request = master.restart_service_request();
            let mut params = request.get();
            params.set_project(scope.0.as_str());
            params.set_environment(scope.1.as_str());
            params.set_vm(vm.as_str());
            params.set_service(service.as_str());
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response)?
        }
        Call::RecreateVm { scope, vm } => {
            let mut request = master.recreate_vm_request();
            let mut params = request.get();
            params.set_project(scope.0.as_str());
            params.set_environment(scope.1.as_str());
            params.set_vm(vm.as_str());
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response)?
        }
        Call::Cordon { worker, cordoned } => {
            let mut request = master.cordon_request();
            request.get().set_worker_id(worker.as_str());
            request.get().set_cordoned(cordoned);
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response)?
        }
        Call::Drain { worker } => {
            let mut request = master.drain_request();
            request.get().set_worker_id(worker.as_str());
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response)?
        }
        Call::PauseScope { scope, paused } => {
            let mut request = master.pause_scope_request();
            let mut params = request.get();
            params.set_project(scope.0.as_str());
            params.set_environment(scope.1.as_str());
            params.set_paused(paused);
            let response = request.send().promise.await.map_err(failed)?;
            text_of!(response)?
        }
        Call::RollbackPlan { scope, generation } => {
            rollback_plan(master, &scope, generation).await?
        }
        Call::Rollback { scope, generation } => rollback(master, &scope, generation).await?,
        Call::Trace { trace_id } => trace(master, &trace_id).await?,
        other => return Err(format!("not a control plane command: {other:?}")),
    };
    Ok(Output::Text(text))
}

/// The plan rolling back to `generation` would run: `getPlan` on that
/// generation's deployment file.
async fn rollback_plan(
    master: &master_capnp::master::Client<any_pointer::Owned>,
    scope: &(String, String),
    generation: u64,
) -> Result<String, String> {
    let mut request = master.list_generations_request();
    request.get().set_project(scope.0.as_str());
    request.get().set_environment(scope.1.as_str());
    let response = request.send().promise.await.map_err(failed)?;
    let result = response
        .get()
        .map_err(failed)?
        .get_result()
        .map_err(failed)?;
    let generations = match result.which().map_err(failed)? {
        common_capnp::result::Which::Ok(list) => list.map_err(failed)?,
        common_capnp::result::Which::Err(text) => {
            return Err(text.map_err(failed)?.to_string().map_err(failed)?);
        }
    };
    let Some(found) = generations.iter().find(|g| g.get_number() == generation) else {
        return Err(format!(
            "{}/{} keeps no generation {generation}",
            scope.0, scope.1
        ));
    };
    let path = found
        .get_store_path()
        .map_err(failed)?
        .to_str()
        .map_err(failed)?;
    let mut request = master.get_plan_request();
    request.get().set_store_path(path);
    let response = request.send().promise.await.map_err(failed)?;
    let plan = text_of!(response)?;
    // Why filter: the plan is the whole cluster's; other scopes' pending
    // steps run anyway and aren't this rollback's.
    let suffix = format!(".{}.{}", scope.1, scope.0);
    let mut text = format!(
        "Rolling back {}/{} to generation {generation} would run:",
        scope.0, scope.1
    );
    let mut others = 0;
    let mut own = 0;
    for line in plan.lines().filter(|line| !line.trim().is_empty()) {
        if line.split_whitespace().any(|word| word.ends_with(&suffix)) {
            own += 1;
            let _ = write!(text, "\n{line}");
        } else {
            others += 1;
        }
    }
    if own == 0 {
        text.push_str("\nnothing: the scope already matches");
    }
    if others > 0 {
        let _ = write!(text, "\n({others} steps of other scopes pend as well)");
    }
    Ok(text)
}

/// A page of the VM's journal: after `after`, or the newest `LOG_LINES`
/// when none.
async fn log_page(
    worker: &worker_capnp::worker::Client<any_pointer::Owned>,
    key: &str,
    service: &str,
    after: Option<u64>,
) -> Result<
    capnp::capability::Response<worker_capnp::worker::read_logs_results::Owned<any_pointer::Owned>>,
    String,
> {
    let after = if let Some(after) = after {
        after
    } else {
        // Why the newest: `after` 0 reads from the oldest kept, so read twice.
        let mut request = worker.read_logs_request();
        request.get().set_id(key);
        request.get().set_limit(u32::MAX);
        request.get().set_service(service);
        let response = request.send().promise.await.map_err(failed)?;
        let next = response.get().map_err(failed)?.get_next();
        next.saturating_sub(u64::from(LOG_LINES) + 1)
    };
    let mut request = worker.read_logs_request();
    request.get().set_id(key);
    request.get().set_after(after);
    request.get().set_limit(LOG_LINES);
    request.get().set_service(service);
    request.send().promise.await.map_err(failed)
}

async fn logs(
    worker: &worker_capnp::worker::Client<any_pointer::Owned>,
    key: &str,
    service: &str,
) -> Result<Output, String> {
    let response = log_page(worker, key, service, None).await?;
    let mut text = String::new();
    for entry in response
        .get()
        .map_err(failed)?
        .get_entries()
        .map_err(failed)?
    {
        let at = chrono::DateTime::from_timestamp_micros(entry.get_at())
            .map_or_default(|at| at.format("%H:%M:%S").to_string());
        let unit = entry.get_unit().map_err(failed)?.to_str().map_err(failed)?;
        let message = entry
            .get_message()
            .map_err(failed)?
            .to_str()
            .map_err(failed)?;
        let _ = writeln!(text, "{at} {unit}: {message}");
    }
    if text.is_empty() {
        text.push_str("no log lines kept");
    }
    Ok(Output::Text(text))
}

/// One journal entry, as the atlas's log view reads it.
#[derive(serde::Serialize)]
struct EntryView<'a> {
    seq: u64,
    /// Microseconds since the epoch.
    at_us: i64,
    unit: &'a str,
    priority: u8,
    message: &'a str,
}

#[derive(serde::Serialize)]
struct PageView<'a> {
    entries: Vec<EntryView<'a>>,
    next: u64,
    dropped: bool,
}

/// A page of the VM's journal as JSON (`/api/logs/vm`).
async fn read_logs(
    worker: &worker_capnp::worker::Client<any_pointer::Owned>,
    key: &str,
    service: &str,
    after: Option<u64>,
) -> Result<Output, String> {
    let response = log_page(worker, key, service, after).await?;
    let page = response.get().map_err(failed)?;
    let list = page.get_entries().map_err(failed)?;
    let mut entries = Vec::with_capacity(list.len() as usize);
    for entry in list {
        entries.push(EntryView {
            seq: entry.get_seq(),
            at_us: entry.get_at(),
            unit: entry.get_unit().map_err(failed)?.to_str().map_err(failed)?,
            priority: entry.get_priority(),
            message: entry
                .get_message()
                .map_err(failed)?
                .to_str()
                .map_err(failed)?,
        });
    }
    let view = PageView {
        entries,
        next: page.get_next(),
        dropped: page.get_dropped(),
    };
    serde_json::to_string(&view)
        .map(Output::Text)
        .map_err(failed)
}

async fn trace(
    master: &master_capnp::master::Client<any_pointer::Owned>,
    trace_id: &str,
) -> Result<String, String> {
    let mut request = master.get_trace_request();
    request.get().set_trace_id(trace_id);
    let response = request.send().promise.await.map_err(failed)?;
    let result = response
        .get()
        .map_err(failed)?
        .get_result()
        .map_err(failed)?;
    let spans = match result.which().map_err(failed)? {
        common_capnp::result::Which::Ok(spans) => spans.map_err(failed)?,
        common_capnp::result::Which::Err(text) => {
            return Err(text.map_err(failed)?.to_string().map_err(failed)?);
        }
    };
    let mut text = String::new();
    for span in spans {
        let _ = writeln!(
            text,
            "{} {} {} {} {} → {} {} ms{}",
            field(span.get_vm()),
            field(span.get_service()),
            field(span.get_kind()),
            field(span.get_method()),
            field(span.get_route()),
            span.get_status(),
            span.get_duration_ms(),
            match field(span.get_peer()) {
                "" => String::new(),
                peer => format!(" (peer {peer})"),
            }
        );
    }
    if text.is_empty() {
        text = format!("no spans kept for trace {trace_id}");
    }
    Ok(text)
}

/// A span's text field, empty when unreadable.
fn field(text: capnp::Result<capnp::text::Reader<'_>>) -> &str {
    text.ok()
        .and_then(|text| text.to_str().ok())
        .unwrap_or_default()
}

async fn capture(
    worker: &worker_capnp::worker::Client<any_pointer::Owned>,
    key: &str,
    seconds: u32,
) -> Result<Output, String> {
    let mut request = worker.capture_request();
    let mut params = request.get();
    params.set_id(key);
    params.set_seconds(seconds);
    params.set_max_bytes(CAPTURE_BYTES);
    let response = request.send().promise.await.map_err(failed)?;
    let result = response
        .get()
        .map_err(failed)?
        .get_result()
        .map_err(failed)?;
    match result.which().map_err(failed)? {
        common_capnp::result::Which::Ok(bytes) => {
            let at = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
            Ok(Output::File {
                name: format!("{key}-{at}.pcap"),
                bytes: bytes.map_err(failed)?.to_vec(),
            })
        }
        common_capnp::result::Which::Err(text) => {
            Err(text.map_err(failed)?.to_string().map_err(failed)?)
        }
    }
}

async fn rollback(
    master: &master_capnp::master::Client<any_pointer::Owned>,
    scope: &(String, String),
    generation: u64,
) -> Result<String, String> {
    let mut request = master.rollback_request();
    let mut params = request.get();
    params.set_project(scope.0.as_str());
    params.set_environment(scope.1.as_str());
    params.set_generation(generation);
    let response = request.send().promise.await.map_err(failed)?;
    let result = response
        .get()
        .map_err(failed)?
        .get_result()
        .map_err(failed)?;
    match result.which().map_err(failed)? {
        common_capnp::result::Which::Ok(published) => {
            let published = published.map_err(failed)?;
            Ok(if published.get_changed() {
                format!(
                    "{}/{} is at generation {} again",
                    scope.0,
                    scope.1,
                    published.get_generation()
                )
            } else {
                format!(
                    "{}/{} already was at generation {generation}",
                    scope.0, scope.1
                )
            })
        }
        common_capnp::result::Which::Err(text) => {
            Err(text.map_err(failed)?.to_string().map_err(failed)?)
        }
    }
}
