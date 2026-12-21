//! One error type for every command. Each failure says what went wrong,
//! where, and when it helps, what to do; `main` prints it under the command
//! that failed. Nothing is retried or wrapped in another crate.

use std::fmt::{Display, Formatter};
use std::net::SocketAddr;

use capnp::ErrorKind;

/// Who a command talks to.
#[derive(Debug, Clone, Copy)]
pub enum Peer {
    ControlPlane,
    Worker,
}

impl Peer {
    fn name(self) -> &'static str {
        match self {
            Self::ControlPlane => "control plane",
            Self::Worker => "worker",
        }
    }

    fn env(self) -> &'static str {
        match self {
            Self::ControlPlane => "PCR_CP_ADDR",
            Self::Worker => "PCR_WORKER_ADDR",
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// The TCP connection to the worker or control plane failed.
    Connect {
        peer: Peer,
        addr: SocketAddr,
        source: std::io::Error,
    },
    /// A Cap'n Proto call failed (transport or the server's exception).
    Rpc(capnp::Error),
    /// A reply this tool cannot read: bad UTF-8, a union variant it does
    /// not know.
    Reply(String),
    /// A reply the control plane sent as an error value (`Result`'s `err` arm).
    Remote(String),
    /// A local file or socket failed.
    Io(std::io::Error),
    /// A program (`nix`, `curl`) could not be started.
    Spawn {
        program: &'static str,
        source: std::io::Error,
    },
    /// A deployment file this tool checked before sending it is invalid.
    Refused {
        path: String,
        source: deployment::ParseError,
    },
    /// An argument, spec file or config is wrong.
    Input(String),
    /// `curl` ran and exited non-zero, or its output was not what we expected.
    Curl(String),
    Address(std::net::AddrParseError),
    Json(serde_json::Error),
    Jwt(jsonwebtoken::errors::Error),
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect { peer, addr, source } => write!(
                f,
                "cannot reach the {} at {addr}: {source}\n\
                 is it running? Point at another with --addr or {}",
                peer.name(),
                peer.env()
            ),
            Self::Rpc(err) => match err.kind {
                ErrorKind::Disconnected => {
                    write!(f, "the connection closed during the call: {}", err.extra)
                }
                ErrorKind::Unimplemented => write!(
                    f,
                    "the server does not know this call (is it an older build?): {}",
                    err.extra
                ),
                ErrorKind::Overloaded => write!(f, "the server is overloaded: {}", err.extra),
                ErrorKind::Failed => write!(f, "the call failed on the server: {}", err.extra),
                _ => write!(f, "malformed reply: {err}"),
            },
            Self::Reply(msg) => write!(
                f,
                "cannot read the reply: {msg} (is pcr-test older than the server?)"
            ),
            Self::Remote(msg) => write!(f, "the control plane refused it: {msg}"),
            Self::Io(err) => write!(f, "{err}"),
            Self::Spawn { program, source } => {
                write!(f, "cannot run `{program}`: {source} (is it on PATH?)")
            }
            Self::Refused { path, source } => write!(
                f,
                "{path} is refused, checked here before sending it:\n{source}"
            ),
            Self::Input(msg) => write!(f, "{msg}"),
            Self::Curl(msg) => write!(f, "curl: {msg}"),
            Self::Address(err) => write!(f, "invalid address: {err}"),
            Self::Json(err) => write!(f, "cannot write JSON output: {err}"),
            Self::Jwt(err) => write!(f, "cannot sign the token: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<capnp::Error> for Error {
    fn from(value: capnp::Error) -> Self {
        Self::Rpc(value)
    }
}

impl From<capnp::NotInSchema> for Error {
    fn from(value: capnp::NotInSchema) -> Self {
        Self::Reply(format!("unknown union variant {value}"))
    }
}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<std::net::AddrParseError> for Error {
    fn from(value: std::net::AddrParseError) -> Self {
        Self::Address(value)
    }
}

impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<jsonwebtoken::errors::Error> for Error {
    fn from(value: jsonwebtoken::errors::Error) -> Self {
        Self::Jwt(value)
    }
}
