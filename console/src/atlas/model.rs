//! The atlas snapshot `GET /api/atlas` answers and the page draws
//! (`context/specs/console-atlas.md`). Every value says where it comes
//! from in `source`: `declared` (the deployment file), `observed` (the
//! workers' reports) or `directory`.

use serde::Serialize;

/// The whole map at one moment.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Atlas {
    /// Unix seconds when it was read.
    generated_at: i64,
    /// Percent of desired VMs running where they should.
    convergence: u32,
    /// Each scope's current generation.
    live: Vec<Live>,
    nodes: Vec<Node>,
    links: Vec<Link>,
    groups: Vec<Group>,
    /// VMs missing on their worker or running there unrequested.
    drift: Vec<Drift>,
    directory: Directory,
    /// Each scope's kept generations and what publishing its current file
    /// would still do, for the Change overlay.
    history: Vec<History>,
}

impl Atlas {
    #[expect(clippy::too_many_arguments, reason = "one per part of the map")]
    #[must_use]
    pub fn new(
        generated_at: i64,
        convergence: u32,
        live: Vec<Live>,
        nodes: Vec<Node>,
        links: Vec<Link>,
        groups: Vec<Group>,
        drift: Vec<Drift>,
        (directory, history): (Directory, Vec<History>),
    ) -> Self {
        Self {
            generated_at,
            convergence,
            live,
            nodes,
            links,
            groups,
            drift,
            directory,
            history,
        }
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn links(&self) -> &[Link] {
        &self.links
    }

    pub fn links_mut(&mut self) -> &mut [Link] {
        &mut self.links
    }

    /// Whether anything but nodes, links and the time differs.
    pub fn same_rest(&self, other: &Self) -> bool {
        self.convergence == other.convergence
            && self.live == other.live
            && self.groups == other.groups
            && self.drift == other.drift
            && self.directory == other.directory
            && self.history == other.history
    }

    pub fn convergence(&self) -> u32 {
        self.convergence
    }

    pub fn live(&self) -> &[Live] {
        &self.live
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub fn drift(&self) -> &[Drift] {
        &self.drift
    }

    pub fn directory(&self) -> &Directory {
        &self.directory
    }

    pub fn history(&self) -> &[History] {
        &self.history
    }

    pub fn generated_at(&self) -> i64 {
        self.generated_at
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Live {
    project: String,
    environment: String,
    generation: u64,
    revision: String,
    path: String,
}

impl Live {
    #[must_use]
    pub fn new(
        (project, environment): (String, String),
        generation: u64,
        revision: String,
        path: String,
    ) -> Self {
        Self {
            project,
            environment,
            generation,
            revision,
            path,
        }
    }
}

/// A card: a VM, a machine, a platform part (a worker's ingress) or
/// something outside (the Internet).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    /// `vm:<key>`, `machine:<id>`, `ingress:<machine>`, `external:internet`.
    id: String,
    /// `vm`, `machine`, `ingress`, `external`.
    kind: &'static str,
    name: String,
    project: Option<String>,
    environment: Option<String>,
    /// The machine it runs on (for a VM, where its placement puts it).
    machine: Option<String>,
    /// For a VM: `running`, `failed`, `absent`; for a machine: `connected`,
    /// `disconnected`, `unseen`; else `up`.
    state: String,
    /// `healthy`, `degraded`, `failed`, `missing` or `unknown`.
    health: &'static str,
    facts: Vec<Fact>,
    services: Vec<ServiceCard>,
    load: Option<Load>,
}

impl Node {
    #[expect(clippy::too_many_arguments, reason = "one per card field")]
    #[must_use]
    pub fn new(
        id: String,
        kind: &'static str,
        name: String,
        (project, environment, machine): (Option<String>, Option<String>, Option<String>),
        state: String,
        health: &'static str,
        facts: Vec<Fact>,
        (services, load): (Vec<ServiceCard>, Option<Load>),
    ) -> Self {
        Self {
            id,
            kind,
            name,
            project,
            environment,
            machine,
            state,
            health,
            facts,
            services,
            load,
        }
    }

    /// Adds one fact learned after the card was made (an incident).
    pub fn push_fact(&mut self, fact: Fact) {
        self.facts.push(fact);
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether it is a VM placed on, or reported by, `machine`.
    pub fn is_on(&self, machine: &str) -> bool {
        self.kind == "vm" && self.machine.as_deref() == Some(machine)
    }
}

/// One value about a card or group, and where it comes from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fact {
    key: &'static str,
    value: String,
    /// `declared`, `observed`, `directory`.
    source: &'static str,
}

impl Fact {
    #[must_use]
    pub fn new(key: &'static str, value: String, source: &'static str) -> Self {
        Self { key, value, source }
    }
}

/// A service on a VM card.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServiceCard {
    name: String,
    package: String,
    reload: String,
    ports: Vec<Port>,
    /// `<port> <path>` of its health check; none: unchecked.
    health_endpoint: Option<String>,
    metrics_endpoint: Option<String>,
    /// The worker's last result (`passing`, `retrying`, `failing`); empty:
    /// not reported.
    health_state: String,
    /// Effective facts (D4) with the layer each came from.
    facts: Vec<ServiceFact>,
    /// The VM's tags, then the service's.
    tags: Vec<String>,
}

/// One effective fact of a service: `owner`, `zone`, `protocol`, `auth`,
/// `data`, `external`; `source` is `cluster default`, `tag <name>`, `VM`
/// or `service`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServiceFact {
    name: String,
    value: String,
    source: String,
}

impl ServiceFact {
    #[must_use]
    pub fn new(name: String, value: String, source: String) -> Self {
        Self {
            name,
            value,
            source,
        }
    }
}

impl ServiceCard {
    #[must_use]
    pub fn new(
        (name, package, reload): (String, String, String),
        ports: Vec<Port>,
        (health_endpoint, metrics_endpoint): (Option<String>, Option<String>),
        health_state: String,
        (facts, tags): (Vec<ServiceFact>, Vec<String>),
    ) -> Self {
        Self {
            name,
            package,
            reload,
            ports,
            health_endpoint,
            metrics_endpoint,
            health_state,
            facts,
            tags,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Port {
    name: String,
    number: u16,
}

impl Port {
    #[must_use]
    pub fn new(name: String, number: u16) -> Self {
        Self { name, number }
    }
}

/// What a VM uses, as its worker last measured it (cumulative counters).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Load {
    cpu_ms: u64,
    memory_bytes: u64,
    net_rx_bytes: u64,
    net_tx_bytes: u64,
    uptime_s: u64,
}

impl Load {
    #[must_use]
    pub fn new(cpu_ms: u64, memory_bytes: u64, (rx, tx): (u64, u64), uptime_s: u64) -> Self {
        Self {
            cpu_ms,
            memory_bytes,
            net_rx_bytes: rx,
            net_tx_bytes: tx,
            uptime_s,
        }
    }
}

/// A flow between two cards.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Link {
    /// `<kind>:<from>><to>`.
    id: String,
    from: String,
    to: String,
    /// `route` (ingress to a VM's port), `ingress` (the Internet to a
    /// worker's ingress) or `call` (a VM to another VM's service).
    kind: &'static str,
    protocol: &'static str,
    /// The port name on the receiving service, for routes.
    port: Option<String>,
    /// The `Host` a route answers.
    host: Option<String>,
    /// From the deployment file (true), or only measured (false).
    declared: bool,
    observed: Option<Observed>,
    /// The path packets take, first hop first.
    hops: Vec<Hop>,
    /// For `flow` and `external` links: what conntrack counted.
    flow: Option<FlowSeen>,
}

impl Link {
    #[must_use]
    pub fn new(
        (kind, from, to): (&'static str, String, String),
        protocol: &'static str,
        port: Option<String>,
        host: Option<String>,
        declared: bool,
        observed: Option<Observed>,
        hops: Vec<Hop>,
    ) -> Self {
        Self {
            id: format!("{kind}:{from}>{to}"),
            from,
            to,
            kind,
            protocol,
            port,
            host,
            declared,
            observed,
            hops,
            flow: None,
        }
    }

    /// The same link with what conntrack counted on it.
    #[must_use]
    pub fn with_flow(mut self, flow: FlowSeen) -> Self {
        self.flow = Some(flow);
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn observed(&self) -> Option<&Observed> {
        self.observed.as_ref()
    }
}

/// Connections a VM opened to one destination (`FlowStats`), and the
/// control plane's verdict on them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlowSeen {
    destination: String,
    bytes_out: u64,
    bytes_in: u64,
    packets_out: u64,
    packets_in: u64,
    opened: u64,
    connections: u32,
    /// `declared`, `platform` or `undeclared`.
    verdict: String,
}

impl FlowSeen {
    /// `destination` (`ip:port/protocol`) and `verdict` with `[bytes out,
    /// bytes in, packets out, packets in, opened]` and the connections open.
    #[must_use]
    pub fn new(
        (destination, verdict): (String, String),
        [bytes_out, bytes_in, packets_out, packets_in, opened]: [u64; 5],
        connections: u32,
    ) -> Self {
        Self {
            destination,
            bytes_out,
            bytes_in,
            packets_out,
            packets_in,
            opened,
            connections,
            verdict,
        }
    }
}

/// Requests the worker's ingress forwarded on a link, cumulative, and the
/// rate since the previous read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Observed {
    requests: u64,
    client_errors: u64,
    server_errors: u64,
    #[serde(skip)]
    latency_ms_sum: u64,
    latency_ms_avg: u64,
    latency_ms_max: u64,
    /// Count per latency bound (`common.capnp` `EndpointStats`), since the
    /// VM started; empty when nothing reported one.
    latency_buckets: Vec<u64>,
    /// Requests per second since the previous read; none on the first.
    requests_per_s: Option<f64>,
}

impl Observed {
    #[must_use]
    pub fn new(
        requests: u64,
        (client_errors, server_errors): (u64, u64),
        (latency_ms_sum, latency_ms_max): (u64, u64),
    ) -> Self {
        Self {
            requests,
            client_errors,
            server_errors,
            latency_ms_sum,
            latency_ms_avg: latency_ms_sum.checked_div(requests).unwrap_or(0),
            latency_ms_max,
            latency_buckets: Vec::new(),
            requests_per_s: None,
        }
    }

