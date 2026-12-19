//! The host's IPv4 connection-tracking table, read over netlink
//! (`NETLINK_NETFILTER`, ctnetlink dump). Byte and packet counters need
//! `net.netfilter.nf_conntrack_acct = 1` (the worker's `vmm.nix`); reading
//! needs `CAP_NET_ADMIN`.

use std::io;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

/// `NETLINK_NETFILTER`.
const NETLINK_NETFILTER: libc::c_int = 12;
/// `(NFNL_SUBSYS_CTNETLINK << 8) | IPCTNL_MSG_CT_GET`.
const CT_GET: u16 = (1 << 8) | 1;
/// `(NFNL_SUBSYS_CTNETLINK << 8) | IPCTNL_MSG_CT_NEW`: one entry of a dump.
const CT_NEW: u16 = 1 << 8;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_DUMP: u16 = 0x300;
/// `nlmsghdr`; a ctnetlink message then has a `nfgenmsg`.
const HEADER: usize = 16;
const NFGENMSG: usize = 4;

// ctnetlink attributes.
const CTA_TUPLE_ORIG: u16 = 1;
const CTA_PROTOINFO: u16 = 4;
const CTA_COUNTERS_ORIG: u16 = 9;
const CTA_COUNTERS_REPLY: u16 = 10;
const CTA_ID: u16 = 12;
const CTA_TUPLE_IP: u16 = 1;
const CTA_TUPLE_PROTO: u16 = 2;
const CTA_IP_V4_SRC: u16 = 1;
const CTA_IP_V4_DST: u16 = 2;
const CTA_PROTO_NUM: u16 = 1;
const CTA_PROTO_DST_PORT: u16 = 3;
const CTA_COUNTERS_PACKETS: u16 = 1;
const CTA_COUNTERS_BYTES: u16 = 2;
const CTA_PROTOINFO_TCP: u16 = 1;
const CTA_PROTOINFO_TCP_STATE: u16 = 1;
/// `TCP_CONNTRACK_ESTABLISHED`.
const TCP_ESTABLISHED: u8 = 3;
const IPPROTO_TCP: u8 = 6;

/// One tracked connection, as its originator sent it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Conn {
    /// The kernel's id: the same connection keeps it between dumps.
    id: u32,
    protocol: u8,
    source: Option<Ipv4Addr>,
    destination: Option<Ipv4Addr>,
    port: u16,
    /// Originator → responder.
    bytes_out: u64,
    packets_out: u64,
    /// Responder → originator.
    bytes_in: u64,
    packets_in: u64,
    /// TCP and established, or any other protocol's live entry.
    open: bool,
}

impl Conn {
    #[must_use]
    pub fn id(&self) -> u32 {
        self.id
    }

    #[must_use]
    pub fn protocol(&self) -> u8 {
        self.protocol
    }

    #[must_use]
    pub fn source(&self) -> Option<Ipv4Addr> {
        self.source
    }

    #[must_use]
    pub fn destination(&self) -> Option<Ipv4Addr> {
        self.destination
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn bytes_out(&self) -> u64 {
        self.bytes_out
    }

    #[must_use]
    pub fn packets_out(&self) -> u64 {
        self.packets_out
    }

    #[must_use]
    pub fn bytes_in(&self) -> u64 {
        self.bytes_in
    }

    #[must_use]
    pub fn packets_in(&self) -> u64 {
        self.packets_in
    }

    #[must_use]
    pub fn open(&self) -> bool {
        self.open
    }
}

/// Every IPv4 entry of the table. Blocking: call from a blocking thread.
///
/// # Errors
///
/// When the socket cannot be opened (no `CAP_NET_ADMIN`, no conntrack), or
/// the kernel answers with an error.
pub fn dump() -> io::Result<Vec<Conn>> {
    // SAFETY: plain socket(2); the fd is owned right after.
    let raw = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            NETLINK_NETFILTER,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a fresh, valid descriptor owned by nobody else.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut request = [0u8; HEADER + NFGENMSG];
    let length = u32::try_from(request.len()).unwrap_or(u32::MAX);
    request[0..4].copy_from_slice(&length.to_ne_bytes());
    request[4..6].copy_from_slice(&CT_GET.to_ne_bytes());
    request[6..8].copy_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
    request[8..12].copy_from_slice(&1u32.to_ne_bytes());
    // nfgenmsg: AF_INET, version 0, resource 0.
    request[HEADER] = u8::try_from(libc::AF_INET).unwrap_or(2);
    // SAFETY: the buffer outlives the call; the kernel is the peer (pid 0).
    let sent = unsafe {
        let mut address: libc::sockaddr_nl = std::mem::zeroed();
        address.nl_family = u16::try_from(libc::AF_NETLINK).unwrap_or(16);
        libc::sendto(
            socket.as_raw_fd(),
            request.as_ptr().cast(),
            request.len(),
            0,
            std::ptr::from_ref(&address).cast(),
            u32::try_from(std::mem::size_of::<libc::sockaddr_nl>()).unwrap_or(12),
        )
    };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut conns = Vec::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        // SAFETY: the buffer is valid for its length.
        let read = unsafe {
            libc::recv(
                socket.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        };
        let Ok(read) = usize::try_from(read) else {
            return Err(io::Error::last_os_error());
        };
        if messages(&buffer[..read], &mut conns)? {
            return Ok(conns);
        }
    }
}

/// Adds the entries of one datagram to `conns`; true once the dump ended.
fn messages(mut data: &[u8], conns: &mut Vec<Conn>) -> io::Result<bool> {
    while data.len() >= HEADER {
        let length = usize::try_from(u32::from_ne_bytes([data[0], data[1], data[2], data[3]]))
            .unwrap_or(usize::MAX);
        let kind = u16::from_ne_bytes([data[4], data[5]]);
        if length < HEADER || length > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated netlink message",
            ));
        }
        match kind {
            NLMSG_DONE => return Ok(true),
            NLMSG_ERROR | CT_NEW if length < HEADER + NFGENMSG => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "short netlink message",
                ));
            }
            NLMSG_ERROR => {
                let code = i32::from_ne_bytes([data[16], data[17], data[18], data[19]]);
                if code != 0 {
                    return Err(io::Error::from_raw_os_error(-code));
                }
            }
            CT_NEW => {
                if let Some(conn) = conn(&data[HEADER + NFGENMSG..length]) {
                    conns.push(conn);
                }
            }
            _ => {}
        }
        data = &data[align(length).min(data.len())..];
    }
    Ok(false)
}

