//! Runs the commands of `execute` (deployment pipeline P2): each changes
//! one VM, and its reply says whether it was applied. Commands are
//! idempotent, so the control plane may send one again after a lost reply.
//!
//! - **One at a time per VM:** a command for a VM that already has one
//!   running answers `busy`.
//! - **What is applied is stored:** each applied command edits the VM's
//!   spec in [`Applied`]; at startup, [`Executor::restore`] creates every
//!   stored VM again.
//! - **A VM comes up whole or not at all:** `createVm` boots it, waits for
//!   its guest, mounts its volumes and starts its services; when any of
//!   that fails, the VM is deleted again.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use capnp::message::ReaderOptions;
use commands::common_capnp::{command, service, vm_spec};
use service_runtime::{Action, Credential, Reload, ServiceRuntime, Systemd, UnitSpec};
use tokio::sync::{mpsc::Sender, oneshot};

use crate::{
    applied::{self, Applied, Update},
    ingress::{IngressRoute, Reach, ServiceReach},
    observe::{Observer, Settings, Startup},
    spec::{LabelsRef, RouteRef, ServiceRef},
    vmm::{Command, Factory, Handle, Reader, Registry, Spec as _},
};

/// Milliseconds since `since`.
fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// How long a guest may take to come up.
const READY_TIMEOUT: Duration = Duration::from_secs(60);
/// Bytes per MiB.
const MIB: u64 = 1024 * 1024;

/// The reply to one command.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Applied,
    Failed(String),
    /// Another command for the VM runs; nothing was done.
    Busy,
}

/// Why a command was not applied.
enum Failure {
    Busy,
    Failed(String),
}

impl<E: std::fmt::Display> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The VMs a command runs for. Why shared and not `Send`: every
/// connection's executor runs on the RPC thread's `LocalSet`.
#[derive(Debug, Default, Clone)]
struct Claims(Rc<RefCell<HashSet<String>>>);

/// A VM's claim, released on drop.
struct Claim {
    claims: Claims,
    key: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.claims.0.borrow_mut().remove(&self.key);
    }
}

impl Claims {
    fn claim(&self, key: String) -> Result<Claim, Failure> {
        if !self.0.borrow_mut().insert(key.clone()) {
            return Err(Failure::Busy);
        }
        Ok(Claim {
            claims: self.clone(),
            key,
        })
    }
}

/// The secrets services get, by name (`secrets_file`: a TOML table of
/// `name = "value"`). Read at each command, so a rotated file is used
/// from the next one.
struct Secrets(HashMap<String, String>);

impl Secrets {
    fn load(file: Option<&Path>) -> Result<Self, Failure> {
        let Some(file) = file else {
            return Ok(Self(HashMap::new()));
        };
        let text = std::fs::read_to_string(file)
            .map_err(|error| Failure::Failed(format!("secrets {}: {error}", file.display())))?;
        toml::from_str(&text)
            .map(Self)
            .map_err(|error| Failure::Failed(format!("secrets {}: {error}", file.display())))
    }

    /// `names` as credentials.
    fn credentials<'a>(&'a self, names: &[&'a str]) -> Result<Vec<Credential<'a>>, Failure> {
        names
            .iter()
            .map(|name| {
                self.0
                    .get(*name)
                    .map(|value| Credential::new(name, value.as_bytes()))
                    .ok_or_else(|| Failure::Failed(format!("no secret {name} on this worker")))
            })
            .collect()
    }
}

/// `SIGHUP`, `SIGUSR1` or `SIGUSR2`; empty: restart.
fn reload_of(signal: Option<&str>) -> Result<Reload, Failure> {
    match signal {
        None => Ok(Reload::Restart),
        Some("SIGHUP") => Ok(Reload::Signal(libc::SIGHUP)),
        Some("SIGUSR1") => Ok(Reload::Signal(libc::SIGUSR1)),
        Some("SIGUSR2") => Ok(Reload::Signal(libc::SIGUSR2)),
        Some(other) => Err(Failure::Failed(format!("unknown reload signal {other}"))),
    }
}

/// Makes `paths` exist in the worker's store, substituting the missing
/// ones (and their closures) from its substituters.
/// Answers how many were missing.
async fn realise(paths: &[&str]) -> Result<u32, Failure> {
    let missing: Vec<&str> = paths
        .iter()
        .copied()
        .filter(|path| !Path::new(path).exists())
        .collect();
    if missing.is_empty() {
        return Ok(0);
    }
    let output = tokio::process::Command::new("nix-store")
        .arg("--realise")
        .args(&missing)
        .output()
        .await
        .map_err(|error| Failure::Failed(format!("cannot run nix-store: {error}")))?;
    if output.status.success() {
        return Ok(u32::try_from(missing.len()).unwrap_or(u32::MAX));
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(Failure::Failed(format!(
        "cannot realise {}: {}",
        missing.join(" "),
        said.trim()
    )))
}

/// Each service's store paths: its package and config.
fn service_paths<'a>(services: &[ServiceRef<'a>]) -> Vec<&'a str> {
    services
        .iter()
        .flat_map(|service| std::iter::once(service.package()).chain(service.config()))
        .collect()
}

