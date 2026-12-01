use crate::pull::AppliedGeneration;
use crate::vmm::Handle;
use futures::{StreamExt, stream::FuturesUnordered};
use std::num::NonZeroU64;
use std::time::Duration;
use tokio::{select, sync::mpsc::Receiver, time::interval};

use super::{
    interfaces::Factory,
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

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Splits the command into its handle and id so pull reconciliation
    /// (T05) can re-key factory-built commands to desired keys. The
    /// supervisor path is unaffected.
    pub fn into_parts(self) -> (F::VmHandle, String) {
        (self.handle, self.id)
    }
}

pub enum Command<F: Factory> {
    Create(CreateCommand<F>),
    Delete(String),
}

/// Background structure that will save processes running, check their status, and make operations to the state if needed. It will be the primary writter for blocking operations
pub struct Supervisor<F: Factory> {
    state: Registry<F, Writer>,
    rx: Receiver<Command<F>>,
    /// Forgotten when a VM fails, so the next poll fetches the whole
    /// assignment and the reconciler recreates the VM.
    applied: AppliedGeneration,
}

impl<F: Factory> Supervisor<F> {
    pub fn new(
        state: Registry<F, Writer>,
        rx: Receiver<Command<F>>,
        applied: AppliedGeneration,
    ) -> Self {
        Self { state, rx, applied }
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
            Command::Create(cmd) => self.handle_create(cmd).await,
            Command::Delete(id) => self.handle_delete(id).await,
        }
    }

    async fn handle_create(&mut self, cmd: CreateCommand<F>) {
        let CreateCommand { id, handle } = cmd;

        // TODO: maybe here we can do something with the handle + the factory?

        if let Err(err) = handle.start().await {
            //TODO: let's do something more clever here and find how to keep track of what is needed to recreate the vm if we need to
            // maybe save the config in sqlite
            tracing::error!(
                log.schema = 1_u64,
                log.event = "change",
                change = "vm_start_failed",
                vm = %id,
                msg.reason = %err,
                "Failed to start VM"
            );
            return;
        }

        tracing::info!(
            log.schema = 1_u64,
            log.event = "change",
            change = "vm_created",
            vm = %id,
            "VM started successfully"
        );

        //TODO: this takes a lock and releases it very quickly.
        // The vm should already be running at this point so we could have a buffer, keep them in the buffer and then save them all at once
        // Maybe this could be done with the channel instead of recv, we use recv_many
        self.state.insert(id, handle).await;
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
        if failed.is_empty() {
            return;
        }
        for (id, err) in failed {
            tracing::warn!(
                log.schema = 1_u64,
                log.event = "change",
                change = "vm_failed",
                vm = %id,
                msg.reason = %err,
                "VM failed; it will be recreated"
            );
            self.handle_delete(id).await;
        }
        // Why: same-generation polls skip the reconciler; forgetting the
        // generation makes the next poll recreate what is gone.
        self.applied.forget();
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::Supervisor;
    use crate::pull::AppliedGeneration;
    use crate::test_support::{FakeFactory, FakeHandle, TempDb};
    use crate::vmm::registry::Registry;

    #[tokio::test]
    async fn a_failed_vm_is_dropped_and_the_generation_forgotten() {
        let (db, _guard) = TempDb::create("supervisor").await;
        let (reader, mut writer) = Registry::<FakeFactory, _>::new(db).split();
        writer
            .insert(String::from("web"), FakeHandle::healthy())
            .await;
        writer
            .insert(String::from("db"), FakeHandle::failing())
            .await;
        let applied = AppliedGeneration::new();
        applied.set(3);
        let (_tx, rx) = mpsc::channel(1);
        let mut supervisor = Supervisor::new(writer, rx, applied.clone());

        supervisor.check_health().await;

        let left: Vec<String> = reader.get().await.keys().cloned().collect();
        assert_eq!(
            left,
            ["web"],
            "the failed VM is gone, the healthy one stays"
        );
        assert_eq!(applied.get(), None, "the next poll reconciles again");
    }

    #[tokio::test]
    async fn healthy_vms_keep_the_generation() {
        let (db, _guard) = TempDb::create("supervisor").await;
        let (_reader, mut writer) = Registry::<FakeFactory, _>::new(db).split();
        writer
            .insert(String::from("web"), FakeHandle::healthy())
            .await;
        let applied = AppliedGeneration::new();
        applied.set(3);
        let (_tx, rx) = mpsc::channel(1);
        let mut supervisor = Supervisor::new(writer, rx, applied.clone());

        supervisor.check_health().await;

        assert_eq!(applied.get(), Some(3));
    }
}