/// One entry from its attributes; none without an IPv4 tuple.
fn conn(attributes: &[u8]) -> Option<Conn> {
    let mut out = Conn::default();
    for (kind, value) in Attributes(attributes) {
        match kind {
            CTA_TUPLE_ORIG => tuple(value, &mut out),
            CTA_COUNTERS_ORIG => {
                (out.packets_out, out.bytes_out) = counters(value);
            }
            CTA_COUNTERS_REPLY => {
                (out.packets_in, out.bytes_in) = counters(value);
            }
            CTA_PROTOINFO => {
                for (kind, value) in Attributes(value) {
                    if kind != CTA_PROTOINFO_TCP {
                        continue;
                    }
                    for (kind, value) in Attributes(value) {
                        if kind == CTA_PROTOINFO_TCP_STATE {
                            out.open = value.first() == Some(&TCP_ESTABLISHED);
                        }
                    }
                }
            }
            CTA_ID => out.id = be32(value),
            _ => {}
        }
    }
    if out.protocol != IPPROTO_TCP {
        out.open = true;
    }
    out.source.and(out.destination).map(|_| out)
}

fn tuple(value: &[u8], out: &mut Conn) {
    for (kind, value) in Attributes(value) {
        match kind {
            CTA_TUPLE_IP => {
                for (kind, value) in Attributes(value) {
                    let address = <[u8; 4]>::try_from(value).ok().map(Ipv4Addr::from);
                    match kind {
                        CTA_IP_V4_SRC => out.source = address,
                        CTA_IP_V4_DST => out.destination = address,
                        _ => {}
                    }
                }
            }
            CTA_TUPLE_PROTO => {
                for (kind, value) in Attributes(value) {
                    match kind {
                        CTA_PROTO_NUM => out.protocol = value.first().copied().unwrap_or(0),
                        CTA_PROTO_DST_PORT => {
                            out.port = <[u8; 2]>::try_from(value).map_or(0, u16::from_be_bytes);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// `(packets, bytes)`.
fn counters(value: &[u8]) -> (u64, u64) {
    let mut out = (0, 0);
    for (kind, value) in Attributes(value) {
        let count = <[u8; 8]>::try_from(value).map_or(0, u64::from_be_bytes);
        match kind {
            CTA_COUNTERS_PACKETS => out.0 = count,
            CTA_COUNTERS_BYTES => out.1 = count,
            _ => {}
        }
    }
    out
}

fn be32(value: &[u8]) -> u32 {
    <[u8; 4]>::try_from(value).map_or(0, u32::from_be_bytes)
}

/// Netlink lengths round up to 4.
fn align(length: usize) -> usize {
    (length + 3) & !3
}

/// The `(type, value)` pairs of a run of netlink attributes; the nested
/// and byte-order flags are dropped from the type.
struct Attributes<'a>(&'a [u8]);

impl<'a> Iterator for Attributes<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let data = self.0;
        if data.len() < 4 {
            return None;
        }
        let length = usize::from(u16::from_ne_bytes([data[0], data[1]]));
        let kind = u16::from_ne_bytes([data[2], data[3]]) & 0x3fff;
        if length < 4 || length > data.len() {
            self.0 = &[];
            return None;
        }
        self.0 = &data[align(length).min(data.len())..];
        Some((kind, &data[4..length]))
    }
}
