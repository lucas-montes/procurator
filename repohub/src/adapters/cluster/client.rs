//! Cap'n Proto clients of the cluster for repohub's pages: the control
//! plane's `Master` (status and history) and each worker's `Worker` (a VM's
//! logs, which only its worker keeps).
//!
//! Why a thread of its own: Cap'n Proto clients are `!Send` and need a
//! `LocalSet`, while axum handlers run on the multi-thread runtime. The
//! thread owns the connections; handlers send it calls over a channel and
//! await the answer. Each connection is dialed on its first call, and again
//! on the next call after a transport failure, so repohub starts and serves
//! its other pages whether or not the cluster is up.

use std::net::SocketAddr;
use std::time::Duration;

use capnp::capability::FromClientHook;
use capnp::message::ReaderOptions;
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use commands::{common_capnp, master_capnp, worker_capnp};
use futures::AsyncReadExt as _;
use tokio::sync::{mpsc, oneshot};
use tokio_util::compat::TokioAsyncReadCompatExt as _;

use super::model::{
    Cluster, ClusterEvent, GenerationRecord, HostPoint, LogPage, RequestPoint, VmPoint,
};

/// Calls waiting for the thread before callers wait to send.
const QUEUE: usize = 64;
/// How long one call may take, dialing included.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClusterError {
    /// The control plane or worker can't be reached, or the connection broke.
    Unreachable(String),
    /// It answered with an error, e.g. no history kept or an unknown VM.
    Refused(String),
    /// No address for this worker in repohub's config.
    UnknownWorker(String),
    /// The client's thread is gone.
    Stopped,
}

impl std::fmt::Display for ClusterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(m) => write!(f, "unreachable: {m}"),
            Self::Refused(m) => write!(f, "refused: {m}"),
            Self::UnknownWorker(w) => write!(f, "no address for worker {w} in repohub's config"),
            Self::Stopped => write!(f, "cluster client stopped"),
        }
    }
}

impl std::error::Error for ClusterError {}

impl From<capnp::Error> for ClusterError {
    fn from(error: capnp::Error) -> Self {
        Self::Unreachable(error.to_string())
    }
}

/// Where an answer goes.
struct Reply<T> {
    tx: oneshot::Sender<Result<T, ClusterError>>,
}

impl<T> Reply<T> {
    fn send(self, answer: Result<T, ClusterError>) {
        // The caller may have given up; nothing to do then.
        let _ = self.tx.send(answer);
    }
}

/// A call to the control plane.
enum MasterCall {
    Status(Reply<Cluster>),
    Generations {
        limit: u32,
        reply: Reply<Vec<GenerationRecord>>,
    },
    Deployment {
        project: String,
        environment: String,
        generation: u64,
        reply: Reply<String>,
    },
    Events {
        since: i64,
        limit: u32,
        reply: Reply<Vec<ClusterEvent>>,
    },
    WorkerSeries {
        worker: String,
        since: i64,
        reply: Reply<Vec<HostPoint>>,
    },
    VmSeries {
        worker: String,
        vm: String,
        since: i64,
        reply: Reply<Vec<VmPoint>>,
    },
    RequestSeries {
        worker: String,
        vm: String,
        since: i64,
        reply: Reply<Vec<RequestPoint>>,
    },
}

/// One call to the thread.
enum Call {
    Master(MasterCall),
    Logs {
        worker: String,
        vm: String,
        after: u64,
        limit: u32,
        reply: Reply<LogPage>,
    },
}

/// The handlers' side of the client. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ClusterClient {
    calls: mpsc::Sender<Call>,
}

impl ClusterClient {
    /// Starts the client's thread for the control plane at `control_plane`
    /// and the workers at `workers` (id, address). Nothing is dialed until a
    /// call needs it.
    ///
    /// # Errors
    ///
    /// When the thread can't start.
    pub fn spawn(
        control_plane: SocketAddr,
        workers: Vec<(String, SocketAddr)>,
    ) -> std::io::Result<Self> {
        let (calls, rx) = mpsc::channel(QUEUE);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name(String::from("cluster-client"))
            .spawn(move || {
                // Made here: capabilities are `!Send`.
                let connections = Connections {
                    control_plane,
                    master: None,
                    workers: workers
                        .into_iter()
                        .map(|(id, addr)| WorkerSlot {
                            id,
                            addr,
                            client: None,
                        })
                        .collect(),
                };
                tokio::task::LocalSet::new().block_on(&runtime, serve(connections, rx));
            })?;
        Ok(Self { calls })
    }

