//! The control plane inside another process: the monolith runs the node and
//! its Cap'n Proto server on a thread of their own and publishes through a
//! [`Publisher`].
//! Why: the server is single-threaded (`LocalSet`, `!Send` capabilities)
//! while the monolith is not; the node's channel and the deployments are
//! all they share.

use std::fmt;
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio::sync::mpsc::channel;

use crate::config::Config;
use crate::deployments::{Deployments, Published};
use crate::dto::NodeMessenger;
use crate::metrics::{Recorder, Store};
use crate::node::Node;
use crate::reconcile::Reconciler;
use crate::server::Server;

/// Messages queued between the publisher, the server and the node.
const CHANNEL: usize = 100;

/// Why a deployment was not published.
#[derive(Debug)]
pub struct PublishError(String);

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for PublishError {}

/// Publishes deployment files to the embedded control plane.
#[derive(Debug, Clone)]
pub struct Publisher {
    deployments: Option<Arc<Mutex<Deployments>>>,
}

impl Publisher {
    /// Publish the deployment file at store path `path` as its scope's next
    /// generation; publishing the current one changes nothing.
    ///
    /// # Errors
    ///
    /// When the config has no `[deployments]`, or the publish is refused
    /// (see `Deployments::publish`).
    pub async fn publish(&self, path: &str) -> Result<Published, PublishError> {
        let Some(deployments) = &self.deployments else {
            return Err(PublishError(String::from(
                "no [deployments] in the control plane config",
            )));
        };
        deployments
            .lock()
            .await
            .publish(path)
            .await
            .map_err(|error| PublishError(error.to_string()))
    }
}

/// Start the control plane of `config` on a thread of its own, serving
/// workers on `config.addr`, and return a publisher for it. It runs until
/// the process exits.
///
/// # Errors
///
/// When the inventory is invalid, the cache token or the ledger cannot be
/// read, the address cannot be bound, or the thread cannot start.
pub fn start(config: &Config) -> Result<Publisher, PublishError> {
    let declared = config
        .declared_workers()
        .map_err(|e| PublishError(format!("worker inventory: {e}")))?;
    let directory = config
        .load_directory()
        .map_err(|e| PublishError(e.to_string()))?;
    let facts = config
        .load_facts(&directory)
        .map_err(|e| PublishError(e.to_string()))?;
    let addr = config.addr();
    let listener = std::net::TcpListener::bind(addr)
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
        .map_err(|e| PublishError(format!("bind {addr}: {e}")))?;
    let intervals = config.intervals();
    let (sender, receiver) = channel(CHANNEL);
    let messenger = NodeMessenger::from(sender);
    let deployments = match config.deployments() {
        Some(section) => Some(Arc::new(Mutex::new(
            Deployments::new(section, messenger.clone())
                .map_err(|e| PublishError(format!("deployments: {e}")))?,
        ))),
        None => None,
    };
    let for_server = deployments.clone();
    let mut node = Node::new(receiver, Vec::new(), declared)
        .with_state_log_interval(intervals.state_log())
        .with_facts(facts);
    let mut dispatched = None;
    if let Some(section) = config.deployments() {
        let (reconciler, commands) =
            Reconciler::open(section).map_err(|e| PublishError(format!("reconciler: {e}")))?;
        node = node.with_reconciler(reconciler);
        dispatched = Some(commands);
    }
    let metrics = config.metrics().cloned();
    std::thread::Builder::new()
        .name(String::from("control-plane"))
        .spawn(move || {
            // Why: the server is `!Send`, so it is made on its own thread.
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::error!(%error, "control plane runtime");
                    return;
                }
            };
            let local = tokio::task::LocalSet::new();
            local.block_on(&runtime, async move {
                let store = match &metrics {
                    Some(metrics) => match Store::open(metrics).await {
                        Ok(store) => Some(store),
                        Err(error) => {
                            tracing::error!(%error, "metrics store unavailable; no history is kept");
                            None
                        }
                    },
                    None => None,
                };
                let node = match &store {
                    Some(store) => node.with_recorder(Recorder::spawn(store.clone())),
                    None => node,
                };
                tokio::task::spawn(node.run());
                if let Some(deployments) = &for_server
                    && let Err(error) = deployments.lock().await.load().await
                {
                    tracing::error!(%error, "deployments not loaded");
                }
                let server: Server<capnp::any_pointer::Owned> = Server::new(messenger)
                    .with_pull(
                        intervals.metrics_pull(),
                        metrics.as_ref().map(crate::metrics::MetricsConfig::finest_secs),
                    )
                    .with_history(store)
                    .with_deployments(for_server)
                    .with_directory(directory)
                    .with_executor(dispatched);
                let outcome = match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => server.serve_on(listener).await,
                    Err(error) => Err(error.into()),
                };
                if let Err(error) = outcome {
                    tracing::error!(%error, "control plane server stopped");
                }
            });
        })
        .map_err(|e| PublishError(format!("control plane thread: {e}")))?;
    tracing::info!(%addr, "control plane started");
    Ok(Publisher { deployments })
}
