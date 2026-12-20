//! Builds the atlas (D1) from what the control plane answers: the topology
//! (`getTopology`), the cluster status (ingress counters and VM load), the
//! directory and each scope's history.
//!
//! Cards: one per VM (an orphan VM too), machine, worker ingress that
//! routes, and the Internet. Links: the Internet to each such ingress, and
//! each declared route from its worker's ingress to the VM, with the
//! ingress counters and the hops packets take (ingress, bridge, TAP, the
//! VM's NIC), and each call from a VM to another VM's service: the declared
//! ones, and the counters the called VM keeps per caller
//! (`<service> <- <caller vm>`), declared or not; the flows each VM opens (with
//! their verdict), effective facts and hardware.

use std::net::SocketAddr;

use commands::{common_capnp, history_capnp, master_capnp};

use super::model::{
    Atlas, Directory, Drift, Fact, FlowSeen, Group, History, Hop, Link, Live, Load, Node, Observed,
    Port, ServiceCard, ServiceFact, Team, User,
};

/// What one refresh read from the control plane.
pub struct Sources<'a> {
    now: i64,
    topology: master_capnp::topology::Reader<'a>,
    status: Option<common_capnp::cluster_status::Reader<'a>>,
    directory: Option<master_capnp::directory::Reader<'a>>,
    history: Vec<History>,
    /// The open incidents; none without history.
    incidents: Option<history_capnp::incidents::Reader<'a>>,
    /// The control plane's address and this console's end of the
    /// connection to it, for the platform cards.
    platform: Option<(SocketAddr, SocketAddr)>,
}

impl<'a> Sources<'a> {
    #[must_use]
    pub fn new(
        now: i64,
        topology: master_capnp::topology::Reader<'a>,
        (status, directory): (
            Option<common_capnp::cluster_status::Reader<'a>>,
            Option<master_capnp::directory::Reader<'a>>,
        ),
        history: Vec<History>,
    ) -> Self {
        Self {
            now,
            topology,
            status,
            directory,
            history,
            incidents: None,
            platform: None,
        }
    }

    /// The same sources with the open incidents.
    #[must_use]
    pub fn with_incidents(
        mut self,
        incidents: Option<history_capnp::incidents::Reader<'a>>,
    ) -> Self {
        self.incidents = incidents;
        self
    }

    /// The same sources with the control plane's address and this console's
    /// end of the connection.
    #[must_use]
    pub fn with_platform(mut self, master: SocketAddr, console: SocketAddr) -> Self {
        self.platform = Some((master, console));
        self
    }
}

fn text(reader: capnp::text::Reader<'_>) -> Result<String, capnp::Error> {
    Ok(String::from(reader.to_str()?))
}

/// The atlas.
///
/// # Errors
///
/// When an answer does not read as its schema.
pub fn build(sources: Sources<'_>) -> Result<Atlas, capnp::Error> {
    let topology = sources.topology;
    let statuses = match sources.status {
        Some(status) => Some(status.get_vms()?),
        None => None,
    };
    let mut nodes: Vec<Node> = Vec::new();
    let mut links: Vec<Link> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut live: Vec<Live> = Vec::new();
    let mut declared: Vec<String> = Vec::new();
    // Per machine with routes: the requests its routes saw, for the link
    // from the Internet.
    let mut ingress: Vec<(String, Option<Observed>)> = Vec::new();

    for scope in topology.get_scopes()? {
        let (project, environment) = (text(scope.get_project()?)?, text(scope.get_environment()?)?);
        let revision = text(scope.get_revision()?)?;
        live.push(Live::new(
            (project.clone(), environment.clone()),
            scope.get_generation(),
            revision.clone(),
            text(scope.get_store_path()?)?,
        ));
        let mut members = Vec::new();
        for vm in scope.get_vms()? {
            let status = match &statuses {
                Some(list) => find_status(*list, vm.get_key()?.to_str()?)?,
                None => None,
            };
            let node = vm_card(
                vm,
                (&project, &environment, &revision),
                scope.get_generation(),
                status,
                (&mut links, &mut ingress),
            )?;
            members.push(String::from(node.id()));
            declared.push(text(vm.get_key()?)?);
            nodes.push(node);
        }
        groups.push(Group::new(
            (
                format!("project:{project}/{environment}"),
                "project",
                format!("{project}/{environment}"),
            ),
            members,
            vec![
                Fact::new("generation", scope.get_generation().to_string(), "declared"),
                Fact::new("revision", revision, "declared"),
            ],
        ));
    }

    call_links(topology, statuses, &mut links)?;
    flow_links(topology, &mut nodes, &mut links)?;
    let workers = match sources.status {
        Some(status) => Some(status.get_workers()?),
        None => None,
    };
    machines(topology, (&declared, workers), &mut nodes, &mut groups)?;
    devices(topology, &mut nodes, &mut links)?;
    if let Some(incidents) = sources.incidents {
        incident_facts(incidents, &mut nodes)?;
    }
    ingress_cards(ingress, &mut nodes, &mut links, &mut groups);
    if let Some(platform) = sources.platform {
        platform_cards(topology, platform, &mut nodes, &mut links)?;
    }

    let mut drift = Vec::new();
    for entry in topology.get_drift()? {
        drift.push(Drift::new(
            text(entry.get_worker()?)?,
            text(entry.get_vm()?)?,
            text(entry.get_kind()?)?,
        ));
    }
    let directory = match sources.directory {
        Some(reader) => directory(reader)?,
        None => Directory::default(),
    };
    let convergence = sources.status.map_or(
        0,
        common_capnp::cluster_status::Reader::get_convergence_percent,
    );
    Ok(Atlas::new(
        sources.now,
        convergence,
        live,
        nodes,
        links,
        groups,
        drift,
        (directory, sources.history),
    ))
}

