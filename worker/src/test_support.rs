//! Test-only fakes: fake VMM backend plus temp sqlite databases.
//!
//! Never compiled into the real binary (module is `#[cfg(test)]`). Shared by
//! config and pull-loop tests so both speak the same fake backend.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use serde::Deserialize;

use crate::{
    database::Database,
    vmm::{CreateCommand, Error as VmmError, Factory, Handle, HandleError, Ready, Spec, VmStats},
};

/// Fake backend config: empty, deserializes from `{}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct FakeConfig {}

/// Fake creation spec: wire content is irrelevant, so conversion always
/// succeeds.
#[derive(Debug, Clone)]
pub struct FakeSpec;

impl Spec<'_> for FakeSpec {}

/// Fake VM handle with programmable health (T06 heartbeat tests reuse this).
#[derive(Debug)]
pub struct FakeHandle {
    ip: String,
    healthy: bool,
    routes: Vec<crate::ingress::IngressRoute>,
    requests: std::sync::Mutex<crate::guest::RequestCounters>,
}

impl FakeHandle {
    /// Handle reporting healthy.
    pub fn healthy() -> Self {
        Self {
            ip: "10.0.0.99".to_string(),
            healthy: true,
            routes: Vec::new(),
            requests: std::sync::Mutex::default(),
        }
    }

    /// A healthy handle at `ip`, reached by the ingress through `route`.
    pub fn serving(ip: &str, route: crate::ingress::IngressRoute) -> Self {
        Self {
            ip: ip.to_owned(),
            healthy: true,
            routes: vec![route],
            requests: std::sync::Mutex::default(),
        }
    }

    /// Handle reporting failed health (heartbeat tests).
    pub fn failing() -> Self {
        Self {
            ip: "10.0.0.99".to_string(),
            healthy: false,
            routes: Vec::new(),
            requests: std::sync::Mutex::default(),
        }
    }
}

#[allow(
    unknown_lints,
    clippy::unused_async_trait_impl,
    reason = "fakes keep the trait's async shape"
)]
impl Handle for FakeHandle {
    fn stats(&self) -> impl Future<Output = VmStats> + Send {
        std::future::ready(VmStats::default())
    }

    fn ip(&self) -> &str {
        &self.ip
    }

    fn route(&self, host: &str) -> Option<crate::ingress::IngressRoute> {
        self.routes
            .iter()
            .find(|route| route.host().eq_ignore_ascii_case(host))
            .cloned()
    }

    fn record_request(&self, path: &str, status: u16, latency_ms: u64) {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(path, status, latency_ms);
    }

    fn requests(&self) -> Vec<(String, crate::guest::EndpointStats)> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(path, stats)| (path.to_owned(), *stats))
            .collect()
    }

    async fn start(&self) -> Result<(), HandleError> {
        Ok(())
    }

    async fn delete(self) -> Result<(), HandleError> {
        Ok(())
    }

    async fn health(&self) -> Result<(), HandleError> {
        if self.healthy {
            Ok(())
        } else {
            Err(HandleError::Start("fake unhealthy".to_string()))
        }
    }

    async fn pause(&self) -> Result<(), HandleError> {
        Ok(())
    }

    async fn resume(&self) -> Result<(), HandleError> {
        Ok(())
    }
}

/// Fake factory: infallible creation, [`Handle`]s never touch a hypervisor.
#[derive(Debug, Clone, Default)]
pub struct FakeFactory;

#[allow(
    unknown_lints,
    clippy::unused_async_trait_impl,
    reason = "fakes keep the trait's async shape"
)]
impl Factory for FakeFactory {
    type VmHandle = FakeHandle;
    type Config = FakeConfig;
    type BackendConfig = capnp::any_pointer::Owned;
    type CreateVmSpec<'a> = FakeSpec;

    async fn create_vm(
        &self,
        _source: Self::CreateVmSpec<'_>,
    ) -> Result<(CreateCommand<Self>, Ready), VmmError> {
        Ok((
            CreateCommand::new(FakeHandle::healthy(), String::from("fake-id")),
            Ready::now(),
        ))
    }
}

impl<'a> TryFrom<commands::common_capnp::vm_spec::Reader<'a, capnp::any_pointer::Owned>>
    for FakeSpec
{
    type Error = capnp::Error;

    fn try_from(
        _: commands::common_capnp::vm_spec::Reader<'a, capnp::any_pointer::Owned>,
    ) -> Result<Self, Self::Error> {
        Ok(FakeSpec)
    }
}

/// Temp sqlite database file, removed on drop (with WAL sidecars).
pub struct TempDb {
    path: PathBuf,
}

impl TempDb {
    /// Creates a fresh migrated database at a unique temp path.
    pub async fn create(name: &str) -> (Database, Self) {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "procurator-{name}-{}-{}.db",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let url = format!("sqlite:{}", path.display());
        let db = Database::new(&url).await;
        (db, Self { path })
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut path = self.path.as_os_str().to_owned();
            path.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(path));
        }
    }
}

/// An executor over `registry` whose supervisor never answers, and whose
/// applied specs live in a directory no test writes.
pub fn executor(
    registry: crate::vmm::Registry<FakeFactory, crate::vmm::Reader>,
) -> crate::executor::Executor<FakeFactory> {
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    crate::executor::Executor::new(
        registry,
        FakeFactory,
        tx,
        crate::applied::Applied::new(std::env::temp_dir().join("procurator-worker-tests-none")),
        None,
        crate::observe::Observer::new(1 << 20),
    )
}
