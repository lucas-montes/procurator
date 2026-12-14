//! One error type for every command. Each failure keeps the operator-facing
//! message; nothing is retried or wrapped in another crate.

use std::fmt::{Display, Formatter};

#[derive(Debug)]
pub enum Error {
    /// A Cap'n Proto call failed (transport or the server's exception).
    Rpc(capnp::Error),
    /// A reply the server sent as an error value (`Result`'s `err` arm).
    Remote(String),
    /// A local file, process or socket failed.
    Io(std::io::Error),
    /// The image directory, spec file or config is wrong.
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
            Self::Rpc(err) => write!(f, "rpc: {err}"),

            Self::Io(err) => write!(f, "{err}"),
            Self::Remote(msg) | Self::Input(msg) => write!(f, "{msg}"),
            Self::Curl(msg) => write!(f, "curl: {msg}"),
            Self::Address(err) => write!(f, "invalid address: {err}"),
            Self::Json(err) => write!(f, "json: {err}"),
            Self::Jwt(err) => write!(f, "jwt: {err}"),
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
        Self::Rpc(capnp::Error::failed(format!(
            "unknown union variant: {value}"
        )))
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
