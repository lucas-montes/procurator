use std::{
    path::PathBuf,
    sync::{Mutex, PoisonError},
    time::Instant,
};

use tokio::process::Child;
use tracing::{debug, error, warn};

use crate::{
    ch::ip_allocator::IpAllocator,
    ch::tap::{Persisted, Tap},
    guest::{EndpointStats, GuestChannel, LogPage, RequestCounters, ServiceHealth},
    ingress::IngressRoute,
    metrics,
    vmm::{Handle as VmHandle, HandleError, VmStats},
};

use super::client::Client;

//TODO: I wonder if it makes sense this abstraction. The handler and the factory share similarities.
// The handler needs the ip state in ch and is part of the creation and cleanup. The handler needs a little bit too much state to be able to work,
// but hsould It be the case? I hope not and I don't really think so.
// The supervisor could know about all of this, however the creation of the child is being done with the factory + server side so we avoid
// serializing the whole message, and we can fail fast and send a message to the user. Then once we have the setup we want and the VM create,
// the boot process can be done in the background. The problem is that the IpAllocator is specific to ch, not to the overall logic,
// docker wouldn't need it, so it seems innapropriate to put it with the supervisor.
// Maybe we should rethink the Factory into a Proxy

pub struct Handle {
    /// The client to communicate with the cloud-hypervisor process.
    client: Client,
    /// The child process running cloud-hypervisor. We keep it to be able to kill it when needed.
    child: Child,
    /// Per-VM working directory (contains writable disk copy, serial log, etc.)
    vm_dir: PathBuf,
    /// Path to the writable root disk copy (inside `vm_dir`), for disk
    /// backups. None for a store-image VM (format 2), whose state is in volumes.
    writable_disk: Option<PathBuf>,
    /// The TAP interface used by the VM, we need it to clean up once we delete everything.
    tap: Tap<Persisted>,
    vm_id: String,
    lease_allocator: IpAllocator,
    ip: String,
    /// When the handle was created, for uptime in state lines.
    created: Instant,
    /// Logs and health checks from the guest; none when it couldn't listen.
    guest: Option<GuestChannel>,
    /// Why a Mutex: the proxy counts from its tasks while the heartbeat reads.
    requests: Mutex<RequestCounters>,
    /// What the ingress routes here (`VmSpec.routes`).
    routes: Vec<IngressRoute>,
}

impl Handle {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: Client,
        child: Child,
        vm_dir: PathBuf,
        writable_disk: Option<PathBuf>,
        tap: Tap<Persisted>,
        vm_id: String,
        lease_allocator: IpAllocator,
        ip: String,
        guest: Option<GuestChannel>,
        routes: Vec<IngressRoute>,
    ) -> Self {
        Self {
            client,
            child,
            vm_dir,
            writable_disk,
            tap,
            vm_id,
            lease_allocator,
            ip,
            created: Instant::now(),
            guest,
            requests: Mutex::new(RequestCounters::default()),
            routes,
        }
    }

    async fn cleanup(mut self) -> Result<(), HandleError> {
        debug!(vm_id = %self.vm_id, "Cleaning up VM");

        let socket_path = match self.client.kill().await {
            Ok(path) => Some(path),
            Err(err) => {
                error!(vm_id = %self.vm_id, error = %err, "Failed to kill CH process during cleanup");
                None
            }
        };

        self.tap
            .delete()
            .await
            .map_err(|e| HandleError::Cleanup(format!("Failed to delete TAP interface: {e}")))?;

        if let Err(err) = self.lease_allocator.release(&self.vm_id).await {
            warn!(vm_id = %self.vm_id, error = %err, "Failed to release IP lease");
        }

        if let Some(socket_path) = socket_path
            && socket_path.exists()
            && let Err(err) = tokio::fs::remove_file(&socket_path).await
        {
            error!(path = %socket_path.display(), error = %err, "Failed to remove CH socket file");
        }
        // Remove the entire per-VM working directory (writable disk, serial log, etc.)
        if self.vm_dir.exists()
            && let Err(err) = tokio::fs::remove_dir_all(&self.vm_dir).await
        {
            error!(path = %self.vm_dir.display(), error = %err, "Failed to remove CH self.vm_dir");
        }

        self.child
            .kill()
            .await
            .map_err(|e| HandleError::Cleanup(format!("Failed to kill CH process: {e}")))
    }
}

impl VmHandle for Handle {
    //TODO: maybe we could fetch if from the IpAllocator instead of saving it in the handle itself.
    fn ip(&self) -> &str {
        &self.ip
    }

    async fn stats(&self) -> VmStats {
        let uptime_s = self.created.elapsed().as_secs();
        let (cpu_ms, rss_bytes) = match self.child.id() {
            Some(pid) => (
                metrics::process_cpu_ms(pid).await,
                metrics::process_rss_bytes(pid).await,
            ),
            None => (0, 0),
        };
        let stats = VmStats::new(uptime_s, cpu_ms, rss_bytes);
        match self.client.counters().await {
            Ok(counters) => {
                let (net_rx, net_tx, disk_read, disk_write) = metrics::sum_counters(&counters);
                stats.with_counters(net_rx, net_tx, disk_read, disk_write)
            }
            Err(err) => {
                debug!(vm_id = %self.vm_id, error = %err, "vm.counters unavailable");
                stats
            }
        }
    }

    async fn start(&self) -> Result<(), HandleError> {
        self.client
            .boot()
            .await
            .map_err(|e| HandleError::Start(format!("Failed to boot VM: {e}")))
    }

