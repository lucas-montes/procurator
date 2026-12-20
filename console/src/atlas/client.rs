//! Reads the control plane every refresh and publishes the atlas: the
//! snapshot for `GET /api/atlas`, and what changed as the SSE `atlas`
//! event.
//!
//! Why a thread of its own: Cap'n Proto clients are `!Send` and need a
//! `LocalSet` (as repohub's `adapters/cluster`). The connection is dialed on
//! the first refresh and again after any failure, so the console starts
//! and serves its log pages whether or not the control plane is up.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use capnp::message::ReaderOptions;
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use commands::{common_capnp, master_capnp};
use futures::AsyncReadExt as _;
use tokio::sync::{broadcast, watch};
use tokio_util::compat::TokioAsyncReadCompatExt as _;

use super::delta;
use super::graph::{self, Sources};
use super::model::{Atlas, Directory, GenerationCard, GenerationDiff, History, Observed};

/// How long one refresh may take, dialing included.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
/// Delta events kept for browsers that read slowly.
const DELTAS: usize = 64;

/// The published atlas: the snapshot, and its changes.
pub struct Feed {
    snapshot: watch::Receiver<Bytes>,
    deltas: broadcast::Sender<String>,
    /// The directory from the last read, for console login (`crate::access`).
    directory: watch::Receiver<Directory>,
}

impl Feed {
    pub fn into_parts(
        self,
    ) -> (
        watch::Receiver<Bytes>,
        broadcast::Sender<String>,
        watch::Receiver<Directory>,
    ) {
        (self.snapshot, self.deltas, self.directory)
    }
}

/// Starts reading `master` every `every`; without an address the atlas
/// stays empty.
///
/// # Errors
///
/// When the thread can't start.
pub fn spawn(master: Option<SocketAddr>, every: Duration) -> std::io::Result<Feed> {
    let empty = serde_json::to_vec(&Atlas::default()).map_or_else(|_| Bytes::new(), Bytes::from);
    let (snapshot_tx, snapshot) = watch::channel(empty);
    let (deltas, _) = broadcast::channel(DELTAS);
    let (directory_tx, directory) = watch::channel(Directory::default());
    let Some(addr) = master else {
        tracing::info!("no [atlas] master_addr: the map stays empty");
        return Ok(Feed {
            snapshot,
            deltas,
            directory,
        });
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let sender = deltas.clone();
    std::thread::Builder::new()
        .name(String::from("atlas"))
        .spawn(move || {
            tokio::task::LocalSet::new().block_on(
                &runtime,
                refresh(addr, every, (snapshot_tx, directory_tx), sender),
            );
        })?;
    Ok(Feed {
        snapshot,
        deltas,
        directory,
    })
}

/// Reads and publishes until the console stops.
async fn refresh(
    addr: SocketAddr,
    every: Duration,
    (snapshot, directory): (watch::Sender<Bytes>, watch::Sender<Directory>),
    deltas: broadcast::Sender<String>,
) {
    let mut master: Option<(
        master_capnp::master::Client<capnp::any_pointer::Owned>,
        SocketAddr,
    )> = None;
    let mut diffs = Diffs::default();
    let mut previous: Option<(Atlas, Instant)> = None;
    let mut ticks = tokio::time::interval(every);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let client = match master.take() {
            Some(client) => client,
            None => match dial(addr).await {
                Ok(client) => client,
                Err(error) => {
                    tracing::warn!(%addr, %error, "atlas: control plane unreachable");
                    continue;
                }
            },
        };
        let read = tokio::time::timeout(REFRESH_TIMEOUT, read(addr, &client, &mut diffs)).await;
        let mut atlas = match read {
            Ok(Ok(atlas)) => atlas,
            Ok(Err(error)) => {
                tracing::warn!(%error, "atlas: read failed; dialing again next time");
                continue;
            }
            Err(_) => {
                tracing::warn!("atlas: read timed out; dialing again next time");
                continue;
            }
        };
        master = Some(client);
        if *directory.borrow() != *atlas.directory() {
            directory.send_replace(atlas.directory().clone());
        }
        let now = Instant::now();
        if let Some((old, at)) = &previous {
            rates(&mut atlas, old, now.duration_since(*at).as_secs_f64());
        }
        match serde_json::to_vec(&atlas) {
            Ok(bytes) => {
                snapshot.send_replace(Bytes::from(bytes));
            }
            Err(error) => tracing::warn!(%error, "atlas: snapshot not serialized"),
        }
        if let Some((old, _)) = &previous {
            let change = delta::between(old, &atlas);
            if !change.is_empty() {
                match serde_json::to_string(&change) {
                    // Why ignored: no browser listening is not an error.
                    Ok(text) => drop(deltas.send(text)),
                    Err(error) => tracing::warn!(%error, "atlas: delta not serialized"),
                }
            }
        }
        previous = Some((atlas, now));
    }
}

/// Requests per second on each link, from the previous read's totals.
fn rates(atlas: &mut Atlas, previous: &Atlas, elapsed_s: f64) {
    for link in atlas.links_mut() {
        let before = previous
            .links()
            .iter()
            .find(|old| old.id() == link.id())
            .and_then(|old| old.observed().map(Observed::requests));
        if let (Some(before), Some(observed)) = (before, Observed::observed_mut(link)) {
            observed.rate_since(before, elapsed_s);
        }
    }
}