/// A VM's card, and its route links (added to `links`, their requests to
/// the worker's ingress total).
fn vm_card(
    vm: master_capnp::vm_node::Reader<'_>,
    (project, environment, revision): (&str, &str, &str),
    generation: u64,
    status: Option<common_capnp::vm_status::Reader<'_>>,
    (links, ingress): (&mut Vec<Link>, &mut Vec<(String, Option<Observed>)>),
) -> Result<Node, capnp::Error> {
    let key = text(vm.get_key()?)?;
    let id = format!("vm:{key}");
    let worker = text(vm.get_worker()?)?;
    let network = vm.get_network()?;
    let services = service_cards(vm.get_services()?)?;
    let state = text(vm.get_state()?)?;
    let health = vm_health(&state, vm.get_services()?)?;
    let mut facts = vec![
        Fact::new("cpus", vm.get_cpus().to_string(), "declared"),
        Fact::new("memory_mib", vm.get_memory_mi_b().to_string(), "declared"),
        Fact::new("generation", generation.to_string(), "declared"),
        Fact::new("revision", String::from(revision), "declared"),
    ];
    facts.extend(cost_facts(vm.get_cost()?)?);
    for (name, value) in [
        ("ip", network.get_ip()?),
        ("tap", network.get_tap()?),
        ("mac", network.get_mac()?),
        ("bridge", network.get_bridge()?),
    ] {
        let value = text(value)?;
        if !value.is_empty() {
            facts.push(Fact::new(name, value, "observed"));
        }
    }
    let observed = match status {
        Some(status) => observed(status.get_requests()?)?,
        None => None,
    };
    for service in vm.get_services()? {
        for route in service.get_routes()? {
            // Why only known hops: a VM its worker has not listed in an
            // inventory yet has no TAP or IP.
            let mut hops = vec![Hop::new(
                "ingress",
                format!("ingress@{worker}"),
                worker.clone(),
            )];
            for (kind, name) in [
                ("bridge", text(network.get_bridge()?)?),
                ("tap", text(network.get_tap()?)?),
                ("vm-nic", text(network.get_ip()?)?),
            ] {
                if !name.is_empty() {
                    hops.push(Hop::new(kind, name, worker.clone()));
                }
            }
            links.push(Link::new(
                ("route", format!("ingress:{worker}"), id.clone()),
                "http",
                Some(text(route.get_port()?)?),
                Some(text(route.get_host()?)?),
                true,
                observed.clone(),
                hops,
            ));
            add_ingress(ingress, &worker, observed.as_ref());
        }
    }
    Ok(Node::new(
        id,
        "vm",
        key,
        (
            Some(String::from(project)),
            Some(String::from(environment)),
            Some(worker),
        ),
        state,
        health,
        facts,
        (services, status.map(load).transpose()?),
    ))
}

