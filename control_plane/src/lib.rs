use std::net::SocketAddr;

use tokio::{sync::mpsc::channel, task};

use crate::{node::Node, registry::DeclaredWorker, server::Server};

pub mod config;
mod directory;
mod dto;
mod embedded;
pub mod logging;
pub mod metrics;
mod msglog;
mod node;
mod registry;
mod reload;
mod scheduler;
mod server;
mod store;

pub use embedded::{DesiredVm, ImageDisk, IngressRoute, Publisher, VmImage, start};

pub async fn main<T: capnp::traits::Owned + 'static>(
    config_path: std::path::PathBuf,
    addr: SocketAddr,
    peers_addr: Vec<SocketAddr>,
    declared: Vec<DeclaredWorker>,
    state_log_interval: std::time::Duration,
    metrics: Option<&metrics::MetricsConfig>,
) {
    let (tx, rx) = channel(100);
    let reload_task = task::spawn(reload::watch(config_path, tx.clone(), addr));

    let mut node = Node::new(rx, peers_addr, declared).with_state_log_interval(state_log_interval);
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
    if let Some(store) = &store {
        node = node.with_recorder(metrics::Recorder::spawn(store.clone()));
    }
    let server: Server<T> = Server::new(tx).with_history(store);

    tracing::info!(?addr, "Starting control plane server",);

    let node_task = task::spawn(node.run());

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
    if let Err(err) = node_task.await {
        tracing::error!(?err, "Node task panicked");
    }
}