    /// As we take ownership of the handle itself everything inside of it should be dropped, meaning that the TAP interface should be deleted, no need to remove the tap manually
    /// at least for now. If we ever use `persist` we'll need to cleanup the tap interface to be able to reuse it.
    async fn delete(self) -> Result<(), HandleError> {
        self.cleanup()
            .await
            .map_err(|e| HandleError::Cleanup(format!("Failed to cleanup VM: {e}")))
    }

    /// Healthy while its cloud-hypervisor process runs.
    /// Why a /proc read: the process is not reaped here (`&self`), so a
    /// dead one stays a zombie until it is.
    async fn health(&self) -> Result<(), HandleError> {
        let Some(pid) = self.child.id() else {
            return Err(HandleError::Start(String::from("cloud-hypervisor exited")));
        };
        match tokio::fs::read_to_string(format!("/proc/{pid}/stat")).await {
            Ok(stat) if !process_is_zombie(&stat) => Ok(()),
            Ok(_) => Err(HandleError::Start(String::from("cloud-hypervisor exited"))),
            Err(err) => Err(HandleError::Start(format!(
                "cloud-hypervisor (pid {pid}) is gone: {err}"
            ))),
        }
    }

    async fn pause(&self) -> Result<(), HandleError> {
        debug!(vm_id = %self.vm_id, "pausing VM");
        self.client
            .pause()
            .await
            .map_err(|e| HandleError::Backup(format!("pause VM: {e}")))
    }

    async fn resume(&self) -> Result<(), HandleError> {
        debug!(vm_id = %self.vm_id, "resuming VM");
        self.client
            .resume()
            .await
            .map_err(|e| HandleError::Backup(format!("resume VM: {e}")))
    }

    async fn snapshot(&self, destination: PathBuf) -> Result<(), HandleError> {
        debug!(vm_id = %self.vm_id, dest = %destination.display(), "snapshotting VM");

        tokio::fs::create_dir_all(&destination)
            .await
            .map_err(|e| HandleError::Backup(format!("create snapshot dir: {e}")))?;

        // CH expects a file:// URL with a trailing slash pointing at an existing directory.
        let dest_str = destination
            .to_str()
            .ok_or_else(|| HandleError::Backup("snapshot destination is not valid UTF-8".into()))?;
        let url = format!("file://{}/", dest_str.trim_end_matches('/'));

        self.client
            .pause()
            .await
            .map_err(|e| HandleError::Backup(format!("pause VM: {e}")))?;

        let snap_res = self.client.snapshot(&url).await;

        // Always try to resume, even if the snapshot itself failed.
        let resume_res = self.client.resume().await;

        snap_res.map_err(|e| HandleError::Backup(format!("snapshot VM: {e}")))?;
        resume_res.map_err(|e| HandleError::Backup(format!("resume VM after snapshot: {e}")))?;
        Ok(())
    }

    async fn backup_disk(&self, destination: PathBuf) -> Result<(), HandleError> {
        let Some(writable_disk) = &self.writable_disk else {
            return Err(HandleError::Backup(String::from(
                "this VM has no root disk to back up (store image and volumes)",
            )));
        };
        debug!(
            vm_id = %self.vm_id,
            src = %writable_disk.display(),
            dest = %destination.display(),
            "backing up VM disk"
        );

        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| HandleError::Backup(format!("create backup parent dir: {e}")))?;
        }

        self.client
            .pause()
            .await
            .map_err(|e| HandleError::Backup(format!("pause VM: {e}")))?;

        // tokio::fs::copy uses std::fs::copy under the hood, which on Linux already tries
        // copy_file_range (and thus reflink on btrfs/xfs/zfs) before falling back to a
        // userspace read/write loop.
        let copy_res = tokio::fs::copy(writable_disk, &destination).await;

        let resume_res = self.client.resume().await;

        copy_res.map_err(|e| HandleError::Backup(format!("copy disk: {e}")))?;
        resume_res.map_err(|e| HandleError::Backup(format!("resume VM after backup: {e}")))?;

        Ok(())
    }

    fn service_health(&self) -> Vec<ServiceHealth> {
        self.guest
            .as_ref()
            .map_or_else(Vec::new, GuestChannel::health)
    }

    fn with_logs<R>(&self, after: u64, limit: usize, read: impl FnOnce(LogPage<'_>) -> R) -> R {
        match &self.guest {
            Some(guest) => guest.with_logs(after, limit, read),
            None => read(LogPage::empty(after)),
        }
    }

    fn record_request(&self, path: &str, status: u16, latency_ms: u64) {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(path, status, latency_ms);
    }

    fn routes(&self) -> &[IngressRoute] {
        &self.routes
    }

    fn requests(&self) -> Vec<(String, EndpointStats)> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(path, stats)| (path.to_owned(), *stats))
            .collect()
    }
}

/// Whether `/proc/<pid>/stat` describes a process that has exited but was not
/// reaped yet. The state follows the command name, which is in parentheses
/// and may itself contain spaces or parentheses.
fn process_is_zombie(stat: &str) -> bool {
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .is_some_and(|state| state == "Z" || state == "X")
}

#[cfg(test)]
mod tests {
    use super::process_is_zombie;

    #[test]
    fn zombies_are_told_apart_from_running_processes() {
        assert!(!process_is_zombie(
            "4242 (cloud-hyperviso) S 1 4242 4242 0 -1"
        ));
        assert!(!process_is_zombie("4242 (cloud-hyperviso) R 1 4242"));
        assert!(process_is_zombie("4242 (cloud-hyperviso) Z 1 4242"));
        assert!(process_is_zombie("7 (odd ) name)) Z 1 7"));
        assert!(!process_is_zombie(""));
    }
}
