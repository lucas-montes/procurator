//! A stream to a port inside a cloud-hypervisor VM: the host connects to
//! the VM's vsock Unix socket, sends `CONNECT <port>\n`, and gets
//! `OK <host port>\n` before the guest's bytes (finding S4).

use std::io::Write as _;
use std::path::Path;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

use crate::runtime::RuntimeError;

/// The longest handshake answer read before giving up.
const MAX_LINE: usize = 64;

/// A stream to `port` in the VM whose vsock socket is `socket`.
///
/// # Errors
///
/// When the socket cannot be reached or the VM refuses the port.
pub async fn connect(socket: &Path, port: u32) -> Result<UnixStream, RuntimeError> {
    let mut stream = UnixStream::connect(socket)
        .await
        .map_err(RuntimeError::Connect)?;
    let mut request = [0_u8; 32];
    let length = {
        let mut cursor = &mut request[..];
        writeln!(cursor, "CONNECT {port}").map_err(RuntimeError::Connect)?;
        32 - cursor.len()
    };
    stream
        .write_all(&request[..length])
        .await
        .map_err(RuntimeError::Connect)?;
    // Why one byte at a time: the guest's bytes follow the line at once,
    // and they belong to the caller.
    let mut line = [0_u8; MAX_LINE];
    let mut read = 0;
    loop {
        let mut byte = [0_u8; 1];
        stream
            .read_exact(&mut byte)
            .await
            .map_err(RuntimeError::Connect)?;
        if byte[0] == b'\n' {
            break;
        }
        if read == MAX_LINE {
            return Err(RuntimeError::Handshake(String::from("answer too long")));
        }
        line[read] = byte[0];
        read += 1;
    }
    let answer = &line[..read];
    if answer.starts_with(b"OK ") {
        Ok(stream)
    } else {
        Err(RuntimeError::Handshake(
            String::from_utf8_lossy(answer).into_owned(),
        ))
    }
}