/// The Internet's card, and each routing worker's ingress card and link.
fn ingress_cards(
    ingress: Vec<(String, Option<Observed>)>,
    nodes: &mut Vec<Node>,
    links: &mut Vec<Link>,
    groups: &mut [Group],
) {
    if !ingress.is_empty() {
        nodes.push(Node::new(
            String::from("external:internet"),
            "external",
            String::from("Internet"),
            (None, None, None),
            String::from("up"),
            "unknown",
            Vec::new(),
            (Vec::new(), None),
        ));
    }
    for (machine, observed) in ingress {
        nodes.push(Node::new(
            format!("ingress:{machine}"),
            "ingress",
            format!("ingress@{machine}"),
            (None, None, Some(machine.clone())),
            String::from("up"),
            "unknown",
            Vec::new(),
            (Vec::new(), None),
        ));
        links.push(Link::new(
            (
                "ingress",
                String::from("external:internet"),
                format!("ingress:{machine}"),
            ),
            "http",
            None,
            None,
            true,
            observed,
            vec![Hop::new(
                "ingress",
                format!("ingress@{machine}"),
                machine.clone(),
            )],
        ));
        if let Some(group) = groups.iter_mut().find(|group| group.is_machine(&machine)) {
            group.add_member(format!("ingress:{machine}"));
        }
    }
}

/// The platform: the control plane, this console, and the connections to
/// the control plane (each worker's, which carries its heartbeats and the
/// control plane's calls back; this console's reads). Drawn in the
/// "Platform control" layer, so the map shows the cluster before anything
/// is published.
fn platform_cards(
    topology: master_capnp::topology::Reader<'_>,
    (master, console): (SocketAddr, SocketAddr),
    nodes: &mut Vec<Node>,
    links: &mut Vec<Link>,
) -> Result<(), capnp::Error> {
    let control = String::from("platform:control-plane");
    let mut connected = 0_usize;
    let mut workers = 0_usize;
    for machine in topology.get_machines()? {
        let id = text(machine.get_id()?)?;
        let state = machine.get_state()?.to_str()?;
        workers += 1;
        // Why `observed` only when connected: a worker that never dialed
        // draws as declared but quiet.
        let observed = (state == "connected").then(|| {
            connected += 1;
            Observed::new(0, (0, 0), (0, 0))
        });
        links.push(Link::new(
            ("control", format!("machine:{id}"), control.clone()),
            "capnp",
            Some(master.port().to_string()),
            None,
            true,
            observed,
            vec![
                Hop::new(
                    "worker → control plane",
                    String::from("register on connect, heartbeat every interval"),
                    id.clone(),
                ),
                Hop::new(
                    "control plane → worker",
                    String::from("execute, metrics, inventory, over the same connection"),
                    id.clone(),
                ),
                Hop::new("state", String::from(state), id),
            ],
        ));
    }
    nodes.push(Node::new(
        control.clone(),
        "control_plane",
        String::from("control plane"),
        (None, None, None),
        String::from("up"),
        "healthy",
        vec![
            Fact::new("address", master.to_string(), "observed"),
            Fact::new(
                "workers connected",
                format!("{connected} of {workers}"),
                "observed",
            ),
        ],
        (Vec::new(), None),
    ));
    nodes.push(Node::new(
        String::from("platform:console"),
        "console",
        String::from("console"),
        (None, None, None),
        String::from("up"),
        "healthy",
        vec![Fact::new(
            "logged as",
            format!("client:{console}"),
            "observed",
        )],
        (Vec::new(), None),
    ));
    links.push(Link::new(
        ("control", String::from("platform:console"), control),
        "capnp",
        Some(master.port().to_string()),
        None,
        true,
        Some(Observed::new(0, (0, 0), (0, 0))),
        vec![Hop::new(
            "console → control plane",
            String::from(
                "getTopology, getClusterStatus, getDirectory, listGenerations, getPlan, getIncidents every refresh",
            ),
            String::new(),
        )],
    ));
    Ok(())
}

