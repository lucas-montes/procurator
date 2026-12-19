//! Flows each VM opened, from conntrack dumps (`conntrack.rs`): cumulative
//! bytes and packets per (VM, destination, port, protocol), so a closed
//! connection's traffic is still counted, plus the connections open now.
//! Only connections a VM originated count: each is reported once, by the
//! worker that runs the VM.

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;

use super::conntrack::Conn;

/// Distinct destinations kept per VM; the rest add up under `0.0.0.0:0`.
const MAX_PER_VM: usize = 128;

/// Where a VM's flow went.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FlowKey {
    vm: String,
    destination: Ipv4Addr,
    port: u16,
    protocol: u8,
}

impl FlowKey {
    #[must_use]
    pub fn destination(&self) -> Ipv4Addr {
        self.destination
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// `tcp`, `udp`, `icmp`, or the IP protocol number.
    #[must_use]
    pub fn protocol(&self) -> String {
        match self.protocol {
            1 => String::from("icmp"),
            6 => String::from("tcp"),
            17 => String::from("udp"),
            other => other.to_string(),
        }
    }
}

/// Its counters: cumulative since the worker started, but `connections`.
#[derive(Debug, Clone, Copy, Default)]
pub struct FlowTotals {
    bytes_out: u64,
    bytes_in: u64,
    packets_out: u64,
    packets_in: u64,
    /// Connections seen for the first time, ever.
    opened: u64,
    /// Open in the last dump.
    connections: u32,
}

impl FlowTotals {
    #[must_use]
    pub fn bytes_out(&self) -> u64 {
        self.bytes_out
    }

    #[must_use]
    pub fn bytes_in(&self) -> u64 {
        self.bytes_in
    }

    #[must_use]
    pub fn packets_out(&self) -> u64 {
        self.packets_out
    }

    #[must_use]
    pub fn packets_in(&self) -> u64 {
        self.packets_in
    }

    #[must_use]
    pub fn opened(&self) -> u64 {
        self.opened
    }

    #[must_use]
    pub fn connections(&self) -> u32 {
        self.connections
    }
}

/// The counters a connection had at the last dump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen([u64; 4]);

impl Seen {
    fn of(conn: &Conn) -> Self {
        Self([
            conn.bytes_out(),
            conn.bytes_in(),
            conn.packets_out(),
            conn.packets_in(),
        ])
    }
}

#[derive(Debug, Default)]
pub struct Flows {
    /// Connections of the last dump, by conntrack id.
    seen: HashMap<u32, Seen>,
    totals: BTreeMap<FlowKey, FlowTotals>,
}

impl Flows {
    /// Adds what changed since the last dump. `vms` are this worker's VMs
    /// by IP; flows of VMs no longer there are dropped.
    pub fn update(&mut self, conns: &[Conn], vms: &[(Ipv4Addr, &str)]) {
        for totals in self.totals.values_mut() {
            totals.connections = 0;
        }
        let mut seen = HashMap::with_capacity(conns.len());
        for conn in conns {
            let (Some(source), Some(destination)) = (conn.source(), conn.destination()) else {
                continue;
            };
            let Some(vm) = vms
                .iter()
                .find_map(|(ip, vm)| (*ip == source).then_some(*vm))
            else {
                continue;
            };
            let now = Seen::of(conn);
            // A connection is new when unseen, or when its id came back with
            // smaller counters (a reused id).
            let before = self
                .seen
                .get(&conn.id())
                .filter(|before| before.0.iter().zip(now.0).all(|(was, is)| *was <= is));
            let key = self.key(vm, destination, conn);
            let totals = self.totals.entry(key).or_default();
            let was = before.map_or([0; 4], |before| before.0);
            totals.bytes_out += now.0[0] - was[0];
            totals.bytes_in += now.0[1] - was[1];
            totals.packets_out += now.0[2] - was[2];
            totals.packets_in += now.0[3] - was[3];
            if before.is_none() {
                totals.opened += 1;
            }
            if conn.open() {
                totals.connections += 1;
            }
            seen.insert(conn.id(), now);
        }
        self.seen = seen;
        self.totals
            .retain(|key, _| vms.iter().any(|(_, vm)| *vm == key.vm));
    }

    /// The key for `conn`, or the VM's overflow key past `MAX_PER_VM`.
    fn key(&self, vm: &str, destination: Ipv4Addr, conn: &Conn) -> FlowKey {
        let key = FlowKey {
            vm: String::from(vm),
            destination,
            port: conn.port(),
            protocol: conn.protocol(),
        };
        if self.totals.contains_key(&key)
            || self.totals.keys().filter(|known| known.vm == vm).count() < MAX_PER_VM
        {
            return key;
        }
        FlowKey {
            destination: Ipv4Addr::UNSPECIFIED,
            port: 0,
            ..key
        }
    }

    /// The flows of `vm`.
    pub fn of<'s>(&'s self, vm: &'s str) -> impl Iterator<Item = (&'s FlowKey, &'s FlowTotals)> {
        self.totals.iter().filter(move |(key, _)| key.vm == vm)
    }
}