    async fn call<T>(&self, call: impl FnOnce(Reply<T>) -> Call) -> Result<T, ClusterError> {
        let (tx, rx) = oneshot::channel();
        self.calls
            .send(call(Reply { tx }))
            .await
            .map_err(|_| ClusterError::Stopped)?;
        // The thread drops the reply when the call times out.
        rx.await
            .map_err(|_| ClusterError::Unreachable(String::from("no answer in time")))?
    }

    /// Every scope's current generation, and every worker and VM.
    ///
    /// # Errors
    ///
    /// When the control plane can't be reached.
    pub async fn status(&self) -> Result<Cluster, ClusterError> {
        self.call(|reply| Call::Master(MasterCall::Status(reply)))
            .await
    }

    /// The last `limit` generations published, newest first.
    ///
    /// # Errors
    ///
    /// When the control plane can't be reached or keeps no history.
    pub async fn generations(&self, limit: u32) -> Result<Vec<GenerationRecord>, ClusterError> {
        self.call(|reply| Call::Master(MasterCall::Generations { limit, reply }))
            .await
    }

    /// The deployment file of `project`/`environment`'s generation
    /// `generation`.
    ///
    /// # Errors
    ///
    /// When the control plane can't be reached, publishes nothing, or keeps
    /// no such generation.
    pub async fn deployment(
        &self,
        project: &str,
        environment: &str,
        generation: u64,
    ) -> Result<String, ClusterError> {
        self.call(|reply| {
            Call::Master(MasterCall::Deployment {
                project: String::from(project),
                environment: String::from(environment),
                generation,
                reply,
            })
        })
        .await
    }

    /// Up to `limit` changes since `since` (unix seconds), oldest first.
    ///
    /// # Errors
    ///
    /// When the control plane can't be reached or keeps no history.
    pub async fn events(&self, since: i64, limit: u32) -> Result<Vec<ClusterEvent>, ClusterError> {
        self.call(|reply| {
            Call::Master(MasterCall::Events {
                since,
                limit,
                reply,
            })
        })
        .await
    }

    /// `worker`'s host from `since` (unix seconds) to now.
    ///
    /// # Errors
    ///
    /// When the control plane can't be reached or keeps no history.
    pub async fn worker_series(
        &self,
        worker: &str,
        since: i64,
    ) -> Result<Vec<HostPoint>, ClusterError> {
        let worker = worker.to_owned();
        self.call(|reply| {
            Call::Master(MasterCall::WorkerSeries {
                worker,
                since,
                reply,
            })
        })
        .await
    }

    /// The VM `vm` on `worker` from `since` (unix seconds) to now.
    ///
    /// # Errors
    ///
    /// When the control plane can't be reached or keeps no history.
    pub async fn vm_series(
        &self,
        worker: &str,
        vm: &str,
        since: i64,
    ) -> Result<Vec<VmPoint>, ClusterError> {
        let (worker, vm) = (worker.to_owned(), vm.to_owned());
        self.call(|reply| {
            Call::Master(MasterCall::VmSeries {
                worker,
                vm,
                since,
                reply,
            })
        })
        .await
    }

    /// The requests the worker's proxy forwarded to `vm` on `worker`, from
    /// `since` (unix seconds) to now.
    ///
    /// # Errors
    ///
    /// When the control plane can't be reached or keeps no history.
    pub async fn request_series(
        &self,
        worker: &str,
        vm: &str,
        since: i64,
    ) -> Result<Vec<RequestPoint>, ClusterError> {
        let (worker, vm) = (worker.to_owned(), vm.to_owned());
        self.call(|reply| {
            Call::Master(MasterCall::RequestSeries {
                worker,
                vm,
                since,
                reply,
            })
        })
        .await
    }

    /// Up to `limit` journal entries of `vm` after `after` (0: the oldest
    /// its worker keeps), read from `worker` itself.
    ///
    /// # Errors
    ///
    /// When the worker has no address in the config, can't be reached, or
    /// doesn't run `vm`.
    pub async fn logs(
        &self,
        worker: &str,
        vm: &str,
        after: u64,
        limit: u32,
    ) -> Result<LogPage, ClusterError> {
        let (worker, vm) = (worker.to_owned(), vm.to_owned());
        self.call(|reply| Call::Logs {
            worker,
            vm,
            after,
            limit,
            reply,
        })
        .await
    }
}

/// The control plane's capability.
struct Master {
    client: master_capnp::master::Client<capnp::any_pointer::Owned>,
}

/// A worker's capability.
struct Worker {
    client: worker_capnp::worker::Client<capnp::any_pointer::Owned>,
}

/// A configured worker and its connection, once dialed.
struct WorkerSlot {
    id: String,
    addr: SocketAddr,
    client: Option<Worker>,
}

