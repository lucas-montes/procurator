//! The registered workers: the `Worker` capability each worker handed over
//! in `register`, over the connection the worker opened (deployment
//! pipeline P2). The control plane never dials a worker.
//!
//! A session lives as long as its connection: a worker that registers again
//! replaces it, and a closed connection drops the sessions it registered.
//! It also keeps the worker's last pulled `inventory`, pulled again only
//! when a heartbeat shows another inventory version, and where the next
//! `metrics(since)` pull starts.
//!
//! The capability type is fixed to `any_pointer::Owned`: the generated
//! `get_worker_results` setter is branded that way regardless of the
//! interface's `BackendConfig`, and capabilities are untyped on the wire, so
//! erasing the backend parameter at this boundary is sound.

use std::cell::RefCell;
use std::fmt::{Display, Formatter};

use commands::worker_capnp::worker::Client as WorkerClient;

use crate::registry::WorkerId;

/// Which accepted connection a session came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connection(u64);

impl Connection {
    pub fn new(number: u64) -> Self {
        Self(number)
    }
}

/// Live worker capabilities, by worker. Lives on the RPC thread, since
/// capability clients are not `Send`.
#[derive(Default)]
pub struct Sessions {
    sessions: RefCell<Vec<Session>>,
}

struct Session {
    worker: WorkerId,
    connection: Connection,
    client: WorkerClient<capnp::any_pointer::Owned>,
    /// The last inventory pulled; none until the first pull.
    inventory: Option<Inventory>,
    /// The `since` of the next metrics pull: 0 pulls all the worker keeps.
    since: u64,
}

/// One session to pull metrics from.
pub struct Pull {
    worker: WorkerId,
    connection: Connection,
    client: WorkerClient<capnp::any_pointer::Owned>,
    since: u64,
}

impl Pull {
    pub fn worker(&self) -> &WorkerId {
        &self.worker
    }

    pub fn client(&self) -> &WorkerClient<capnp::any_pointer::Owned> {
        &self.client
    }

    pub fn since(&self) -> u64 {
        self.since
    }
}

/// What a worker's `inventory` answered, kept for its IPs.
pub struct Inventory {
    version: u64,
    /// Each VM by id, with its IP.
    ips: Vec<(String, String)>,
}

impl Inventory {
    pub fn new(version: u64, ips: Vec<(String, String)>) -> Self {
        Self { version, ips }
    }
}

impl Sessions {
    /// `worker` registered `client` on `connection`; any earlier session of
    /// the same worker is replaced.
    pub fn register(
        &self,
        worker: WorkerId,
        connection: Connection,
        client: WorkerClient<capnp::any_pointer::Owned>,
    ) {
        let mut sessions = self.sessions.borrow_mut();
        sessions.retain(|session| session.worker != worker);
        sessions.push(Session {
            worker,
            connection,
            client,
            inventory: None,
            since: 0,
        });
    }

    /// `connection` closed: its sessions end. Returns the workers whose
    /// session ended.
    pub fn disconnect(&self, connection: Connection) -> Vec<WorkerId> {
        let mut ended = Vec::new();
        self.sessions.borrow_mut().retain(|session| {
            let open = session.connection != connection;
            if !open {
                ended.push(session.worker.clone());
            }
            open
        });
        ended
    }

    /// The live capability of `worker`.
    ///
    /// # Errors
    /// [`DirectoryError::Unavailable`] when the worker has no session.
    pub fn lookup(
        &self,
        worker: &WorkerId,
    ) -> Result<WorkerClient<capnp::any_pointer::Owned>, DirectoryError> {
        self.sessions
            .borrow()
            .iter()
            .find(|session| &session.worker == worker)
            .map(|session| session.client.clone())
            .ok_or_else(|| DirectoryError::Unavailable(worker.clone()))
    }

    /// The version of the inventory last pulled from `worker`, if any.
    pub fn inventory_version(&self, worker: &WorkerId) -> Option<u64> {
        self.sessions
            .borrow()
            .iter()
            .find(|session| &session.worker == worker)
            .and_then(|session| session.inventory.as_ref())
            .map(|inventory| inventory.version)
    }

    /// Keeps `inventory` as the one last pulled from `worker`.
    pub fn remember(&self, worker: &WorkerId, inventory: Inventory) {
        if let Some(session) = self
            .sessions
            .borrow_mut()
            .iter_mut()
            .find(|session| &session.worker == worker)
        {
            session.inventory = Some(inventory);
        }
    }

    /// Every session, to pull metrics from.
    pub fn pulls(&self) -> Vec<Pull> {
        self.sessions
            .borrow()
            .iter()
            .map(|session| Pull {
                worker: session.worker.clone(),
                connection: session.connection,
                client: session.client.clone(),
                since: session.since,
            })
            .collect()
    }

    /// `pull` read up to `next`; ignored when its session was replaced.
    pub fn pulled(&self, pull: &Pull, next: u64) {
        if let Some(session) =
            self.sessions.borrow_mut().iter_mut().find(|session| {
                session.worker == pull.worker && session.connection == pull.connection
            })
        {
            session.since = next;
        }
    }

    /// The IP of `vm` on `worker`, as its last inventory gave it.
    pub fn ip(&self, worker: &WorkerId, vm: &str) -> Option<String> {
        self.sessions
            .borrow()
            .iter()
            .find(|session| &session.worker == worker)
            .and_then(|session| session.inventory.as_ref())
            .and_then(|inventory| inventory.ips.iter().find(|(id, _)| id == vm))
            .map(|(_, ip)| ip.clone())
    }
}

/// Capability resolution failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryError {
    /// The worker has not registered, or its connection closed.
    Unavailable(WorkerId),
}

impl Display for DirectoryError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(id) => write!(f, "worker '{id}' is not connected"),
        }
    }
}

impl std::error::Error for DirectoryError {}