/// The machine cards and groups; a VM a machine reports that no file
/// declares gets its own card, marked orphan.
fn machines(
    topology: master_capnp::topology::Reader<'_>,
    (declared, workers): (
        &[String],
        Option<capnp::struct_list::Reader<'_, common_capnp::worker_status::Owned>>,
    ),
    nodes: &mut Vec<Node>,
    groups: &mut Vec<Group>,
) -> Result<(), capnp::Error> {
    for machine in topology.get_machines()? {
        let id = text(machine.get_id()?)?;
        let state = text(machine.get_state()?)?;
        let health = match state.as_str() {
            "connected" => "healthy",
            "disconnected" => "failed",
            _ => "unknown",
        };
        let (capacity, ceiling, subnet) = (
            machine.get_capacity()?,
            machine.get_ceiling()?,
            machine.get_subnet()?,
        );
        let mut facts = vec![
            Fact::new("cpus", capacity.get_cpus().to_string(), "observed"),
            Fact::new(
                "memory_mib",
                capacity.get_memory_mi_b().to_string(),
                "observed",
            ),
            Fact::new(
                "ceiling",
                format!(
                    "{} CPU, {} MiB",
                    ceiling.get_cpus(),
                    ceiling.get_memory_mi_b()
                ),
                "observed",
            ),
        ];
        facts.extend(cost_facts(machine.get_cost()?)?);
        let bridge = text(subnet.get_bridge()?)?;
        if !bridge.is_empty() {
            facts.push(Fact::new("bridge", bridge, "observed"));
            facts.push(Fact::new(
                "gateway",
                text(subnet.get_gateway()?)?,
                "observed",
            ));
            facts.push(Fact::new(
                "subnet",
                format!(
                    "{}-{}/{}",
                    subnet.get_first()?.to_str()?,
                    subnet.get_last()?.to_str()?,
                    subnet.get_netmask()?.to_str()?
                ),
                "observed",
            ));
        }
        hardware_facts(machine.get_hardware()?, power_of(workers, &id)?, &mut facts)?;
        let mut members: Vec<String> = nodes
            .iter()
            .filter(|node| node.is_on(&id))
            .map(|node| String::from(node.id()))
            .collect();
        for vm in machine.get_vms()? {
            let key = vm?.to_str()?;
            if declared.iter().any(|known| known == key) {
                continue;
            }
            let node_id = format!("vm:{key}");
            nodes.push(Node::new(
                node_id.clone(),
                "vm",
                String::from(key),
                (None, None, Some(id.clone())),
                String::from("running"),
                "unknown",
                vec![Fact::new(
                    "orphan",
                    String::from("no file declares it"),
                    "observed",
                )],
                (Vec::new(), None),
            ));
            members.push(node_id);
        }
        nodes.push(Node::new(
            format!("machine:{id}"),
            "machine",
            id.clone(),
            (None, None, Some(id.clone())),
            state,
            health,
            facts.clone(),
            (Vec::new(), None),
        ));
        groups.push(Group::new(
            (format!("machine:{id}"), "machine", id),
            members,
            facts,
        ));
    }
    Ok(())
}

/// Adds `observed` to `machine`'s ingress total.
fn add_ingress(
    ingress: &mut Vec<(String, Option<Observed>)>,
    machine: &str,
    observed: Option<&Observed>,
) {
    match ingress.iter_mut().find(|(on, _)| on == machine) {
        Some((_, total)) => {
            if let Some(observed) = observed {
                *total = Some(match total.take() {
                    Some(sum) => sum.plus(observed),
                    None => observed.clone(),
                });
            }
        }
        None => ingress.push((String::from(machine), observed.cloned())),
    }
}

fn find_status<'a>(
    list: capnp::struct_list::Reader<'a, common_capnp::vm_status::Owned>,
    key: &str,
) -> Result<Option<common_capnp::vm_status::Reader<'a>>, capnp::Error> {
    for status in list {
        if status.get_id()?.to_str()? == key {
            return Ok(Some(status));
        }
    }
    Ok(None)
}

fn load(status: common_capnp::vm_status::Reader<'_>) -> Result<Load, capnp::Error> {
    let metrics = status.get_metrics()?;
    Ok(Load::new(
        metrics.get_cpu_ms(),
        metrics.get_memory_usage(),
        (
            metrics.get_network_rx_bytes(),
            metrics.get_network_tx_bytes(),
        ),
        status.get_uptime(),
    ))
}

/// The VM's ingress counters, summed over its paths; none when it saw no
/// request. Calls from other VMs are left out: they are their own links.
fn observed(
    requests: capnp::struct_list::Reader<'_, common_capnp::endpoint_stats::Owned>,
) -> Result<Option<Observed>, capnp::Error> {
    let mut sum: Option<Observed> = None;
    for path in requests {
        if path.get_path()?.to_str()?.contains(CALLED_BY) {
            continue;
        }
        sum = Some(add(sum, stats(path)));
    }
    Ok(sum)
}