    /// The same counters with their latency histogram.
    #[must_use]
    pub fn with_buckets(mut self, latency_buckets: Vec<u64>) -> Self {
        self.latency_buckets = latency_buckets;
        self
    }

    pub fn requests(&self) -> u64 {
        self.requests
    }

    /// Both counts together.
    #[must_use]
    pub fn plus(&self, other: &Self) -> Self {
        let (long, short) = if self.latency_buckets.len() >= other.latency_buckets.len() {
            (&self.latency_buckets, &other.latency_buckets)
        } else {
            (&other.latency_buckets, &self.latency_buckets)
        };
        let mut buckets = long.clone();
        for (sum, count) in buckets.iter_mut().zip(short) {
            *sum += count;
        }
        Self::new(
            self.requests + other.requests,
            (
                self.client_errors + other.client_errors,
                self.server_errors + other.server_errors,
            ),
            (
                self.latency_ms_sum + other.latency_ms_sum,
                self.latency_ms_max.max(other.latency_ms_max),
            ),
        )
        .with_buckets(buckets)
    }

    /// Sets the rate from the previous read's total, `elapsed_s` ago.
    pub fn rate_since(&mut self, previous: u64, elapsed_s: f64) {
        if elapsed_s > 0.0 && self.requests >= previous {
            #[expect(clippy::cast_precision_loss, reason = "a rate for display")]
            let rate = (self.requests - previous) as f64 / elapsed_s;
            self.requests_per_s = Some(rate);
        }
    }

