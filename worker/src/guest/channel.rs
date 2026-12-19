//! The worker's end of a VM's guest channel. The guest agent
//! (`nix/lib/vm/guest-agent.nix`) connects to the host over vsock;
//! cloud-hypervisor turns that into a connection to the Unix socket
//! `<vsock socket>_<port>`, where this listens. Each line is a journal entry,
//! kept as the VM's logs.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::{AbortHandle, JoinSet};
use tracing::{debug, warn};

use super::journal;
use super::logs::{LogBuffer, LogPage};
use super::requests::EndpointStats;
use super::spans::{Span, SpanStore};

/// The vsock port the guest agent connects to (its `port` option).
const GUEST_PORT: u32 = 1024;
/// Longest line kept; the rest of a longer one is skipped.
const MAX_LINE: usize = 64 * 1024;

#[derive(Debug)]
struct GuestState {
    logs: LogBuffer,
    spans: SpanStore,
}

/// One VM's channel, for as long as the handle lives.
#[derive(Debug)]
pub struct GuestChannel {
    /// Why shared: the reading task writes it; the heartbeat and `readLogs`
    /// read it, each only long enough to copy or page.
    state: Arc<Mutex<GuestState>>,
    task: AbortHandle,
}

fn lock(state: &Mutex<GuestState>) -> MutexGuard<'_, GuestState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where cloud-hypervisor connects for guest port [`GUEST_PORT`].
fn listener_path(vsock_socket: &Path) -> PathBuf {
    let mut path = vsock_socket.as_os_str().to_owned();
    path.push(format!("_{GUEST_PORT}"));
    PathBuf::from(path)
}

impl GuestChannel {
    /// Listens for the guest of the VM whose vsock device uses
    /// `vsock_socket`, keeping its last `log_bytes` of journal and its
    /// newest `spans_kept` request spans per service.
    ///
    /// # Errors
    ///
    /// When the socket can't be bound.
    pub fn listen(
        vsock_socket: &Path,
        log_bytes: usize,
        spans_kept: usize,
    ) -> std::io::Result<Self> {
        let path = listener_path(vsock_socket);
        // A leftover from a VM that ran here before.
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        let state = Arc::new(Mutex::new(GuestState {
            logs: LogBuffer::new(log_bytes),
            spans: SpanStore::new(spans_kept),
        }));
        let task = tokio::spawn(accept(listener, Arc::clone(&state))).abort_handle();
        Ok(Self { state, task })
    }

    /// Hands `read` up to `limit` entries after `after`.
    pub fn with_logs<R>(
        &self,
        after: u64,
        limit: usize,
        service: Option<&str>,
        read: impl FnOnce(LogPage<'_>) -> R,
    ) -> R {
        read(lock(&self.state).logs.page_of(after, limit, service))
    }

    /// The span counters per `<kind> <caller> -> <callee>`.
    pub fn spans(&self) -> Vec<(String, EndpointStats)> {
        lock(&self.state)
            .spans
            .counters()
            .map(|(key, stats)| (key.to_owned(), *stats))
            .collect()
    }

    /// Adds the kept spans of `trace_id` to `out`.
    pub fn trace(&self, trace_id: &str, out: &mut Vec<Span>) {
        out.extend(lock(&self.state).spans.trace(trace_id).cloned());
    }
}

impl Drop for GuestChannel {
    fn drop(&mut self) {
        // Its readers go with it (they live in the task's JoinSet).
        self.task.abort();
    }
}

/// Accepts the guest's connections (a reconnect after an agent restart is a
/// new one) until aborted.
async fn accept(listener: UnixListener, state: Arc<Mutex<GuestState>>) {
    let mut readers = JoinSet::new();
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                debug!("guest agent connected");
                readers.spawn(read(stream, Arc::clone(&state)));
            }
            Err(error) => {
                warn!(%error, "guest channel stopped accepting");
                return;
            }
        }
        while readers.try_join_next().is_some() {}
    }
}

/// Keeps every line of one connection until it closes.
async fn read(stream: UnixStream, state: Arc<Mutex<GuestState>>) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        let limit = u64::try_from(MAX_LINE).unwrap_or(u64::MAX);
        match (&mut reader).take(limit).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') && line.len() >= MAX_LINE && !skip_line(&mut reader).await {
            return;
        }
        if let Some(parsed) = journal::parse(&line) {
            let span = Span::parse(&parsed);
            let mut state = lock(&state);
            if let Some(span) = span {
                state.spans.record(span);
            }
            state.logs.push(parsed);
        }
    }
}

/// Skips to the next line; false when the connection closed.
async fn skip_line(reader: &mut BufReader<UnixStream>) -> bool {
    loop {
        let Ok(buffer) = reader.fill_buf().await else {
            return false;
        };
        if buffer.is_empty() {
            return false;
        }
        if let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            reader.consume(end + 1);
            return true;
        }
        let len = buffer.len();
        reader.consume(len);
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt as _;

    use super::{GUEST_PORT, GuestChannel};

    #[tokio::test]
    async fn keeps_lines_from_the_guest() {
        let dir = std::env::temp_dir().join(format!("pcr-guest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let vsock = dir.join("vsock.sock");
        let channel = GuestChannel::listen(&vsock, 1 << 20, 0).unwrap();
        let mut guest =
            tokio::net::UnixStream::connect(dir.join(format!("vsock.sock_{GUEST_PORT}")))
                .await
                .unwrap();
        guest
            .write_all(
                concat!(
                    r#"{"_SYSTEMD_UNIT":"pcr-api.service","MESSAGE":"started"}"#,
                    "\n",
                    r#"{"_SYSTEMD_UNIT":"pcr-api.service","MESSAGE":"listening"}"#,
                    "\n",
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        guest.shutdown().await.unwrap();

        let mut messages: Vec<String> = Vec::new();
        for _ in 0..100 {
            messages = channel.with_logs(0, 10, None, |page| {
                page.entries()
                    .iter()
                    .map(|(_, entry)| entry.message().to_owned())
                    .collect()
            });
            if messages.len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(messages, ["started", "listening"]);
        drop(channel);
        let _ = std::fs::remove_dir_all(dir);
    }
}