fn stats(path: common_capnp::endpoint_stats::Reader<'_>) -> Observed {
    Observed::new(
        path.get_requests(),
        (path.get_client_errors(), path.get_server_errors()),
        (path.get_latency_ms_sum(), path.get_latency_ms_max()),
    )
    .with_buckets(
        path.get_latency_buckets()
            .map_or_default(|counts| counts.iter().collect()),
    )
}

fn add(sum: Option<Observed>, one: Observed) -> Observed {
    match sum {
        Some(total) => total.plus(&one),
        None => one,
    }
}

/// The separator in a called VM's counter key: `<service> <- <caller vm>`.
const CALLED_BY: &str = " <- ";

/// One call: from `vm:<caller>` to `vm:<called>`, for the called service's
/// host and port.
struct CallLink {
    caller: String,
    called: String,
    worker: String,
    host: String,
    port: Option<String>,
    declared: bool,
    observed: Option<Observed>,
}

/// Which VM serves each service host: (host, vm key, worker).
fn serving(
    topology: master_capnp::topology::Reader<'_>,
) -> Result<Vec<(String, String, String)>, capnp::Error> {
    let mut serving = Vec::new();
    for scope in topology.get_scopes()? {
        let (environment, project) = (
            scope.get_environment()?.to_str()?,
            scope.get_project()?.to_str()?,
        );
        for vm in scope.get_vms()? {
            for service in vm.get_services()? {
                serving.push((
                    format!("{}.{environment}.{project}", service.get_name()?.to_str()?),
                    text(vm.get_key()?)?,
                    text(vm.get_worker()?)?,
                ));
            }
        }
    }
    Ok(serving)
}

/// A link for each declared call and each counted one. A declared call
/// whose target no file has stays out (publish refuses it).
fn call_links(
    topology: master_capnp::topology::Reader<'_>,
    statuses: Option<capnp::struct_list::Reader<'_, common_capnp::vm_status::Owned>>,
    links: &mut Vec<Link>,
) -> Result<(), capnp::Error> {
    let serving = serving(topology)?;
    let mut calls: Vec<CallLink> = Vec::new();
    for scope in topology.get_scopes()? {
        for vm in scope.get_vms()? {
            let from = vm.get_key()?.to_str()?;
            for service in vm.get_services()? {
                for call in service.get_calls()? {
                    let host = call.get_host()?.to_str()?;
                    let Some((_, called, worker)) =
                        serving.iter().find(|(serves, _, _)| serves == host)
                    else {
                        continue;
                    };
                    calls.push(CallLink {
                        caller: String::from(from),
                        called: called.clone(),
                        worker: worker.clone(),
                        host: String::from(host),
                        port: Some(text(call.get_port()?)?),
                        declared: true,
                        observed: None,
                    });
                }
            }
        }
    }
    for status in statuses.into_iter().flatten() {
        let target = status.get_id()?.to_str()?;
        for path in status.get_requests()? {
            let Some((service, caller)) = path.get_path()?.to_str()?.split_once(CALLED_BY) else {
                continue;
            };
            let Some((host, _, worker)) = serving
                .iter()
                .find(|(serves, vm, _)| vm == target && serves.split('.').next() == Some(service))
            else {
                continue;
            };
            match calls
                .iter_mut()
                .find(|link| link.caller == caller && link.host == *host)
            {
                Some(link) => link.observed = Some(add(link.observed.take(), stats(path))),
                None => calls.push(CallLink {
                    caller: String::from(caller),
                    called: String::from(target),
                    worker: worker.clone(),
                    host: host.clone(),
                    port: None,
                    declared: false,
                    observed: Some(stats(path)),
                }),
            }
        }
    }
    for call in calls {
        links.push(Link::new(
            (
                "call",
                format!("vm:{}", call.caller),
                format!("vm:{}", call.called),
            ),
            "http",
            call.port,
            Some(call.host),
            call.declared,
            call.observed,
            vec![Hop::new(
                "ingress",
                format!("ingress@{}", call.worker),
                call.worker,
            )],
        ));
    }
    Ok(())
}

/// `failed` and `absent` VMs are failed and missing; a running one is
/// degraded while any service's check is not passing.
fn vm_health(
    state: &str,
    services: capnp::struct_list::Reader<'_, master_capnp::service_node::Owned>,
) -> Result<&'static str, capnp::Error> {
    Ok(match state {
        "failed" => "failed",
        "absent" => "missing",
        "running" => {
            let mut health = "healthy";
            for service in services {
                let result = service.get_health_state()?.to_str()?;
                if result == "failing" || result == "retrying" {
                    health = "degraded";
                }
            }
            health
        }
        _ => "unknown",
    })
}

