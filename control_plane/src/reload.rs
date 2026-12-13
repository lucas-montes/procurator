//! Config reload on `SIGHUP`: re-reads the TOML file and replaces the
//! declared worker inventory through the node channel. Only the inventory is
//! applied; every other field (`addr`, `hostname`, …) needs a restart.
//!
//! The signal handler only sets a flag. `watch` polls the flag and does the
//! reload on the async side, so nothing unsafe runs inside a handler.

use std::{
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use tokio::{sync::mpsc::Sender, time::interval};

use crate::{
    config::Config,
    dto::{NodeEvent, NodeMessage, NodeMessenger},
};

static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sighup(_signal: libc::c_int) {
    RELOAD_REQUESTED.store(true, Ordering::Relaxed);
}

/// Installs the `SIGHUP` handler, then returns the task that applies reloads.
/// `addr` is the address the server started with, to warn about changes that
/// need a restart.
pub fn watch(
    path: PathBuf,
    node: Sender<NodeMessage>,
    addr: SocketAddr,
) -> impl Future<Output = ()> {
    // SAFETY: the handler only performs one atomic store, which is
    // async-signal-safe.
    unsafe { libc::signal(libc::SIGHUP, on_sighup as *const () as libc::sighandler_t) };
    let messenger = NodeMessenger::from(node);
    async move {
        let mut ticker = interval(Duration::from_millis(500));
        loop {
            ticker.tick().await;
            if RELOAD_REQUESTED.swap(false, Ordering::Relaxed) {
                reload(&path, &messenger, addr).await;
            }
        }
    }
}

async fn reload(path: &Path, messenger: &NodeMessenger, addr: SocketAddr) {
    let config = match Config::read(path) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(%error, "config reload rejected; keeping the current inventory");
            return;
        }
    };
    if config.addr() != addr {
        tracing::warn!(?addr, new = ?config.addr(), "addr changed; restart to apply it");
    }
    let workers = match config.declared_workers() {
        Ok(workers) => workers,
        Err(error) => {
            tracing::error!(%error, "config reload rejected; keeping the current inventory");
            return;
        }
    };
    let count = workers.len();
    match messenger.request(NodeEvent::Redeclare { workers }).await {
        Ok(Ok(_)) => tracing::info!(
            workers = count,
            "config reloaded: worker inventory replaced"
        ),
        Ok(Err(error)) => tracing::error!(%error, "config reload rejected by the node"),
        Err(error) => tracing::error!(?error, "config reload could not reach the node"),
    }
}
