//! The reconciler's hands on the RPC thread: each dispatched command is
//! called on its worker's registered capability (`execute`), and the
//! outcome goes back to the node. Why a task of its own: capabilities are
//! not `Send`, while the node decides on any thread.

use std::rc::Rc;

use capnp::any_pointer;
use capnp::message::ReaderOptions;
use commands::common_capnp::{command, command_result};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::directory::Sessions;
use crate::dto::{NodeEvent, NodeMessenger};
use crate::registry::WorkerId;

/// One command to call: its id in the reconciler, the worker, and the
/// command as a serialized `Common.Command` message.
#[derive(Debug)]
pub struct Dispatch {
    id: u64,
    worker: String,
    command: Vec<u8>,
}

impl Dispatch {
    pub fn new(id: u64, worker: String, command: Vec<u8>) -> Self {
        Self {
            id,
            worker,
            command,
        }
    }
}

/// How a call ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The worker applied the command.
    Applied,
    /// The worker tried and failed.
    Failed(String),
    /// The worker did nothing and asks to retry later.
    Busy,
    /// No answer: no session, or the connection broke.
    Lost(String),
}

/// Calls every dispatched command until the node stops dispatching.
pub async fn run(
    mut dispatched: UnboundedReceiver<Dispatch>,
    sessions: Rc<Sessions>,
    messenger: NodeMessenger,
) {
    while let Some(dispatch) = dispatched.recv().await {
        let session = WorkerId::new(dispatch.worker)
            .map_err(|error| error.to_string())
            .and_then(|worker| sessions.lookup(&worker).map_err(|error| error.to_string()));
        let messenger = messenger.clone();
        tokio::task::spawn_local(async move {
            let outcome = match session {
                Ok(client) => call(&client, &dispatch.command).await,
                Err(error) => Outcome::Lost(error),
            };
            let event = NodeEvent::Executed {
                id: dispatch.id,
                outcome,
            };
            if let Err(error) = messenger.request(event).await {
                tracing::warn!(%error, "node gone; command outcome dropped");
            }
        });
    }
}

/// Calls `execute` with `command` on `client`.
pub async fn call(
    client: &commands::worker_capnp::worker::Client<any_pointer::Owned>,
    command: &[u8],
) -> Outcome {
    let mut request = client.execute_request();
    let written =
        capnp::serialize::read_message_from_flat_slice(&mut &command[..], ReaderOptions::new())
            .and_then(|message| {
                let command: command::Reader<'_, any_pointer::Owned> = message.get_root()?;
                request.get().set_command(command)
            });
    if let Err(error) = written {
        return Outcome::Failed(format!("command not encoded: {error}"));
    }
    let response = match request.send().promise.await {
        Ok(response) => response,
        Err(error) => return Outcome::Lost(error.to_string()),
    };
    let read = response
        .get()
        .and_then(commands::worker_capnp::worker::execute_results::Reader::get_result)
        .map_err(|error| error.to_string())
        .and_then(|result| result.which().map_err(|error| error.to_string()));
    match read {
        Ok(command_result::Which::Applied(())) => Outcome::Applied,
        Ok(command_result::Which::Busy(())) => Outcome::Busy,
        Ok(command_result::Which::Failed(text)) => Outcome::Failed(
            text.ok()
                .and_then(|text| text.to_string().ok())
                .unwrap_or_else(|| String::from("failed")),
        ),
        Err(error) => Outcome::Lost(error),
    }
}