fn service_cards(
    services: capnp::struct_list::Reader<'_, master_capnp::service_node::Owned>,
) -> Result<Vec<ServiceCard>, capnp::Error> {
    let mut cards = Vec::with_capacity(services.len() as usize);
    for service in services {
        let mut ports = Vec::new();
        for port in service.get_ports()? {
            ports.push(Port::new(text(port.get_name()?)?, port.get_number()));
        }
        let mut facts = Vec::new();
        for fact in service.get_facts()? {
            facts.push(ServiceFact::new(
                text(fact.get_name()?)?,
                text(fact.get_value()?)?,
                text(fact.get_source()?)?,
            ));
        }
        let mut tags = Vec::new();
        for tag in service.get_tags()? {
            tags.push(text(tag?)?);
        }
        cards.push(ServiceCard::new(
            (
                text(service.get_name()?)?,
                text(service.get_package()?)?,
                text(service.get_reload()?)?,
            ),
            ports,
            (
                endpoint(service.get_health()?)?,
                endpoint(service.get_metrics()?)?,
            ),
            text(service.get_health_state()?)?,
            (facts, tags),
        ));
    }
    Ok(cards)
}

fn endpoint(
    endpoint: master_capnp::endpoint_node::Reader<'_>,
) -> Result<Option<String>, capnp::Error> {
    let port = endpoint.get_port()?.to_str()?;
    if port.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!("{port} {}", endpoint.get_path()?.to_str()?)))
}

fn directory(reader: master_capnp::directory::Reader<'_>) -> Result<Directory, capnp::Error> {
    let mut users = Vec::new();
    for user in reader.get_users()? {
        let mut contacts = Vec::new();
        for contact in user.get_contacts()? {
            contacts.push(format!(
                "{}:{}",
                contact.get_kind()?.to_str()?,
                contact.get_value()?.to_str()?
            ));
        }
        users.push(User::new(
            text(user.get_id()?)?,
            text(user.get_name()?)?,
            contacts,
        ));
    }
    let mut teams = Vec::new();
    for group in reader.get_groups()? {
        let mut runbooks = Vec::new();
        for runbook in group.get_runbooks()? {
            runbooks.push((text(runbook.get_title()?)?, text(runbook.get_url()?)?));
        }
        teams.push(Team::new(
            (text(group.get_id()?)?, text(group.get_name()?)?),
            texts(group.get_everyone()?)?,
            texts(group.get_on_call_now()?)?,
            runbooks,
        ));
    }
    Ok(Directory::new(users, teams))
}

fn texts(list: capnp::text_list::Reader<'_>) -> Result<Vec<String>, capnp::Error> {
    let mut out = Vec::with_capacity(list.len() as usize);
    for item in list {
        out.push(text(item?)?);
    }
    Ok(out)
}

/// One link per flow a VM opened that no other link stands for: to another
/// VM directly (`flow`), or out of the cluster (`external`, to a card per
/// declared external system or per address). Flows through the ingress are
/// the call links already; DNS is the platform's.
fn flow_links(
    topology: master_capnp::topology::Reader<'_>,
    nodes: &mut Vec<Node>,
    links: &mut Vec<Link>,
) -> Result<(), capnp::Error> {
    for scope in topology.get_scopes()? {
        for vm in scope.get_vms()? {
            let from = format!("vm:{}", text(vm.get_key()?)?);
            for node in vm.get_flows()? {
                let flow = node.get_flow()?;
                let verdict = text(node.get_verdict()?)?;
                let peer = flow.get_peer()?.to_str()?;
                if peer == "ingress" || verdict == "platform" {
                    continue;
                }
                let destination =
                    format!("{}:{}", flow.get_destination()?.to_str()?, flow.get_port());
                let (kind, to) = if let Some(target) = peer.strip_prefix("vm:") {
                    ("flow", format!("vm:{target}"))
                } else {
                    let name = match node.get_external()?.to_str()? {
                        "" => destination.clone(),
                        external => String::from(external),
                    };
                    ("external", external_card(nodes, name))
                };
                let protocol = match flow.get_protocol()?.to_str()? {
                    "tcp" => "tcp",
                    "udp" => "udp",
                    "icmp" => "icmp",
                    _ => "ip",
                };
                let seen = FlowSeen::new(
                    (format!("{destination}/{protocol}"), verdict.clone()),
                    [
                        flow.get_bytes_out(),
                        flow.get_bytes_in(),
                        flow.get_packets_out(),
                        flow.get_packets_in(),
                        flow.get_opened(),
                    ],
                    flow.get_connections(),
                );
                links.push(
                    Link::new(
                        (kind, from.clone(), to),
                        protocol,
                        Some(flow.get_port().to_string()),
                        None,
                        verdict == "declared",
                        None,
                        Vec::new(),
                    )
                    .with_flow(seen),
                );
            }
        }
    }
    Ok(())
}