/// Starts `service`, or restarts it when it is loaded already (a start
/// sent again after a lost reply).
async fn start(
    systemd: &Systemd,
    service: &ServiceRef<'_>,
    secrets: &Secrets,
    action: Action,
) -> Result<(), Failure> {
    let credentials = secrets.credentials(service.secrets())?;
    let reload = reload_of(service.reload_signal())?;
    let unit = UnitSpec::new(
        service.name(),
        service.command(),
        service.config(),
        reload,
        &credentials,
    );
    let action = match action {
        Action::Start if systemd.status(service.name()).await?.is_some() => Action::Restart,
        action => action,
    };
    Ok(systemd.apply(&unit, action).await?)
}

/// What the executor needs besides the registry and the supervisor.
pub struct Setup<F: Factory> {
    factory: F,
    applied: Applied,
    secrets: Option<PathBuf>,
    observe: Settings,
}

impl<F: Factory> Setup<F> {
    #[must_use]
    pub fn new(factory: F, applied: Applied, secrets: Option<PathBuf>, observe: Settings) -> Self {
        Self {
            factory,
            applied,
            secrets,
            observe,
        }
    }

    #[must_use]
    pub fn observe(&self) -> Settings {
        self.observe
    }

    #[must_use]
    pub fn into_executor(self, state: Registry<F, Reader>, tx: Sender<Command<F>>) -> Executor<F> {
        let observer = Observer::new(self.observe.metrics().buffer_bytes());
        Executor::new(
            state,
            self.factory,
            tx,
            self.applied,
            self.secrets,
            observer,
        )
    }
}

/// Runs commands against this worker's VMs.
pub struct Executor<F: Factory> {
    state: Registry<F, Reader>,
    factory: F,
    tx: Sender<Command<F>>,
    applied: Applied,
    secrets: Option<Rc<Path>>,
    claims: Claims,
    observer: Observer,
    /// What each VM may call, for the ingress.
    reach: Reach,
}

impl<F: Factory> Clone for Executor<F> {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
            factory: self.factory.clone(),
            tx: self.tx.clone(),
            applied: self.applied.clone(),
            secrets: self.secrets.clone(),
            claims: self.claims.clone(),
            observer: self.observer.clone(),
            reach: self.reach.clone(),
        }
    }
}

impl<F: Factory> Executor<F> {
    #[must_use]
    pub fn new(
        state: Registry<F, Reader>,
        factory: F,
        tx: Sender<Command<F>>,
        applied: Applied,
        secrets: Option<PathBuf>,
        observer: Observer,
    ) -> Self {
        Self {
            state,
            factory,
            tx,
            applied,
            secrets: secrets.map(Rc::from),
            claims: Claims::default(),
            observer,
            reach: Reach::default(),
        }
    }

    #[must_use]
    pub fn factory(&self) -> &F {
        &self.factory
    }

    #[must_use]
    pub fn observer(&self) -> &Observer {
        &self.observer
    }

    #[must_use]
    pub fn applied(&self) -> &Applied {
        &self.applied
    }