/// Every connection the thread owns.
struct Connections {
    control_plane: SocketAddr,
    master: Option<Master>,
    workers: Vec<WorkerSlot>,
}

/// Dials `addr` and drives the connection on the thread's `LocalSet`.
async fn dial<C: FromClientHook>(addr: SocketAddr) -> Result<C, ClusterError> {
    let unreachable = |err: std::io::Error| ClusterError::Unreachable(format!("{addr}: {err}"));
    let stream = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(unreachable)?;
    stream.set_nodelay(true).map_err(unreachable)?;
    let (reader, writer) = stream.compat().split();
    let network = twoparty::VatNetwork::new(
        futures::io::BufReader::new(reader),
        futures::io::BufWriter::new(writer),
        rpc_twoparty_capnp::Side::Client,
        ReaderOptions::default(),
    );
    let mut rpc_system = RpcSystem::new(Box::new(network), None);
    let client = rpc_system.bootstrap(rpc_twoparty_capnp::Side::Server);
    tokio::task::spawn_local(rpc_system);
    Ok(client)
}

/// Answers calls until every [`ClusterClient`] is dropped, one at a time.
/// Why one at a time: a page makes a few small calls; a broken connection
/// is then dropped before the next call uses it.
async fn serve(mut connections: Connections, mut calls: mpsc::Receiver<Call>) {
    while let Some(call) = calls.recv().await {
        let answered = tokio::time::timeout(CALL_TIMEOUT, answer(&mut connections, call)).await;
        if answered.is_err() {
            // The connection was taken out for the call and is not put back.
            tracing::warn!("cluster call timed out; dialing again next time");
        }
    }
}

/// Answers one call, dialing first when needed. A transport failure drops
/// the connection so the next call dials again.
async fn answer(connections: &mut Connections, call: Call) {
    match call {
        Call::Master(call) => {
            let master = match connections.master.take() {
                Some(master) => master,
                None => match dial(connections.control_plane).await {
                    Ok(client) => Master { client },
                    Err(error) => return call.fail(error),
                },
            };
            if dispatch(&master, call).await {
                connections.master = Some(master);
            }
        }
        Call::Logs {
            worker,
            vm,
            after,
            limit,
            reply,
        } => {
            let Some(slot) = connections
                .workers
                .iter_mut()
                .find(|slot| slot.id == worker)
            else {
                return reply.send(Err(ClusterError::UnknownWorker(worker)));
            };
            let connected = match slot.client.take() {
                Some(connected) => connected,
                None => match dial(slot.addr).await {
                    Ok(client) => Worker { client },
                    Err(error) => return reply.send(Err(error)),
                },
            };
            if settle(reply, logs(&connected, &vm, after, limit).await) {
                slot.client = Some(connected);
            }
        }
    }
}

impl MasterCall {
    fn fail(self, error: ClusterError) {
        match self {
            Self::Status(reply) => reply.send(Err(error)),
            Self::Generations { reply, .. } => reply.send(Err(error)),
            Self::Deployment { reply, .. } => reply.send(Err(error)),
            Self::Events { reply, .. } => reply.send(Err(error)),
            Self::WorkerSeries { reply, .. } => reply.send(Err(error)),
            Self::VmSeries { reply, .. } => reply.send(Err(error)),
            Self::RequestSeries { reply, .. } => reply.send(Err(error)),
        }
    }
}

/// Makes the call and answers it; false when the connection failed.
async fn dispatch(master: &Master, call: MasterCall) -> bool {
    match call {
        MasterCall::Status(reply) => settle(reply, status(master).await),
        MasterCall::Generations { limit, reply } => settle(reply, generations(master, limit).await),
        MasterCall::Deployment {
            project,
            environment,
            generation,
            reply,
        } => settle(
            reply,
            deployment(master, &project, &environment, generation).await,
        ),
        MasterCall::Events {
            since,
            limit,
            reply,
        } => settle(reply, events(master, since, limit).await),
        MasterCall::WorkerSeries {
            worker,
            since,
            reply,
        } => settle(reply, worker_series(master, &worker, since).await),
        MasterCall::VmSeries {
            worker,
            vm,
            since,
            reply,
        } => settle(reply, vm_series(master, &worker, &vm, since).await),
        MasterCall::RequestSeries {
            worker,
            vm,
            since,
            reply,
        } => settle(reply, request_series(master, &worker, &vm, since).await),
    }
}

/// Sends the answer; false when it was a transport failure.
fn settle<T>(reply: Reply<T>, answer: Result<T, ClusterError>) -> bool {
    let healthy = !matches!(answer, Err(ClusterError::Unreachable(_)));
    reply.send(answer);
    healthy
}