/// The id of the card for external system `name`, added when new.
fn external_card(nodes: &mut Vec<Node>, name: String) -> String {
    let id = format!("external:{name}");
    if !nodes.iter().any(|known| known.id() == id) {
        nodes.push(Node::new(
            id.clone(),
            "external",
            name,
            (None, None, None),
            String::from("up"),
            "unknown",
            Vec::new(),
            (Vec::new(), None),
        ));
    }
    id
}

/// Worker `id`'s power now; none when unknown or not reported.
fn power_of(
    workers: Option<capnp::struct_list::Reader<'_, common_capnp::worker_status::Owned>>,
    id: &str,
) -> Result<Option<f32>, capnp::Error> {
    for worker in workers.into_iter().flatten() {
        let watts = worker.get_metrics()?.get_power_watts();
        if worker.get_id()?.to_str()? == id && watts >= 0.0 {
            return Ok(Some(watts));
        }
    }
    Ok(None)
}

/// A machine's hardware from its last inventory, and its power now, as
/// card facts; no hardware before the first inventory.
fn hardware_facts(
    hardware: common_capnp::hardware::Reader<'_>,
    watts: Option<f32>,
    facts: &mut Vec<Fact>,
) -> Result<(), capnp::Error> {
    if let Some(watts) = watts {
        facts.push(Fact::new("power", format!("{watts:.0} W"), "observed"));
    }
    let model = text(hardware.get_cpu_model()?)?;
    if !model.is_empty() {
        facts.push(Fact::new(
            "cpu",
            format!(
                "{model} ({} cores, {} threads)",
                hardware.get_cores(),
                hardware.get_threads()
            ),
            "observed",
        ));
    }
    let vendor = hardware.get_bios_vendor()?.to_str()?;
    if !vendor.is_empty() {
        facts.push(Fact::new(
            "bios",
            format!(
                "{vendor} {} ({})",
                hardware.get_bios_version()?.to_str()?,
                hardware.get_bios_date()?.to_str()?
            ),
            "observed",
        ));
    }
    for nic in hardware.get_nics()? {
        let speed = match nic.get_speed_mbps() {
            0 => String::new(),
            mbps => format!(" {mbps} Mb/s"),
        };
        let neighbor = match nic.get_neighbor()?.to_str()? {
            "" => String::new(),
            system => format!(" → {system} {}", nic.get_neighbor_port()?.to_str()?),
        };
        facts.push(Fact::new(
            "nic",
            format!(
                "{} {} {}{speed} {}{neighbor}",
                nic.get_name()?.to_str()?,
                nic.get_driver()?.to_str()?,
                nic.get_firmware()?.to_str()?,
                nic.get_state()?.to_str()?
            ),
            "observed",
        ));
    }
    for disk in hardware.get_disks()? {
        facts.push(Fact::new(
            "disk",
            format!(
                "{} {} {} GB, SMART {}",
                disk.get_name()?.to_str()?,
                disk.get_model()?.to_str()?,
                disk.get_size_bytes() / 1_000_000_000,
                disk.get_smart()?.to_str()?
            ),
            "observed",
        ));
    }
    let power = text(hardware.get_power()?)?;
    if !power.is_empty() {
        facts.push(Fact::new("power source", power, "observed"));
    }
    Ok(())
}