    #[must_use]
    pub fn state(&self) -> &Registry<F, Reader> {
        &self.state
    }

    /// What each VM may call; the ingress reads it.
    #[must_use]
    pub fn reach(&self) -> &Reach {
        &self.reach
    }

    /// Runs `command`.
    pub async fn execute(&self, command: command::Reader<'_, F::BackendConfig>) -> Outcome {
        match self.run(command).await {
            Ok(()) => Outcome::Applied,
            Err(failure) => failure.into(),
        }
    }

    /// Creates every VM whose spec was applied before the worker stopped.
    pub async fn restore(&self) {
        let keys = match self.applied.keys() {
            Ok(keys) => keys,
            Err(error) => {
                tracing::error!(%error, "cannot list the applied specs; nothing restored");
                return;
            }
        };
        for key in keys {
            let restored = match self.applied.read(&key) {
                Ok(bytes) => self.restore_one(&bytes).await,
                Err(error) => Err(error.into()),
            };
            match restored {
                Ok(()) => tracing::info!(
                    log.schema = 1_u64,
                    log.event = "change",
                    change = "vm_restored",
                    vm = %key,
                    "VM restored from its applied spec"
                ),
                Err(failure) => tracing::warn!(
                    log.schema = 1_u64,
                    log.event = "change",
                    change = "vm_restore_failed",
                    vm = %key,
                    msg.reason = %describe(&failure),
                    "VM not restored; the control plane creates it again"
                ),
            }
        }
    }

    async fn restore_one(&self, bytes: &[u8]) -> Result<(), Failure> {
        let message =
            capnp::serialize::read_message_from_flat_slice(&mut &bytes[..], ReaderOptions::new())?;
        self.create_vm(message.get_root()?, false).await
    }

    async fn run(&self, command: command::Reader<'_, F::BackendConfig>) -> Result<(), Failure> {
        match command.which()? {
            command::Which::CreateVm(spec) => self.create_vm(spec?, true).await,
            command::Which::DeleteVm(labels) => {
                let key = LabelsRef::read(labels?)?.key();
                let _claim = self.claims.claim(key.clone())?;
                self.delete(&key).await;
                Ok(self.applied.remove(&key)?)
            }
            command::Which::ResizeVm(resize) => {
                let resize = resize?;
                let key = LabelsRef::read(resize.get_vm()?)?.key();
                let _claim = self.claims.claim(key.clone())?;
                let (cpus, memory_mib) = (resize.get_cpus(), resize.get_memory_mi_b());
                {
                    let vms = self.state.get().await;
                    let vm = vms.get(&key).ok_or_else(|| not_running(&key))?;
                    vm.resize(cpus, memory_mib * MIB).await?;
                }
                self.observer.event(
                    "vm_resized",
                    &key,
                    "",
                    format!("cpus {cpus}, memory {memory_mib} MiB"),
                );
                Ok(self.applied.edit::<F::BackendConfig>(&key, |_, mut spec| {
                    F::resize_spec(spec.reborrow().get_spec()?, cpus, memory_mib)
                })?)
            }
            command::Which::StartService(command) => {
                self.put_service(command?, Action::Start).await
            }
            command::Which::RestartService(command) => {
                self.put_service(command?, Action::Restart).await
            }
            command::Which::ReloadService(command) => self.reload_service(command?).await,
            command::Which::UpdateService(command) => self.update_service(command?).await,
            command::Which::StopService(command) => {
                let command = command?;
                let key = LabelsRef::read(command.get_vm()?)?.key();
                let name = command.get_service()?.to_str()?;
                let _claim = self.claims.claim(key.clone())?;
                self.services(&key).await?.stop(name).await?;
                self.observer.service_stopped(&key, name);
                self.observer
                    .event("service_stopped", &key, name, String::new());
                self.with_vm(&key, |vm| vm.set_routes(name, Vec::new()))
                    .await;
                self.reach.drop_service(&key, name);
                Ok(self.applied.edit::<F::BackendConfig>(&key, |old, spec| {
                    applied::drop_service(old, spec, name)
                })?)
            }
        }
    }

