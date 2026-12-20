//! Where a called service runs, for a call to a service on another worker:
//! the ingress asks, a task on the worker's `LocalSet` (Cap'n Proto clients
//! are not `Send`) asks the control plane's `locate` over its own
//! connection, and keeps each answer for a few seconds.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use capnp::any_pointer;
use commands::common_capnp::result;
use commands::master_capnp::master;
use tokio::sync::{mpsc, oneshot};

use crate::session::connect;

/// How long an answer is used before asking again: a moved service is
/// found again after at most this.
const FRESH: Duration = Duration::from_secs(5);
/// Questions waiting for the task, at most.
const WAITING: usize = 64;

/// The worker running a called service and where its ingress listens.
#[derive(Debug)]
pub struct Location {
    worker: String,
    ingress: String,
}

impl Location {
    pub fn worker(&self) -> &str {
        &self.worker
    }

    pub fn ingress(&self) -> &str {
        &self.ingress
    }
}

struct Question {
    host: String,
    /// Why `Arc`: the cache keeps an answer that each request reads.
    reply: oneshot::Sender<Result<Arc<Location>, String>>,
}

/// Asks the locating task; cheap to clone into the ingress.
#[derive(Debug, Clone)]
pub struct Locator(mpsc::Sender<Question>);

/// The questions the locating task answers.
pub struct Questions(mpsc::Receiver<Question>);

impl Locator {
    /// A locator and the questions [`serve`] answers.
    #[must_use]
    pub fn new() -> (Self, Questions) {
        let (sender, receiver) = mpsc::channel(WAITING);
        (Self(sender), Questions(receiver))
    }

    /// Where the service with route host `host` runs.
    ///
    /// # Errors
    ///
    /// The control plane's refusal, or why it could not be asked.
    pub async fn locate(&self, host: &str) -> Result<Arc<Location>, String> {
        let (reply, answer) = oneshot::channel();
        let stopped = || String::from("the locator stopped");
        self.0
            .send(Question {
                host: host.to_owned(),
                reply,
            })
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }
}

/// Answers `questions` until the ingress goes, dialing the control plane at
/// `master_addr` when needed and again after a failure.
pub async fn serve(master_addr: SocketAddr, Questions(mut questions): Questions) {
    let mut known: HashMap<String, (Instant, Arc<Location>)> = HashMap::new();
    let mut master = None;
    while let Some(Question { host, reply }) = questions.recv().await {
        if let Some((at, location)) = known.get(&host)
            && at.elapsed() < FRESH
        {
            let _ = reply.send(Ok(Arc::clone(location)));
            continue;
        }
        let answer = ask(&mut master, master_addr, &host).await;
        if let Ok(location) = &answer {
            known.insert(host, (Instant::now(), Arc::clone(location)));
        }
        // Why ignored: the request that asked may be gone.
        let _ = reply.send(answer);
    }
}

async fn ask(
    master: &mut Option<master::Client<any_pointer::Owned>>,
    master_addr: SocketAddr,
    host: &str,
) -> Result<Arc<Location>, String> {
    let client = match master {
        Some(client) => client,
        None => master.insert(
            connect(master_addr)
                .await
                .map_err(|error| error.to_string())?,
        ),
    };
    let mut request = client.locate_request();
    request.get().set_host(host);
    let response = match request.send().promise.await {
        Ok(response) => response,
        Err(error) => {
            *master = None;
            return Err(format!("locate {host}: {error}"));
        }
    };
    let failed = |error: capnp::Error| format!("locate {host}: {error}");
    let text = |reader: capnp::text::Reader<'_>| {
        reader
            .to_str()
            .map(str::to_owned)
            .map_err(|error| format!("locate {host}: {error}"))
    };
    match response
        .get()
        .and_then(commands::master_capnp::master::locate_results::Reader::get_result)
        .map_err(failed)?
        .which()
        .map_err(|_| format!("locate {host}: answer not in schema"))?
    {
        result::Which::Ok(location) => {
            let location = location.map_err(failed)?;
            Ok(Arc::new(Location {
                worker: text(location.get_worker().map_err(failed)?)?,
                ingress: text(location.get_ingress().map_err(failed)?)?,
            }))
        }
        result::Which::Err(refusal) => Err(text(refusal.map_err(failed)?)?),
    }
}