/// A card per network device, and a `wire` link to each machine either
/// side names as its LLDP neighbour (the device's port, or the machine's
/// NIC naming the device's system name).
fn devices(
    topology: master_capnp::topology::Reader<'_>,
    nodes: &mut Vec<Node>,
    links: &mut Vec<Link>,
) -> Result<(), capnp::Error> {
    for device in topology.get_devices()? {
        let name = text(device.get_name()?)?;
        let id = format!("device:{name}");
        let sys_name = device.get_sys_name()?.to_str()?;
        let mut facts = vec![
            Fact::new("address", text(device.get_address()?)?, "declared"),
            Fact::new("model", text(device.get_descr()?)?, "observed"),
        ];
        let error = text(device.get_error()?)?;
        if !error.is_empty() {
            facts.push(Fact::new("error", error, "observed"));
        }
        let mut wired: Vec<(String, String)> = Vec::new();
        for port in device.get_ports()? {
            let port_name = port.get_name()?.to_str()?;
            let neighbor = port.get_neighbor()?.to_str()?;
            facts.push(Fact::new(
                "port",
                format!(
                    "{port_name} {} {} Mb/s{}",
                    port.get_status()?.to_str()?,
                    port.get_speed_mbps(),
                    if neighbor.is_empty() {
                        String::new()
                    } else {
                        format!(" → {neighbor} {}", port.get_neighbor_port()?.to_str()?)
                    }
                ),
                "observed",
            ));
            if !neighbor.is_empty() {
                wired.push((String::from(neighbor), String::from(port_name)));
            }
        }
        for machine in topology.get_machines()? {
            let machine_id = machine.get_id()?.to_str()?;
            for nic in machine.get_hardware()?.get_nics()? {
                if !sys_name.is_empty() && nic.get_neighbor()?.to_str()? == sys_name {
                    wired.push((String::from(machine_id), text(nic.get_neighbor_port()?)?));
                }
            }
        }
        for (machine, port) in wired {
            let to = format!("machine:{machine}");
            let known = nodes.iter().any(|node| node.id() == to);
            let id_taken = links
                .iter()
                .any(|link| link.id() == format!("wire:{id}>{to}"));
            if known && !id_taken {
                links.push(Link::new(
                    ("wire", id.clone(), to),
                    "ethernet",
                    Some(port),
                    None,
                    true,
                    None,
                    Vec::new(),
                ));
            }
        }
        nodes.push(Node::new(
            id,
            "device",
            name,
            (None, None, None),
            text(device.get_state()?)?,
            if device.get_state()?.to_str()? == "up" {
                "healthy"
            } else {
                "failed"
            },
            facts,
            (Vec::new(), None),
        ));
    }
    Ok(())
}

/// `cost`: what a month costs, how it splits, or "—" when not priced; and
/// `cost_monthly` (a number, for the console's totals) when priced.
fn cost_facts(cost: master_capnp::cost_node::Reader<'_>) -> Result<Vec<Fact>, capnp::Error> {
    let monthly = cost.get_monthly();
    if monthly < 0.0 {
        return Ok(vec![Fact::new("cost", String::from("—"), "computed")]);
    }
    let currency = cost.get_currency()?.to_str()?;
    let watts = cost.get_watts();
    let power = if watts < 0.0 {
        String::from("power unknown")
    } else {
        format!("power {:.2} at {watts:.0} W", cost.get_power())
    };
    Ok(vec![
        Fact::new(
            "cost",
            format!(
                "{monthly:.2} {currency}/month (fixed {:.2}, {power}, {:.0} % of the machine)",
                cost.get_fixed(),
                cost.get_share() * 100.0
            ),
            "computed",
        ),
        Fact::new(
            "cost_monthly",
            format!("{monthly:.2} {currency}"),
            "computed",
        ),
    ])
}

/// An `incident` fact on each VM card with an open incident: its id, what
/// (the service, or the VM), the cause, since when, and who is on call.
fn incident_facts(
    incidents: history_capnp::incidents::Reader<'_>,
    nodes: &mut [Node],
) -> Result<(), capnp::Error> {
    for incident in incidents.get_items()? {
        let id = format!("vm:{}", incident.get_vm()?.to_str()?);
        let Some(node) = nodes.iter_mut().find(|node| node.id() == id) else {
            continue;
        };
        let what = match incident.get_service()?.to_str()? {
            "" => String::new(),
            service => format!("{service}: "),
        };
        let mut on_call = Vec::new();
        for user in incident.get_on_call()? {
            on_call.push(user?.to_str()?);
        }
        node.push_fact(Fact::new(
            "incident",
            format!(
                "#{} {what}{} · since {} · owner {} · on call {}",
                incident.get_id(),
                incident.get_cause()?.to_str()?,
                incident.get_opened_at(),
                incident.get_owner()?.to_str()?,
                if on_call.is_empty() {
                    String::from("nobody")
                } else {
                    on_call.join(", ")
                }
            ),
            "observed",
        ));
    }
    Ok(())
}