/// The ok side of a `Result(T, Text)`, or the control plane's refusal.
fn accepted<T: capnp::traits::Owned>(
    result: common_capnp::result::Reader<'_, T, capnp::text::Owned>,
) -> Result<<T as capnp::traits::Owned>::Reader<'_>, ClusterError> {
    match result
        .which()
        .map_err(|_| ClusterError::Unreachable(String::from("answer not in the schema")))?
    {
        common_capnp::result::Which::Ok(ok) => Ok(ok?),
        common_capnp::result::Which::Err(message) => Err(ClusterError::Refused(
            message?
                .to_string()
                .map_err(|err| ClusterError::Refused(err.to_string()))?,
        )),
    }
}

async fn status(master: &Master) -> Result<Cluster, ClusterError> {
    let response = master
        .client
        .get_cluster_status_request()
        .send()
        .promise
        .await?;
    Ok(Cluster::read(response.get()?.get_status()?)?)
}

async fn generations(master: &Master, limit: u32) -> Result<Vec<GenerationRecord>, ClusterError> {
    let mut request = master.client.get_generations_request();
    request.get().set_limit(limit);
    let response = request.send().promise.await?;
    let items = accepted(response.get()?.get_result()?)?.get_items()?;
    Ok(items
        .iter()
        .map(GenerationRecord::read)
        .collect::<capnp::Result<_>>()?)
}

async fn deployment(
    master: &Master,
    project: &str,
    environment: &str,
    generation: u64,
) -> Result<String, ClusterError> {
    let mut request = master.client.get_deployment_request();
    request.get().set_project(project);
    request.get().set_environment(environment);
    request.get().set_generation(generation);
    let response = request.send().promise.await?;
    let file = accepted(response.get()?.get_result()?)?.get_file()?;
    Ok(file
        .to_string()
        .map_err(|error| capnp::Error::failed(format!("invalid utf-8 file: {error}")))?)
}

async fn events(
    master: &Master,
    since: i64,
    limit: u32,
) -> Result<Vec<ClusterEvent>, ClusterError> {
    let mut request = master.client.get_events_request();
    request.get().set_since(since);
    request.get().set_limit(limit);
    let response = request.send().promise.await?;
    let items = accepted(response.get()?.get_result()?)?.get_items()?;
    Ok(items
        .iter()
        .map(ClusterEvent::read)
        .collect::<capnp::Result<_>>()?)
}

async fn worker_series(
    master: &Master,
    worker: &str,
    since: i64,
) -> Result<Vec<HostPoint>, ClusterError> {
    let mut request = master.client.get_worker_series_request();
    request.get().set_worker_id(worker);
    request.get().set_since(since);
    let response = request.send().promise.await?;
    let points = accepted(response.get()?.get_result()?)?.get_points()?;
    Ok(points.iter().map(HostPoint::read).collect())
}

async fn vm_series(
    master: &Master,
    worker: &str,
    vm: &str,
    since: i64,
) -> Result<Vec<VmPoint>, ClusterError> {
    let mut request = master.client.get_vm_series_request();
    request.get().set_worker_id(worker);
    request.get().set_vm_id(vm);
    request.get().set_since(since);
    let response = request.send().promise.await?;
    let points = accepted(response.get()?.get_result()?)?.get_points()?;
    Ok(points
        .iter()
        .map(VmPoint::read)
        .collect::<capnp::Result<_>>()?)
}

async fn request_series(
    master: &Master,
    worker: &str,
    vm: &str,
    since: i64,
) -> Result<Vec<RequestPoint>, ClusterError> {
    let mut request = master.client.get_request_series_request();
    request.get().set_worker_id(worker);
    request.get().set_vm_id(vm);
    request.get().set_since(since);
    let response = request.send().promise.await?;
    let points = accepted(response.get()?.get_result()?)?.get_points()?;
    Ok(points.iter().map(RequestPoint::read).collect())
}

async fn logs(worker: &Worker, vm: &str, after: u64, limit: u32) -> Result<LogPage, ClusterError> {
    let mut request = worker.client.read_logs_request();
    request.get().set_id(vm);
    request.get().set_after(after);
    request.get().set_limit(limit);
    // A worker refuses an unknown VM with a call failure, not a transport
    // one: keep the connection for it.
    let response = request.send().promise.await.map_err(|error| {
        if error.kind == capnp::ErrorKind::Failed {
            ClusterError::Refused(error.extra)
        } else {
            ClusterError::Unreachable(error.to_string())
        }
    })?;
    Ok(LogPage::read(response.get()?)?)
}