    /// Creates the VM `spec` describes; `save` stores it as applied.
    async fn create_vm(
        &self,
        spec: vm_spec::Reader<'_, F::BackendConfig>,
        save: bool,
    ) -> Result<(), Failure> {
        let labels = LabelsRef::read(spec.get_labels()?)?;
        let key = labels.key();
        let _claim = self.claims.claim(key.clone())?;
        if self.state.exists(&key).await {
            return if self.applied.same(&key, spec)? {
                Ok(())
            } else {
                Err(Failure::Failed(format!(
                    "{key} runs another spec; delete it first"
                )))
            };
        }
        let mut services = Vec::new();
        for service in spec.get_services()? {
            services.push(ServiceRef::read(service)?);
        }
        let secrets = Secrets::load(self.secrets.as_deref())?;
        for service in &services {
            secrets.credentials(service.secrets())?;
        }
        let parsed = F::CreateVmSpec::try_from(spec)?;
        let volumes = parsed.volumes();
        let mut paths = parsed.store_paths();
        paths.extend(service_paths(&services));
        let downloading = Instant::now();
        let fetched = realise(&paths).await?;
        let download_ms = millis(downloading);
        drop(paths);

        let booting = Instant::now();
        let (created, ready) = self.factory.create_vm(parsed).await?;
        let (reply, booted) = oneshot::channel();
        self.tx
            .send(Command::Create(created, reply))
            .await
            .map_err(|_| Failure::Failed(String::from("the supervisor is down")))?;
        booted
            .await
            .map_err(|_| Failure::Failed(String::from("the supervisor is down")))??;
        let boot_ms = millis(booting);
        let readying = Instant::now();
        if !ready.wait(READY_TIMEOUT).await {
            self.delete(&key).await;
            return Err(Failure::Failed(format!(
                "{key}: the guest did not come up within {}s",
                READY_TIMEOUT.as_secs()
            )));
        }
        let ready_ms = millis(readying);
        self.observer
            .created(&key, Startup::new(download_ms, fetched, boot_ms, ready_ms));
        self.observer.event(
            "vm_created",
            &key,
            "",
            format!(
                "download {download_ms}ms ({fetched} paths fetched), boot {boot_ms}ms, ready {ready_ms}ms"
            ),
        );
        let up = async {
            let systemd = self.services(&key).await?;
            for (serial, mount) in volumes {
                systemd.mount_volume(serial, mount).await?;
            }
            for service in &services {
                start(&systemd, service, &secrets, Action::Start).await?;
                self.observer.service_started(&key, service.name());
            }
            Ok::<_, Failure>(())
        };
        if let Err(failure) = up.await {
            self.delete(&key).await;
            return Err(failure);
        }
        for service in spec.get_services()? {
            let name = service.get_name()?.to_str()?;
            self.reach.put(
                &key,
                ServiceReach::read(name, service.get_ports()?, service.get_calls()?)?,
            );
        }
        if save {
            self.applied.save(&key, spec)?;
        }
        Ok(())
    }

    /// `startService` and `restartService`.
    async fn put_service(
        &self,
        command: commands::common_capnp::service_command::Reader<'_>,
        action: Action,
    ) -> Result<(), Failure> {
        let key = LabelsRef::read(command.get_vm()?)?.key();
        let wire = command.get_service()?;
        let service = ServiceRef::read(wire)?;
        let _claim = self.claims.claim(key.clone())?;
        let secrets = Secrets::load(self.secrets.as_deref())?;
        realise(&service_paths(std::slice::from_ref(&service))).await?;
        let systemd = self.services(&key).await?;
        start(&systemd, &service, &secrets, action).await?;
        self.observer.service_started(&key, service.name());
        self.reach.put(
            &key,
            ServiceReach::read(service.name(), wire.get_ports()?, wire.get_calls()?)?,
        );
        Ok(self
            .applied
            .edit::<F::BackendConfig>(&key, |old, spec| applied::put_service(old, spec, wire))?)
    }