    pub fn observed_mut(link: &mut Link) -> Option<&mut Self> {
        link.observed.as_mut()
    }
}

/// One step of a link's route.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hop {
    /// `ingress`, `bridge`, `tap`, `vm-nic`.
    kind: &'static str,
    name: String,
    /// The machine it is on.
    machine: String,
}

impl Hop {
    #[must_use]
    pub fn new(kind: &'static str, name: String, machine: String) -> Self {
        Self {
            kind,
            name,
            machine,
        }
    }
}

/// A box around cards: a project scope or a machine.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    /// `project:<project>/<environment>`, `machine:<id>`.
    id: String,
    /// `project`, `machine`.
    kind: &'static str,
    name: String,
    members: Vec<String>,
    facts: Vec<Fact>,
}

impl Group {
    pub fn is_machine(&self, machine: &str) -> bool {
        self.kind == "machine" && self.name == machine
    }

    pub fn add_member(&mut self, member: String) {
        self.members.push(member);
    }

    #[must_use]
    pub fn new(
        (id, kind, name): (String, &'static str, String),
        members: Vec<String>,
        facts: Vec<Fact>,
    ) -> Self {
        Self {
            id,
            kind,
            name,
            members,
            facts,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Drift {
    worker: String,
    vm: String,
    /// `missing` or `orphan`.
    kind: String,
}

impl Drift {
    #[must_use]
    pub fn new(worker: String, vm: String, kind: String) -> Self {
        Self { worker, vm, kind }
    }
}

/// Users and teams, for Owners and on-call.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Directory {
    users: Vec<User>,
    teams: Vec<Team>,
}

impl Directory {
    #[must_use]
    pub fn new(users: Vec<User>, teams: Vec<Team>) -> Self {
        Self { users, teams }
    }

    /// A user by id.
    #[must_use]
    pub fn user(&self, id: &str) -> Option<&User> {
        self.users.iter().find(|user| user.id == id)
    }

    /// The ids of the groups `user` belongs to, nested groups' members
    /// included.
    pub fn groups_of<'d>(&'d self, user: &'d str) -> impl Iterator<Item = &'d str> {
        self.teams
            .iter()
            .filter(move |team| team.everyone.iter().any(|member| member == user))
            .map(|team| team.id.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct User {
    id: String,
    name: String,
    /// `kind:value` each.
    contacts: Vec<String>,
}

impl User {
    #[must_use]
    pub fn new(id: String, name: String, contacts: Vec<String>) -> Self {
        Self { id, name, contacts }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Team {
    id: String,
    name: String,
    /// Members, nested teams' members included.
    everyone: Vec<String>,
    on_call_now: Vec<String>,
    /// `title <url>` each.
    runbooks: Vec<(String, String)>,
}

impl Team {
    #[must_use]
    pub fn new(
        (id, name): (String, String),
        everyone: Vec<String>,
        on_call_now: Vec<String>,
        runbooks: Vec<(String, String)>,
    ) -> Self {
        Self {
            id,
            name,
            everyone,
            on_call_now,
            runbooks,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct History {
    project: String,
    environment: String,
    generations: Vec<GenerationCard>,
    /// What publishing the current file would still do (`getPlan`), one
    /// step per line; `nothing to do` when converged.
    plan: String,
    /// What changed from each other kept generation to the current one
    /// (`getDiff`), for the change overlay.
    diffs: Vec<GenerationDiff>,
}

impl History {
    /// The same history with its diffs to the current generation.
    #[must_use]
    pub fn with_diffs(mut self, diffs: Vec<GenerationDiff>) -> Self {
        self.diffs = diffs;
        self
    }

    #[must_use]
    pub fn new(
        (project, environment): (String, String),
        generations: Vec<GenerationCard>,
        plan: String,
    ) -> Self {
        Self {
            project,
            environment,
            generations,
            plan,
            diffs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GenerationCard {
    number: u64,
    revision: String,
    path: String,
    current: bool,
    created_at: i64,
}

impl GenerationCard {
    #[must_use]
    pub fn number(&self) -> u64 {
        self.number
    }

    #[must_use]
    pub fn new(
        number: u64,
        revision: String,
        path: String,
        (current, created_at): (bool, i64),
    ) -> Self {
        Self {
            number,
            revision,
            path,
            current,
            created_at,
        }
    }
}

/// What changed from generation `from` to the current one, one line per
/// change (`target: what [class]`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GenerationDiff {
    from: u64,
    changes: String,
}

impl GenerationDiff {
    #[must_use]
    pub fn new(from: u64, changes: String) -> Self {
        Self { from, changes }
    }
}
