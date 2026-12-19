//! The guest's ready signal. The base image's systemd sends `READY=1` to
//! the notify socket the cmdline names (`vmm.notify_socket`, vsock host
//! port [`NOTIFY_PORT`], `nix/lib/vm/runtime.nix`) once boot finished;
//! cloud-hypervisor turns each of its connections into one to
//! `<vsock socket>_<port>`, where this listens.

use std::path::{Path, PathBuf};

use tokio::{io::AsyncReadExt as _, net::UnixListener, sync::watch, task::AbortHandle};

use crate::vmm::Ready;

/// The host vsock port the guest's systemd notifies.
const NOTIFY_PORT: u32 = 5001;
/// Longest notification read; systemd's are a few lines.
const MAX_NOTIFICATION: u64 = 4096;

/// Where cloud-hypervisor connects for host port [`NOTIFY_PORT`].
fn listener_path(vsock_socket: &Path) -> PathBuf {
    let mut path = vsock_socket.as_os_str().to_owned();
    path.push(format!("_{NOTIFY_PORT}"));
    PathBuf::from(path)
}

/// Whether a notification says the system is up.
fn says_ready(notification: &[u8]) -> bool {
    notification
        .split(|byte| *byte == b'\n')
        .any(|line| line == b"READY=1")
}

/// Listens for the ready signal of the VM whose vsock device uses
/// `vsock_socket`. The task stops at the signal, or when aborted.
///
/// # Errors
///
/// When the socket can't be bound.
pub fn listen(vsock_socket: &Path) -> std::io::Result<(Ready, AbortHandle)> {
    let path = listener_path(vsock_socket);
    // A leftover from a VM that ran here before.
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    let (sender, receiver) = watch::channel(false);
    let task = tokio::spawn(async move {
        // Why a loop: systemd opens one connection per notification, and
        // sends STATUS= lines before READY=1.
        while let Ok((stream, _)) = listener.accept().await {
            let mut notification = Vec::new();
            if stream
                .take(MAX_NOTIFICATION)
                .read_to_end(&mut notification)
                .await
                .is_ok()
                && says_ready(&notification)
            {
                let _ = sender.send(true);
                break;
            }
        }
    });
    Ok((Ready::new(receiver), task.abort_handle()))
}
