use std::{
    path::PathBuf,
    sync::{
        Mutex, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use service_runtime::{RuntimeError, Systemd};
use tokio::{process::Child, task::AbortHandle};
use tracing::{debug, error, warn};

use crate::{
    ch::ip_allocator::IpAllocator,
    ch::tap::{Persisted, Tap},
    guest::{EndpointStats, GuestChannel, LogPage, RequestCounters, Span},
    ingress::IngressRoute,
    metrics,
    vmm::{Handle as VmHandle, HandleError, Labels, Network, VmStats},
};

use super::client::Client;

/// The guest port systemd's bus listens on (`nix/lib/vm/runtime.nix`).
const BUS_PORT: u32 = 5000;

/// One cloud-hypervisor VM: its processes, its TAP and lease, and what the
/// worker keeps about it.
pub struct Handle {
    /// The client to communicate with the cloud-hypervisor process.
    client: Client,
    /// The cloud-hypervisor process, killed on delete.
    child: Child,
    /// Serves the store to the VM; killed on delete.
    virtiofsd: Child,
    /// Per-VM working directory (sockets, serial log).
    vm_dir: PathBuf,
    /// The VM's volume files, copied by `backup`.
    volumes: Vec<String>,
    /// Where snapshots and disk backups go: `<state_dir>/backups`.
    backups: PathBuf,
    /// Set by `pause`, cleared by `resume`.
    paused: AtomicBool,
    /// The TAP interface used by the VM, deleted with it.
    tap: Tap<Persisted>,
    tap_name: String,
    mac: String,
    bridge: String,
    vm_id: String,
    lease_allocator: IpAllocator,
    ip: String,
    /// When the handle was created, for uptime in state lines.
    created: Instant,
    /// Logs and health checks from the guest; none when it couldn't listen.
    guest: Option<GuestChannel>,
    /// The ready listener, stopped on delete if the guest never said it.
    notify: AbortHandle,
    /// Why a Mutex: the proxy counts from its tasks while the heartbeat reads.
    requests: Mutex<RequestCounters>,
    /// What the ingress routes here. Why a lock: `updateService` replaces a
    /// service's routes while the ingress reads them.
    routes: RwLock<Vec<IngressRoute>>,
    labels: Labels,
}

impl Handle {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: Client,
        child: Child,
        virtiofsd: Child,
        (vm_dir, volumes, backups): (PathBuf, Vec<String>, PathBuf),
        tap: Tap<Persisted>,
        network: (String, String, String),
        vm_id: String,
        lease: (IpAllocator, String),
        guest: (Option<GuestChannel>, AbortHandle),
        routes: Vec<IngressRoute>,
        labels: Labels,
    ) -> Self {
        let (tap_name, mac, bridge) = network;
        let (lease_allocator, ip) = lease;
        let (guest, notify) = guest;
        Self {
            client,
            child,
            virtiofsd,
            vm_dir,
            volumes,
            backups,
            paused: AtomicBool::new(false),
            tap,
            tap_name,
            mac,
            bridge,
            vm_id,
            lease_allocator,
            ip,
            created: Instant::now(),
            guest,
            notify,
            requests: Mutex::new(RequestCounters::default()),
            routes: RwLock::new(routes),
            labels,
        }
    }

    /// A new directory `<backups>/<vm id>/<unix time>-<kind>`.
    async fn backup_dir(&self, kind: &str) -> Result<PathBuf, HandleError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let directory = self.backups.join(&self.vm_id).join(format!("{now}-{kind}"));
        tokio::fs::create_dir_all(&directory).await.map_err(|e| {
            HandleError::Lifecycle(format!("cannot create {}: {e}", directory.display()))
        })?;
        Ok(directory)
    }

    /// Runs `work` with the VM paused, then resumes it unless an operator
    /// had paused it.
    async fn while_paused<E: std::fmt::Display>(
        &self,
        work: impl Future<Output = Result<(), E>>,
    ) -> Result<(), HandleError> {
        let was_paused = self.paused.load(Ordering::Relaxed);
        if !was_paused {
            self.client
                .pause()
                .await
                .map_err(|e| HandleError::Lifecycle(format!("pause VM: {e}")))?;
        }
        let done = work
            .await
            .map_err(|e| HandleError::Lifecycle(e.to_string()));
        if !was_paused && let Err(e) = self.client.resume().await {
            error!(vm_id = %self.vm_id, %e, "resume after a snapshot or backup failed");
            return Err(HandleError::Lifecycle(format!("resume VM: {e}")));
        }
        done
    }

    async fn cleanup(mut self) -> Result<(), HandleError> {
        debug!(vm_id = %self.vm_id, "Cleaning up VM");
        self.notify.abort();

        if let Err(err) = self.client.kill().await {
            error!(vm_id = %self.vm_id, error = %err, "Failed to delete the VM through cloud-hypervisor");
        }
        if let Err(err) = self.child.kill().await {
            error!(vm_id = %self.vm_id, error = %err, "Failed to kill cloud-hypervisor");
        }
        if let Err(err) = self.virtiofsd.kill().await {
            error!(vm_id = %self.vm_id, error = %err, "Failed to kill virtiofsd");
        }

        if let Err(err) = self.lease_allocator.release(&self.vm_id).await {
            warn!(vm_id = %self.vm_id, error = %err, "Failed to release IP lease");
        }

        if self.vm_dir.exists()
            && let Err(err) = tokio::fs::remove_dir_all(&self.vm_dir).await
        {
            error!(path = %self.vm_dir.display(), error = %err, "Failed to remove the VM directory");
        }

        self.tap
            .delete()
            .await
            .map_err(|e| HandleError::Cleanup(format!("Failed to delete TAP interface: {e}")))
    }
}

