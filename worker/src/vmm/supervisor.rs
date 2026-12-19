use crate::vmm::Handle;
use futures::{StreamExt, stream::FuturesUnordered};
use std::num::NonZeroU64;
use std::time::Duration;
use tokio::{
    select,
    sync::{mpsc::Receiver, oneshot},
    time::interval,
};

use super::{
    interfaces::{Factory, HandleError},
    registry::{Registry, Writer},
};

pub struct CreateCommand<F: Factory> {
    handle: F::VmHandle,
    id: String,
}

impl<F: Factory> CreateCommand<F> {
    pub fn new(handle: F::VmHandle, id: String) -> Self {
        Self { handle, id }
    }
}

/// What the supervisor does to the registry.
pub enum Command<F: Factory> {
    /// Boots the VM and keeps it; the reply says whether it booted.
    Create(CreateCommand<F>, oneshot::Sender<Result<(), HandleError>>),
    /// Deletes the VM if it runs; the reply comes once it is gone.
    Delete(String, oneshot::Sender<()>),
}

/// The only writer of the registry: boots and keeps VMs, deletes them, and
/// drops the ones that fail health. Callers make sure a key is never
/// created twice (the executor holds it while it works).
pub struct Supervisor<F: Factory> {
    state: Registry<F, Writer>,
    rx: Receiver<Command<F>>,
}

impl<F: Factory> Supervisor<F> {
    pub fn new(state: Registry<F, Writer>, rx: Receiver<Command<F>>) -> Self {
        Self { state, rx }
    }

    pub async fn run(mut self, health_tick_millis: NonZeroU64) {
        let period = Duration::from_millis(health_tick_millis.get());
        let mut ticker = interval(period);

        loop {
            select! {
                _ = ticker.tick() => self.check_health().await,
                Some(v) = self.rx.recv() => self.handle_command(v).await,
            }
        }
    }

    async fn handle_command(&mut self, cmd: Command<F>) {
        match cmd {
            Command::Create(cmd, reply) => {
                let _ = reply.send(self.handle_create(cmd).await);
            }
            Command::Delete(id, reply) => {
                self.handle_delete(id).await;
                let _ = reply.send(());
            }
        }
    }

    async fn handle_create(&mut self, cmd: CreateCommand<F>) -> Result<(), HandleError> {
        let CreateCommand { id, handle } = cmd;
        if let Err(err) = handle.start().await {
            tracing::error!(
                log.schema = 1_u64,
                log.event = "change",
                change = "vm_start_failed",
                vm = %id,
                msg.reason = %err,
                "Failed to start VM"
            );
            if let Err(cleanup) = handle.delete().await {
                tracing::error!(vm = %id, error = %cleanup, "Failed to clean up a VM that did not start");
            }
            return Err(err);
        }

        tracing::info!(
            log.schema = 1_u64,
            log.event = "change",
            change = "vm_created",
            vm = %id,
            "VM started successfully"
        );

        self.state.insert(id, handle).await;
        Ok(())
    }

    //TODO: maybe we want a stop function that can resume

    async fn handle_delete(&mut self, id: String) {
        if let Some(handle) = self.state.remove(&id).await {
            if let Err(err) = handle.delete().await {
                //TODO: here we could maybe use the factory to do the cleanup and avoid charging the handle with so much state
                tracing::error!(id = %id, error = %err, "Failed to delete VM");
            }
            tracing::info!(
                log.schema = 1_u64,
                log.event = "change",
                change = "vm_deleted",
                vm = %id,
                "VM deleted successfully"
            );
        } else {
            tracing::warn!(id = %id, "Received delete command for non-existent VM");
        }
    }

    async fn check_health(&mut self) {
        let guard = self.state.get().await;

        let mut futs: FuturesUnordered<_> = FuturesUnordered::new();

        tracing::info!(number_vm = guard.len(), "Running health checks for all VMs");

        if guard.is_empty() {
            tracing::debug!("No VMs to check health for");
            return;
        }

        for (id, handle) in guard.iter() {
            futs.push(async move { (id, handle.health().await) });
        }

        // Drive all health checks concurrently and log results as they complete.
        let mut failed = Vec::new();
        while let Some((id, res)) = futs.next().await {
            match res {
                Ok(()) => tracing::debug!(id = %id, "health OK"),
                Err(e) => failed.push((id.clone(), e)),
            }
        }
        drop(futs);
        drop(guard);
        for (id, err) in failed {
            tracing::warn!(
                log.schema = 1_u64,
                log.event = "change",
                change = "vm_failed",
                vm = %id,
                msg.reason = %err,
                "VM failed; dropped until the control plane recreates it"
            );
            self.handle_delete(id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::Supervisor;
    use crate::test_support::{FakeFactory, FakeHandle, TempDb};
    use crate::vmm::registry::Registry;

    #[tokio::test]
    async fn a_failed_vm_is_dropped_and_a_healthy_one_stays() {
        let (db, _guard) = TempDb::create("supervisor").await;
        let (reader, mut writer) = Registry::<FakeFactory, _>::new(db).split();
        writer
            .insert(String::from("web"), FakeHandle::healthy())
            .await;
        writer
            .insert(String::from("db"), FakeHandle::failing())
            .await;
        let (_tx, rx) = mpsc::channel(1);
        let mut supervisor = Supervisor::new(writer, rx);

        supervisor.check_health().await;

        let left: Vec<String> = reader.get().await.keys().cloned().collect();
        assert_eq!(
            left,
            ["web"],
            "the failed VM is gone, the healthy one stays"
        );
    }
}
