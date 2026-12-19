use std::net::SocketAddr;

use tokio::{sync::mpsc::channel, task};

use crate::{node::Node, registry::DeclaredWorker, server::Server};

pub mod config;
pub mod cost;
pub mod deployments;
pub mod devices;
mod directory;
mod dto;
mod embedded;
pub mod facts;
pub mod incidents;
pub mod logging;
pub mod metrics;
mod msglog;
mod node;
pub mod people;
mod pull;
mod reconcile;
mod registry;
mod reload;
mod server;
mod store;
mod topology;

pub use embedded::{PublishError, Publisher, start};

pub async fn main<T: capnp::traits::Owned + 'static>(
    config_path: std::path::PathBuf,
    config: &config::Config,
    peers_addr: Vec<SocketAddr>,
    declared: Vec<DeclaredWorker>,
    directory: people::Directory,
    facts: facts::FactRules,
) {
    let (addr, intervals) = (config.addr(), config.intervals());
    let (metrics, deployments) = (config.metrics(), config.deployments());
    let (tx, rx) = channel(100);
    let reload_task = task::spawn(reload::watch(config_path, tx.clone(), addr));

    let mut node = Node::new(rx, peers_addr, declared)
        .with_state_log_interval(intervals.state_log())
        .with_facts(facts)
        .with_cost(config.cost().cloned());
    let store = match metrics {
        Some(metrics) => match metrics::Store::open(metrics).await {
            Ok(store) => Some(store),
            Err(error) => {
                tracing::error!(%error, "metrics store unavailable; no history is kept");
                None
            }
        },
        None => None,
    };
    let open = match &store {
        Some(store) => match store.incidents(true, 0).await {
            Ok(rows) => rows
                .into_iter()
                .map(metrics::IncidentRow::into_incident)
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "open incidents not read; they stay open");
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    node = node.with_incidents(intervals.incident_after(), open);
    if let Some(store) = &store {
        node = node.with_recorder(metrics::Recorder::spawn(store.clone()));
    }
    let mut dispatched = None;
    if let Some(section) = deployments {
        match reconcile::Reconciler::open(section) {
            Ok((reconciler, receiver)) => {
                node = node.with_reconciler(reconciler);
                dispatched = Some(receiver);
            }
            Err(error) => tracing::error!(%error, "ledger unreadable; nothing is reconciled"),
        }
    }
    let deployments = match deployments {
        Some(section) => match deployments::Deployments::new(section, tx.clone().into()) {
            Ok(deployments) => Some(std::sync::Arc::new(tokio::sync::Mutex::new(deployments))),
            Err(error) => {
                tracing::error!(%error, "deployments unavailable; publishing is refused");
                None
            }
        },
        None => None,
    };

    tracing::info!(?addr, "Starting control plane server",);

    let devices_task = task::spawn(devices::run(
        config.devices().to_vec(),
        intervals.devices_poll(),
        snmp_dir(),
        (tx.clone().into(), store.clone()),
    ));
    let node_task = task::spawn(node.run());
    if let Some(deployments) = &deployments
        && let Err(error) = deployments.lock().await.load().await
    {
        tracing::error!(%error, "deployments not loaded");
    }
    let server: Server<T> = Server::new(tx)
        .with_pull(
            intervals.metrics_pull(),
            metrics.map(metrics::MetricsConfig::finest_secs),
        )
        .with_history(store)
        .with_deployments(deployments)
        .with_directory(directory)
        .with_executor(dispatched);

    task::LocalSet::new()
        .run_until(async move {
            tracing::info!("Internal localset server");
            let resutl = task::spawn_local(server.serve(addr)).await;
            match resutl {
                Ok(Ok(())) => tracing::info!("Control plane server stopped gracefully"),
                Ok(Err(err)) => tracing::error!(?err, "Error starting control plane server"),
                Err(err) => tracing::error!(?err, "Control plane server task panicked"),
            }
        })
        .await;

    reload_task.abort();
    devices_task.abort();
    if let Err(err) = node_task.await {
        tracing::error!(?err, "Node task panicked");
    }
}

/// Where device credentials sit while in use: the service's runtime
/// directory, else one under the temporary directory.
fn snmp_dir() -> std::path::PathBuf {
    std::env::var_os("RUNTIME_DIRECTORY")
        .map_or_else(
            || std::env::temp_dir().join("procurator-control-plane"),
            std::path::PathBuf::from,
        )
        .join("snmp")
}