impl VmHandle for Handle {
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

    async fn delete(self) -> Result<(), HandleError> {
        self.cleanup().await
    }

    /// Healthy while its cloud-hypervisor and virtiofsd processes run.
    /// Why a /proc read: the processes are not reaped here (`&self`), so a
    /// dead one stays a zombie until it is.
    async fn health(&self) -> Result<(), HandleError> {
        for (process, name) in [
            (&self.child, "cloud-hypervisor"),
            (&self.virtiofsd, "virtiofsd"),
        ] {
            let Some(pid) = process.id() else {
                return Err(HandleError::Start(format!("{name} exited")));
            };
            match tokio::fs::read_to_string(format!("/proc/{pid}/stat")).await {
                Ok(stat) if !process_is_zombie(&stat) => {}
                Ok(_) => return Err(HandleError::Start(format!("{name} exited"))),
                Err(err) => {
                    return Err(HandleError::Start(format!(
                        "{name} (pid {pid}) is gone: {err}"
                    )));
                }
            }
        }
        Ok(())
    }

    async fn pause(&self) -> Result<(), HandleError> {
        debug!(vm_id = %self.vm_id, "pausing VM");
        self.client
            .pause()
            .await
            .map_err(|e| HandleError::Lifecycle(format!("pause VM: {e}")))?;
        self.paused.store(true, Ordering::Relaxed);
        Ok(())
    }

    async fn resume(&self) -> Result<(), HandleError> {
        debug!(vm_id = %self.vm_id, "resuming VM");
        self.client
            .resume()
            .await
            .map_err(|e| HandleError::Lifecycle(format!("resume VM: {e}")))?;
        self.paused.store(false, Ordering::Relaxed);
        Ok(())
    }

    fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    async fn snapshot(&self) -> Result<PathBuf, HandleError> {
        let directory = self.backup_dir("snapshot").await?;
        self.while_paused(self.client.snapshot(&directory)).await?;
        Ok(directory)
    }

    async fn backup(&self) -> Result<PathBuf, HandleError> {
        if self.volumes.is_empty() {
            return Err(HandleError::Lifecycle(String::from(
                "the VM has no volumes",
            )));
        }
        let directory = self.backup_dir("disks").await?;
        self.while_paused(copy_volumes(&self.volumes, &directory))
            .await?;
        Ok(directory)
    }

    async fn resize(&self, cpus: u32, memory_bytes: u64) -> Result<(), HandleError> {
        self.client
            .resize(cpus, memory_bytes)
            .await
            .map_err(|e| HandleError::Lifecycle(format!("resize VM: {e}")))
    }

    async fn services(&self) -> Result<Systemd, RuntimeError> {
        Systemd::vsock(&self.vm_dir.join("vsock.sock"), BUS_PORT).await
    }

    fn labels(&self) -> Option<&Labels> {
        Some(&self.labels)
    }

    fn network(&self) -> Option<Network<'_>> {
        Some(Network::new(&self.tap_name, &self.mac, &self.bridge))
    }

    fn route(&self, host: &str) -> Option<IngressRoute> {
        self.routes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|route| route.host().eq_ignore_ascii_case(host))
            .cloned()
    }

    fn set_routes(&self, service: &str, routes: Vec<IngressRoute>) {
        let mut kept = self.routes.write().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|route| route.service() != service);
        kept.extend(routes);
    }

    fn with_logs<R>(
        &self,
        after: u64,
        limit: usize,
        service: Option<&str>,
        read: impl FnOnce(LogPage<'_>) -> R,
    ) -> R {
        match &self.guest {
            Some(guest) => guest.with_logs(after, limit, service, read),
            None => read(LogPage::empty(after)),
        }
    }

    fn record_request(&self, path: &str, status: u16, latency_ms: u64) {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(path, status, latency_ms);
    }

    fn requests(&self) -> Vec<(String, EndpointStats)> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(path, stats)| (path.to_owned(), *stats))
            .collect()
    }

    fn spans(&self) -> Vec<(String, EndpointStats)> {
        self.guest.as_ref().map_or_default(GuestChannel::spans)
    }

    fn trace(&self, trace_id: &str, out: &mut Vec<Span>) {
        if let Some(guest) = &self.guest {
            guest.trace(trace_id, out);
        }
    }
}

/// Whether `/proc/<pid>/stat` describes a process that has exited but was not
/// reaped yet. The state follows the command name, which is in parentheses
/// and may itself contain spaces or parentheses.
/// Copies each volume file into `directory`, sparse, and by reflink where
/// the filesystem can.
async fn copy_volumes(volumes: &[String], directory: &std::path::Path) -> Result<(), String> {
    for volume in volumes {
        let status = tokio::process::Command::new("cp")
            .args(["--reflink=auto", "--sparse=always", "--"])
            .arg(volume)
            .arg(directory)
            .status()
            .await
            .map_err(|e| format!("cp: {e}"))?;
        if !status.success() {
            return Err(format!("copying {volume} failed: {status}"));
        }
    }
    Ok(())
}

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