/// One refresh: topology, status, directory, and each scope's history.
async fn read(
    addr: SocketAddr,
    (master, local): &(
        master_capnp::master::Client<capnp::any_pointer::Owned>,
        SocketAddr,
    ),
    diffs: &mut Diffs,
) -> Result<Atlas, capnp::Error> {
    let topology = master.get_topology_request().send().promise.await?;
    let topology = topology.get()?.get_topology()?;
    // Why tolerated: the map still draws without load or owners.
    let status = master.get_cluster_status_request().send().promise.await;
    let status = match &status {
        Ok(response) => Some(response.get()?.get_status()?),
        Err(error) => {
            tracing::debug!(%error, "atlas: no cluster status");
            None
        }
    };
    let directory = master.get_directory_request().send().promise.await;
    let directory = match &directory {
        Ok(response) => Some(response.get()?.get_directory()?),
        Err(error) => {
            tracing::debug!(%error, "atlas: no directory");
            None
        }
    };
    let mut history = Vec::new();
    for scope in topology.get_scopes()? {
        history.push(scope_history(master, scope, diffs).await?);
    }
    let mut request = master.get_incidents_request();
    request.get().set_open_only(true);
    let incidents = request.send().promise.await;
    let incidents = match &incidents {
        Ok(response) => match response.get()?.get_result()?.which()? {
            common_capnp::result::Which::Ok(list) => Some(list?),
            common_capnp::result::Which::Err(_) => None,
        },
        Err(error) => {
            tracing::debug!(%error, "atlas: no incidents");
            None
        }
    };
    graph::build(
        Sources::new(
            chrono::Utc::now().timestamp(),
            topology,
            (status, directory),
            history,
        )
        .with_incidents(incidents)
        .with_platform(addr, *local),
    )
}

/// A scope's kept generations and what its current file would still do.
async fn scope_history(
    master: &master_capnp::master::Client<capnp::any_pointer::Owned>,
    scope: master_capnp::scope_node::Reader<'_>,
    diffs: &mut Diffs,
) -> Result<History, capnp::Error> {
    let (project, environment) = (
        scope.get_project()?.to_str()?,
        scope.get_environment()?.to_str()?,
    );
    let mut request = master.list_generations_request();
    request.get().set_project(project);
    request.get().set_environment(environment);
    let response = request.send().promise.await?;
    let mut generations = Vec::new();
    if let common_capnp::result::Which::Ok(list) = response.get()?.get_result()?.which()? {
        for item in list? {
            generations.push(GenerationCard::new(
                item.get_number(),
                String::from(item.get_revision()?.to_str()?),
                String::from(item.get_store_path()?.to_str()?),
                (item.get_current(), item.get_created_at()),
            ));
        }
    }
    let mut request = master.get_plan_request();
    request.get().set_store_path(scope.get_store_path()?);
    let response = request.send().promise.await?;
    // Why filtered: the plan covers every scope; this scope's VMs end in
    // `.<environment>.<project>`.
    let suffix = format!(".{environment}.{project}");
    let plan = match response.get()?.get_result()?.which()? {
        common_capnp::result::Which::Ok(text) => {
            let mine: Vec<&str> = text?
                .to_str()?
                .lines()
                .filter(|line| line.contains(suffix.as_str()))
                .collect();
            if mine.is_empty() {
                String::from("nothing to do")
            } else {
                mine.join("\n")
            }
        }
        common_capnp::result::Which::Err(text) => {
            format!("no plan: {}", text?.to_str()?)
        }
    };
    let current = scope.get_generation();
    let mut changes = Vec::new();
    for number in generations
        .iter()
        .map(GenerationCard::number)
        .filter(|number| *number != current)
    {
        if let Some(text) = diffs
            .between(master, (project, environment), (number, current))
            .await?
        {
            changes.push(GenerationDiff::new(number, text));
        }
    }
    Ok(History::new(
        (String::from(project), String::from(environment)),
        generations,
        plan,
    )
    .with_diffs(changes))
}

/// Diffs already read: generations do not change, so neither do they.
#[derive(Default)]
struct Diffs {
    known: std::collections::HashMap<(String, u64, u64), String>,
}

impl Diffs {
    /// What changes from `from` to `to` in a scope; none when the control
    /// plane refuses (a generation no longer kept).
    async fn between(
        &mut self,
        master: &master_capnp::master::Client<capnp::any_pointer::Owned>,
        (project, environment): (&str, &str),
        (from, to): (u64, u64),
    ) -> Result<Option<String>, capnp::Error> {
        let key = (format!("{project}/{environment}"), from, to);
        if let Some(text) = self.known.get(&key) {
            return Ok(Some(text.clone()));
        }
        let mut request = master.get_diff_request();
        request.get().set_project(project);
        request.get().set_environment(environment);
        request.get().set_from(from);
        request.get().set_to(to);
        let response = request.send().promise.await?;
        let common_capnp::result::Which::Ok(text) = response.get()?.get_result()?.which()? else {
            return Ok(None);
        };
        let text = String::from(text?.to_str()?);
        self.known.insert(key, text.clone());
        Ok(Some(text))
    }
}

/// Dials the control plane: its `Master`, and this end's address (the
/// control plane logs this connection as `client:<that address>`).
///
/// # Errors
///
/// When the connection fails.
pub async fn dial(
    addr: SocketAddr,
) -> Result<(master_capnp::master::Client<capnp::any_pointer::Owned>, SocketAddr), std::io::Error> {
    let stream = tokio::net::TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;
    let local = stream.local_addr()?;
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
    Ok((client, local))
}
