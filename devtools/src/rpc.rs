//! Connecting to a worker or the control plane over Cap'n Proto. Must run
//! inside a `LocalSet`: the RPC system is `!Send`.

use std::net::SocketAddr;

use capnp::{capability::FromClientHook, message::ReaderOptions};
use capnp_rpc::{RpcSystem, rpc_twoparty_capnp, twoparty};
use futures::AsyncReadExt;
use tokio::net::TcpStream;
use tokio_util::compat::TokioAsyncReadCompatExt;

use crate::error::Error;

/// Bootstraps the capability at `addr` (a worker's `Worker` or the control
/// plane's `Master`). The RPC system runs on the current `LocalSet`.
pub async fn connect<T: FromClientHook>(addr: SocketAddr) -> Result<T, Error> {
    let stream = TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;
    let (reader, writer) = stream.compat().split();
    let network = twoparty::VatNetwork::new(
        futures::io::BufReader::new(reader),
        futures::io::BufWriter::new(writer),
        rpc_twoparty_capnp::Side::Client,
        ReaderOptions::default(),
    );
    let mut rpc_system = RpcSystem::new(Box::new(network), None);
    let client: T = rpc_system.bootstrap(rpc_twoparty_capnp::Side::Server);
    tokio::task::spawn_local(rpc_system);
    Ok(client)
}

/// The text of a Cap'n Proto text field, as a `String`.
pub fn text(reader: capnp::text::Reader<'_>) -> Result<String, Error> {
    reader
        .to_str()
        .map(str::to_owned)
        .map_err(|err| Error::Rpc(capnp::Error::failed(format!("invalid utf-8: {err}"))))
}