    /// `reloadService`: the stored service with its new config.
    async fn reload_service(
        &self,
        command: commands::common_capnp::reload_command::Reader<'_>,
    ) -> Result<(), Failure> {
        let key = LabelsRef::read(command.get_vm()?)?.key();
        let name = command.get_service()?.to_str()?;
        let config = command.get_config()?.to_str()?;
        let signal = command.get_signal()?.to_str()?;
        let _claim = self.claims.claim(key.clone())?;
        realise(&[config]).await?;
        let bytes = self.applied.read(&key)?;
        let stored =
            capnp::serialize::read_message_from_flat_slice(&mut &bytes[..], ReaderOptions::new())?;
        let spec: vm_spec::Reader<'_, F::BackendConfig> = stored.get_root()?;
        let wire = spec
            .get_services()?
            .iter()
            .find(|service| service_named(*service, name))
            .ok_or_else(|| Failure::Failed(format!("{key} has no service {name}")))?;
        let service = ServiceRef::read(wire)?;
        let secrets = Secrets::load(self.secrets.as_deref())?;
        let credentials = secrets.credentials(service.secrets())?;
        let reload = reload_of((!signal.is_empty()).then_some(signal))?;
        let unit = UnitSpec::new(name, service.command(), Some(config), reload, &credentials);
        self.services(&key)
            .await?
            .apply(&unit, Action::Reload)
            .await?;
        self.observer
            .event("service_reloaded", &key, name, format!("config {config}"));
        Ok(self.applied.edit::<F::BackendConfig>(&key, |_, spec| {
            applied::reload_service(spec, name, config, signal)
        })?)
    }

    /// `updateService`: its routes now, the rest stored.
    async fn update_service(
        &self,
        command: commands::common_capnp::update_command::Reader<'_>,
    ) -> Result<(), Failure> {
        let key = LabelsRef::read(command.get_vm()?)?.key();
        let name = command.get_service()?.to_str()?;
        let update = Update::read(command)?;
        let _claim = self.claims.claim(key.clone())?;
        let mut routes = Vec::new();
        for route in update.routes() {
            let route = RouteRef::read(route)?;
            routes.push(IngressRoute::new(
                route.host(),
                route.service(),
                route.port(),
            ));
        }
        if !self.with_vm(&key, |vm| vm.set_routes(name, routes)).await {
            return Err(not_running(&key));
        }
        self.reach.put(
            &key,
            ServiceReach::read(name, command.get_ports()?, command.get_calls()?)?,
        );
        self.observer
            .event("service_updated", &key, name, String::new());
        Ok(self.applied.edit::<F::BackendConfig>(&key, |old, spec| {
            applied::update_service(old, spec, name, &update)
        })?)
    }

    /// Runs `with` on the VM `key`; false when it does not run.
    async fn with_vm(&self, key: &str, with: impl FnOnce(&F::VmHandle)) -> bool {
        let vms = self.state.get().await;
        vms.get(key).map(with).is_some()
    }

    /// The guest systemd of the VM `key`.
    async fn services(&self, key: &str) -> Result<Systemd, Failure> {
        let vms = self.state.get().await;
        let vm = vms.get(key).ok_or_else(|| not_running(key))?;
        Ok(vm.services().await?)
    }

    /// Deletes the VM `key`, if it runs.
    async fn delete(&self, key: &str) {
        self.observer.forget(key);
        self.reach.drop_vm(key);
        self.observer.event("vm_deleted", key, "", String::new());
        let (reply, deleted) = oneshot::channel();
        if self
            .tx
            .send(Command::Delete(key.to_owned(), reply))
            .await
            .is_ok()
        {
            let _ = deleted.await;
        }
    }
}

fn service_named(service: service::Reader<'_>, name: &str) -> bool {
    service
        .get_name()
        .ok()
        .and_then(|found| found.to_str().ok())
        == Some(name)
}

fn not_running(key: &str) -> Failure {
    Failure::Failed(format!("{key} does not run here"))
}

fn describe(failure: &Failure) -> &str {
    match failure {
        Failure::Busy => "busy",
        Failure::Failed(error) => error,
    }
}

impl From<Failure> for Outcome {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Busy => Self::Busy,
            Failure::Failed(error) => Self::Failed(error),
        }
    }
}
