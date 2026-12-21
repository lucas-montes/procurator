//! `pcr-test cp …`: the control plane over its Cap'n Proto `Master`. The
//! control plane owns the VMs; these commands change what it wants.

use std::{io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, process::Command};

use deployment::Model;

use commands::{
    ch_capnp::vm_config,
    common_capnp::{self, result},
    history_capnp,
    master_capnp::{self, master},
};

use crate::{
    error::Error,
    output::{Cell, Report, Table},
    rpc,
};

#[derive(Debug, clap::Subcommand)]
pub enum CpCommand {
    /// Cluster status: each scope's generation, convergence, workers and VMs.
    Status,
    /// Push a deployment file's closure to the cache, then publish it as
    /// its scope's next generation.
    Publish(PublishArgs),
    /// The steps publishing a deployment file would take now; publishes
    /// nothing.
    Plan {
        /// A store path, or a flake ref to build (e.g. `.#procuratorDeployment`).
        path: String,
    },
    /// A scope's generations, oldest first; without a scope, every
    /// published generation, newest first (needs `[metrics]`).
    Generations {
        project: Option<String>,
        environment: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// What changes from one generation of a scope to another.
    Diff {
        project: String,
        environment: String,
        from: u64,
        to: u64,
    },
    /// Make an earlier generation the scope's current one again.
    Rollback {
        project: String,
        environment: String,
        generation: u64,
    },
    /// One generation's deployment file.
    Deployment {
        project: String,
        environment: String,
        generation: u64,
    },
    /// The scope, generation and revision that first deployed a store path.
    Label { path: String },
    /// Scopes with their VMs and services, the machines, and the VMs
    /// missing or orphaned.
    Topology,
    /// Users and groups from platform config, with who is on call now.
    Directory,
    /// Cluster events since a unix time, oldest first (needs `[metrics]`).
    Events {
        #[arg(long, default_value_t = 0)]
        since: i64,
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
    /// Incidents, newest first: open ones, or every one opened since a unix
    /// time (needs `[metrics]`).
    Incidents {
        #[arg(long)]
        open: bool,
        #[arg(long, default_value_t = 0)]
        since: i64,
    },
    /// What each machine and VM costs a month (`[cost]`), and the totals per
    /// project.
    Cost,
    /// Network devices from their last poll: state, model, each port with
    /// its counters and LLDP neighbour.
    Devices,
    /// Every device port's counters since a unix time (needs `[metrics]`).
    DeviceSeries {
        #[arg(long, default_value_t = 0)]
        since: i64,
    },
    /// Each machine's hardware from its last inventory (BIOS, CPU, NICs
    /// with LLDP neighbours, disks with SMART) and its power now.
    Hardware,
    /// Each VM's flows now (from conntrack), judged against what its
    /// services declare: declared, platform or undeclared.
    Flows,
    /// Every VM's flows since a unix time, oldest first (needs `[metrics]`).
    FlowSeries {
        #[arg(long, default_value_t = 0)]
        since: i64,
    },
    /// One request's spans from every connected worker, oldest first.
    Trace { trace_id: String },
    /// A VM's request series since a unix time (needs `[metrics]`): its
    /// totals, or one key (`<kind> <caller> -> <callee>` of its spans, or
    /// `<service> <- <caller vm>` of its calls), with p50/p95/p99 per point.
    Requests {
        worker: String,
        vm: String,
        #[arg(long, default_value_t = 0)]
        since: i64,
        #[arg(long, default_value = "")]
        key: String,
    },
    /// Mint a write token for the cache and write it to a netrc file.
    CacheToken(CacheTokenArgs),
}

#[derive(Debug, clap::Args)]
pub struct PublishArgs {
    /// The deployment file (schema 3): a store path, or a flake ref to build,
    /// e.g. `.#procuratorDeployment`.
    path: String,
    /// The cache to push its closure to.
    #[arg(long, default_value = "http://127.0.0.1:8081/public")]
    cache: String,
    /// netrc with the write token for `--cache`.
    #[arg(long)]
    netrc: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct CacheTokenArgs {
    /// A label for the token in the cache's records.
    name: String,
    /// The cache's admin token (its hash is in the cache config).
    #[arg(long, env = "PCR_CACHE_ADMIN_TOKEN", default_value = "dev-admin-token")]
    admin_token: String,
    #[arg(long, default_value = "http://127.0.0.1:8081")]
    cache_url: String,
    /// The cache the token may write to.
    #[arg(long, default_value = "public")]
    cache: String,
    /// Where to write the netrc (mode 0600).
    #[arg(long, default_value = "~/.config/nix/netrc")]
    netrc: PathBuf,
}

pub async fn run(
    client: master::Client<vm_config::Owned>,
    command: CpCommand,
    json: bool,
) -> Result<(), Error> {
    match command {
        CpCommand::Status => status(client, json).await,
        CpCommand::Publish(args) => publish(client, args).await,
        CpCommand::Plan { path } => plan(client, &path).await,
        CpCommand::Generations {
            project: Some(project),
            environment: Some(environment),
            ..
        } => scope_generations(client, &project, &environment, json).await,
        CpCommand::Generations {
            project: None,
            environment: None,
            limit,
        } => generations(client, limit, json).await,
        CpCommand::Generations { .. } => Err(Error::Input(String::from(
            "generations takes both <project> and <environment>, or neither",
        ))),
        CpCommand::Diff {
            project,
            environment,
            from,
            to,
        } => diff(client, &project, &environment, from, to).await,
        CpCommand::Rollback {
            project,
            environment,
            generation,
        } => rollback(client, &project, &environment, generation).await,
        CpCommand::Deployment {
            project,
            environment,
            generation,
        } => deployment(client, &project, &environment, generation).await,
        CpCommand::Label { path } => label(client, &path, json).await,
        CpCommand::Directory => directory(client, json).await,
        CpCommand::Topology => topology(client, json).await,
        CpCommand::Events { since, limit } => events(client, since, limit, json).await,
        CpCommand::Hardware => hardware(client, json).await,
        CpCommand::Devices => devices(client, json).await,
        CpCommand::Cost => cost(client, json).await,
        CpCommand::Incidents { open, since } => incidents(client, (open, since), json).await,
        CpCommand::DeviceSeries { since } => device_series(client, since, json).await,
        CpCommand::Flows => flows(client, json).await,
        CpCommand::FlowSeries { since } => flow_series(client, since, json).await,
        CpCommand::Trace { trace_id } => trace(client, &trace_id, json).await,
        CpCommand::Requests {
            worker,
            vm,
            since,
            key,
        } => requests(client, (&worker, &vm, &key), since, json).await,
        CpCommand::CacheToken(args) => cache_token(&args),
    }
}

async fn status(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_cluster_status_request().send().promise.await?;
    let status = response.get()?.get_status()?;
    let mut report = Report::new();
    report.field(
        "convergence_percent",
        Cell::Percent(status.get_convergence_percent()),
    );
    let mut deployments = Table::titled(
        "deployments",
        &[
            "project",
            "environment",
            "generation",
            "revision",
            "vms",
            "path",
        ],
    );
    for deployment in status.get_deployments()? {
        deployments.row(vec![
            Cell::from(rpc::str(deployment.get_project()?)?),
            Cell::from(rpc::str(deployment.get_environment()?)?),
            Cell::Count(deployment.get_generation()),
            Cell::Revision(rpc::str(deployment.get_revision()?)?),
            Cell::Count(deployment.get_vms().into()),
            Cell::from(rpc::str(deployment.get_store_path()?)?),
        ]);
    }
    report.table(deployments);
    let mut workers = Table::titled(
        "workers",
        &[
            "id",
            "healthy",
            "up_to_date",
            "running_vms",
            "cpus",
            "cpu_busy",
            "load1",
            "mem_available_bytes",
            "disk_used_bytes",
            "disk_total_bytes",
            "uptime_s",
        ],
    );
    for worker in status.get_workers()? {
        let host = worker.get_metrics()?;
        workers.row(vec![
            Cell::from(rpc::str(worker.get_id()?)?),
            Cell::good_if(worker.get_healthy()),
            Cell::good_if(worker.get_up_to_date()),
            Cell::Count(worker.get_running_vms().into()),
            Cell::Count(host.get_cpus().into()),
            Cell::Share(host.get_cpu_busy()),
            Cell::Decimal(host.get_load1()),
            Cell::Bytes(host.get_mem_available()),
            Cell::bytes_or_missing(host.get_disk_usage()),
            Cell::bytes_or_missing(host.get_disk_total()),
            Cell::Seconds(host.get_uptime()),
        ]);
    }
    report.table(workers);
    let mut vms = Table::titled(
        "vms",
        &[
            "id",
            "worker",
            "status",
            "ip",
            "uptime_s",
            "cpu_ms",
            "rss_bytes",
            "drifted",
        ],
    );
    for vm in status.get_vms()? {
        let metrics = vm.get_metrics()?;
        let state = rpc::str(vm.get_status()?)?;
        vms.row(vec![
            Cell::from(rpc::str(vm.get_id()?)?),
            Cell::from(rpc::str(vm.get_worker_id()?)?),
            Cell::State(state.into(), crate::measured::vm_tone(state)),
            Cell::from(rpc::str(vm.get_ip()?)?),
            Cell::Seconds(vm.get_uptime()),
            Cell::Millis(metrics.get_cpu_ms()),
            Cell::Bytes(metrics.get_memory_usage()),
            Cell::bad_if(vm.get_drifted()),
        ]);
    }
    report.table(vms);
    crate::measured::add(&mut report, status.get_vms()?)?;
    report.print(json)
}

async fn publish(client: master::Client<vm_config::Owned>, args: PublishArgs) -> Result<(), Error> {
    // The control plane realises the file from the cache, and workers
    // substitute what it names from there, so its closure goes there first.
    let path = checked_store_path(&args.path)?;
    let status = Command::new("nix")
        .args(["copy", "--to", &args.cache, "--option", "netrc-file"])
        .arg(&args.netrc)
        .arg(&path)
        .status()
        .map_err(|source| Error::Spawn {
            program: "nix",
            source,
        })?;
    if !status.success() {
        return Err(Error::Input(format!("nix copy to {} failed", args.cache)));
    }
    let mut request = client.publish_request();
    request.get().set_store_path(&path);
    let response = request.send().promise.await?;
    report_published(
        decode_result::<master_capnp::published::Owned>(response.get()?.get_result()?)?,
        "published",
    )
}

async fn generations(
    client: master::Client<vm_config::Owned>,
    limit: u32,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_generations_request();
    request.get().set_limit(limit);
    let response = request.send().promise.await?;
    let items = decode_result::<history_capnp::generations::Owned>(response.get()?.get_result()?)?
        .get_items()?;
    let mut table = Table::new(&["generation", "at", "scope", "revision", "path"]);
    for item in items {
        table.row(vec![
            item.get_generation().to_string(),
            item.get_at().to_string(),
            rpc::text(item.get_scope()?)?,
            rpc::text(item.get_revision()?)?,
            rpc::text(item.get_path()?)?,
        ]);
    }
    table.print(json)
}

async fn events(
    client: master::Client<vm_config::Owned>,
    since: i64,
    limit: u32,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_events_request();
    request.get().set_since(since);
    request.get().set_limit(limit);
    let response = request.send().promise.await?;
    let items = decode_result::<history_capnp::events::Owned>(response.get()?.get_result()?)?
        .get_items()?;
    let mut table = Table::new(&["id", "at", "kind", "worker", "vm", "generation", "detail"]);
    for item in items {
        table.row(vec![
            item.get_id().to_string(),
            item.get_at().to_string(),
            rpc::text(item.get_kind()?)?,
            rpc::text(item.get_worker()?)?,
            rpc::text(item.get_vm()?)?,
            item.get_generation().to_string(),
            rpc::text(item.get_detail()?)?,
        ]);
    }
    table.print(json)
}

/// Mints a token with the cache's admin API (`POST /_api/v1/tokens`), then
/// writes it as a netrc entry. The token is never printed.
fn cache_token(args: &CacheTokenArgs) -> Result<(), Error> {
    let body = serde_json::json!({
        "name": args.name,
        "grants": [{ "cache": args.cache, "permission": "write" }],
    });
    let url = format!("{}/_api/v1/tokens", args.cache_url.trim_end_matches('/'));
    let output = Command::new("curl")
        .args(["-sS", "-X", "POST", &url])
        .args(["-H", &format!("Authorization: Bearer {}", args.admin_token)])
        .args([
            "-H",
            "Content-Type: application/json",
            "-d",
            &body.to_string(),
        ])
        .output()
        .map_err(|source| Error::Spawn {
            program: "curl",
            source,
        })?;
    if !output.status.success() {
        return Err(Error::Curl(format!(
            "POST {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let token = reply
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Error::Remote(format!("the cache did not return a token: {reply}")))?;

    let host = args
        .cache_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(['/', ':'])
        .next()
        .unwrap_or("127.0.0.1");
    let netrc = expand_home(&args.netrc);
    // Why: the default lives in ~/.config/nix, which a fresh machine lacks.
    if let Some(parent) = netrc.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&netrc)
        .map_err(|err| Error::Input(format!("{}: {err}", netrc.display())))?;
    writeln!(file, "machine {host} password {token}")?;
    println!(
        "wrote a write token for '{}' to {}",
        args.cache,
        netrc.display()
    );
    Ok(())
}

fn expand_home(path: &std::path::Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home).join(rest),
            None => path.to_path_buf(),
        },
        Err(_) => path.to_path_buf(),
    }
}

/// `Result(T, Text)`: the `Ok` value, or the server's message.
fn decode_result<T: capnp::traits::Owned>(
    result: result::Reader<'_, T, capnp::text::Owned>,
) -> Result<<T as capnp::traits::Owned>::Reader<'_>, Error> {
    match result.which().map_err(Error::from)? {
        result::Which::Ok(value) => value.map_err(Error::from),
        result::Which::Err(text) => Err(Error::Remote(rpc::text(text?)?)),
    }
}

/// Prints what a publish or rollback made current.
fn report_published(
    published: master_capnp::published::Reader<'_>,
    verb: &str,
) -> Result<(), Error> {
    let (project, environment) = (
        rpc::text(published.get_project()?)?,
        rpc::text(published.get_environment()?)?,
    );
    let generation = published.get_generation();
    if published.get_changed() {
        println!("{verb} {project}/{environment} generation {generation}");
    } else {
        println!("{project}/{environment} generation {generation} is already current");
    }
    Ok(())
}

/// `arg` when it is a store path; else builds it as a flake ref and
/// answers its output.
fn store_path(arg: &str) -> Result<String, Error> {
    if arg.starts_with("/nix/store/") {
        return Ok(String::from(arg));
    }
    let output = Command::new("nix")
        .args(["build", "--no-link", "--print-out-paths", arg])
        .output()
        .map_err(|source| Error::Spawn {
            program: "nix",
            source,
        })?;
    if !output.status.success() {
        return Err(Error::Input(format!(
            "nix build {arg}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .last()
        .map(String::from)
        .ok_or_else(|| Error::Input(format!("nix build {arg} printed no path")))
}

/// The store path of `arg`, once this tool has read it as a deployment file:
/// a refused file says why here, whatever control plane runs, and before
/// anything is copied.
fn checked_store_path(arg: &str) -> Result<String, Error> {
    let path = store_path(arg)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|err| Error::Input(format!("cannot read {path} (built from {arg}): {err}")))?;
    match Model::parse(&text) {
        Ok(_) => Ok(path),
        Err(source) => Err(Error::Refused { path, source }),
    }
}
async fn plan(client: master::Client<vm_config::Owned>, path: &str) -> Result<(), Error> {
    let path = checked_store_path(path)?;
    let mut request = client.get_plan_request();
    request.get().set_store_path(&path);
    let response = request.send().promise.await?;
    let text = decode_result::<capnp::text::Owned>(response.get()?.get_result()?)?;
    println!("{}", rpc::text(text)?);
    Ok(())
}

async fn scope_generations(
    client: master::Client<vm_config::Owned>,
    project: &str,
    environment: &str,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.list_generations_request();
    request.get().set_project(project);
    request.get().set_environment(environment);
    let response = request.send().promise.await?;
    let items = decode_result::<capnp::struct_list::Owned<master_capnp::generation_info::Owned>>(
        response.get()?.get_result()?,
    )?;
    let mut table = Table::new(&["generation", "current", "created_at", "revision", "path"]);
    for item in items {
        table.row(vec![
            item.get_number().to_string(),
            item.get_current().to_string(),
            item.get_created_at().to_string(),
            rpc::text(item.get_revision()?)?,
            rpc::text(item.get_store_path()?)?,
        ]);
    }
    table.print(json)
}

async fn diff(
    client: master::Client<vm_config::Owned>,
    project: &str,
    environment: &str,
    from: u64,
    to: u64,
) -> Result<(), Error> {
    let mut request = client.get_diff_request();
    request.get().set_project(project);
    request.get().set_environment(environment);
    request.get().set_from(from);
    request.get().set_to(to);
    let response = request.send().promise.await?;
    let text = decode_result::<capnp::text::Owned>(response.get()?.get_result()?)?;
    println!("{}", rpc::text(text)?);
    Ok(())
}

async fn rollback(
    client: master::Client<vm_config::Owned>,
    project: &str,
    environment: &str,
    generation: u64,
) -> Result<(), Error> {
    let mut request = client.rollback_request();
    request.get().set_project(project);
    request.get().set_environment(environment);
    request.get().set_generation(generation);
    let response = request.send().promise.await?;
    report_published(
        decode_result::<master_capnp::published::Owned>(response.get()?.get_result()?)?,
        "rolled back to",
    )
}

async fn deployment(
    client: master::Client<vm_config::Owned>,
    project: &str,
    environment: &str,
    generation: u64,
) -> Result<(), Error> {
    let mut request = client.get_deployment_request();
    request.get().set_project(project);
    request.get().set_environment(environment);
    request.get().set_generation(generation);
    let response = request.send().promise.await?;
    let file =
        decode_result::<master_capnp::deployment_file::Owned>(response.get()?.get_result()?)?;
    eprintln!(
        "generation {} revision {} {}",
        file.get_generation(),
        rpc::text(file.get_revision()?)?,
        rpc::text(file.get_store_path()?)?
    );
    println!("{}", rpc::text(file.get_file()?)?);
    Ok(())
}

async fn label(
    client: master::Client<vm_config::Owned>,
    path: &str,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_label_request();
    request.get().set_store_path(path);
    let response = request.send().promise.await?;
    let label = decode_result::<master_capnp::label::Owned>(response.get()?.get_result()?)?;
    let mut table = Table::new(&["project", "environment", "generation", "revision"]);
    table.row(vec![
        rpc::text(label.get_project()?)?,
        rpc::text(label.get_environment()?)?,
        label.get_generation().to_string(),
        rpc::text(label.get_revision()?)?,
    ]);
    table.print(json)
}

async fn directory(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_directory_request().send().promise.await?;
    let directory = response.get()?.get_directory()?;
    let mut users = Table::titled("users", &["user", "name", "contacts"]);
    for user in directory.get_users()? {
        let mut contacts = Vec::new();
        for contact in user.get_contacts()? {
            contacts.push(format!(
                "{}:{}",
                rpc::text(contact.get_kind()?)?,
                rpc::text(contact.get_value()?)?
            ));
        }
        users.row(vec![
            rpc::text(user.get_id()?)?,
            rpc::text(user.get_name()?)?,
            contacts.join(" "),
        ]);
    }
    let mut report = Report::new();
    report.table(users);
    let mut groups = Table::titled(
        "groups",
        &[
            "group",
            "name",
            "members",
            "groups",
            "everyone",
            "on_call",
            "rotation",
            "on_call_now",
            "runbooks",
        ],
    );
    for group in directory.get_groups()? {
        let rotation = match group.get_shift_hours() {
            0 => String::from("-"),
            hours => format!("{hours}h from {}", group.get_rotation_start()),
        };
        let mut runbooks = Vec::new();
        for runbook in group.get_runbooks()? {
            runbooks.push(format!(
                "{} <{}>",
                rpc::text(runbook.get_title()?)?,
                rpc::text(runbook.get_url()?)?
            ));
        }
        groups.row(vec![
            rpc::text(group.get_id()?)?,
            rpc::text(group.get_name()?)?,
            joined(group.get_members()?)?,
            joined(group.get_groups()?)?,
            joined(group.get_everyone()?)?,
            joined(group.get_on_call()?)?,
            rotation,
            joined(group.get_on_call_now()?)?,
            runbooks.join(", "),
        ]);
    }
    report.table(groups);
    report.print(json)
}

/// A text list as one comma-separated cell.
fn joined(list: capnp::text_list::Reader<'_>) -> Result<String, Error> {
    let mut items = Vec::with_capacity(list.len() as usize);
    for item in list {
        items.push(rpc::text(item?)?);
    }
    Ok(items.join(","))
}

async fn topology(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_topology_request().send().promise.await?;
    let topology = response.get()?.get_topology()?;
    let mut vms = Table::titled(
        "vms",
        &[
            "scope",
            "generation",
            "vm",
            "worker",
            "cpus",
            "memory_mib",
            "state",
            "ip",
            "tap",
            "mac",
            "bridge",
        ],
    );
    let mut services = Table::titled(
        "services",
        &[
            "vm",
            "service",
            "reload",
            "ports",
            "routes",
            "health",
            "metrics",
            "health_state",
        ],
    );
    for scope in topology.get_scopes()? {
        let name = format!(
            "{}/{}",
            rpc::text(scope.get_project()?)?,
            rpc::text(scope.get_environment()?)?
        );
        for vm in scope.get_vms()? {
            let key = rpc::text(vm.get_key()?)?;
            let network = vm.get_network()?;
            vms.row(vec![
                name.clone(),
                scope.get_generation().to_string(),
                key.clone(),
                rpc::text(vm.get_worker()?)?,
                vm.get_cpus().to_string(),
                vm.get_memory_mi_b().to_string(),
                rpc::text(vm.get_state()?)?,
                rpc::text(network.get_ip()?)?,
                rpc::text(network.get_tap()?)?,
                rpc::text(network.get_mac()?)?,
                rpc::text(network.get_bridge()?)?,
            ]);
            for service in vm.get_services()? {
                let mut ports = Vec::new();
                for port in service.get_ports()? {
                    ports.push(format!(
                        "{}={}",
                        rpc::text(port.get_name()?)?,
                        port.get_number()
                    ));
                }
                let mut routes = Vec::new();
                for route in service.get_routes()? {
                    routes.push(format!(
                        "{}->{}",
                        rpc::text(route.get_host()?)?,
                        rpc::text(route.get_port()?)?
                    ));
                }
                services.row(vec![
                    key.clone(),
                    rpc::text(service.get_name()?)?,
                    rpc::text(service.get_reload()?)?,
                    ports.join(","),
                    routes.join(","),
                    endpoint(service.get_health()?)?,
                    endpoint(service.get_metrics()?)?,
                    rpc::text(service.get_health_state()?)?,
                ]);
            }
        }
    }
    let mut report = Report::new();
    report.table(vms);
    report.table(services);
    machines_and_drift(&mut report, topology)?;
    report.print(json)
}

/// Adds the topology's machines and drift tables to `report`.
fn machines_and_drift<'a>(
    report: &mut Report<'a>,
    topology: master_capnp::topology::Reader<'a>,
) -> Result<(), Error> {
    let mut machines = Table::titled(
        "machines",
        &[
            "machine",
            "state",
            "cpus",
            "memory_mib",
            "ceiling",
            "bridge",
            "gateway",
            "pool",
            "vms",
        ],
    );
    for machine in topology.get_machines()? {
        let (capacity, ceiling, subnet) = (
            machine.get_capacity()?,
            machine.get_ceiling()?,
            machine.get_subnet()?,
        );
        machines.row(vec![
            rpc::text(machine.get_id()?)?,
            rpc::text(machine.get_state()?)?,
            capacity.get_cpus().to_string(),
            capacity.get_memory_mi_b().to_string(),
            format!("{}cpu/{}MiB", ceiling.get_cpus(), ceiling.get_memory_mi_b()),
            rpc::text(subnet.get_bridge()?)?,
            rpc::text(subnet.get_gateway()?)?,
            format!(
                "{}-{}/{}",
                rpc::text(subnet.get_first()?)?,
                rpc::text(subnet.get_last()?)?,
                rpc::text(subnet.get_netmask()?)?
            ),
            joined(machine.get_vms()?)?,
        ]);
    }
    report.table(machines);
    let mut drift = Table::titled("drift", &["worker", "vm", "kind"]);
    for entry in topology.get_drift()? {
        drift.row(vec![
            rpc::text(entry.get_worker()?)?,
            rpc::text(entry.get_vm()?)?,
            rpc::text(entry.get_kind()?)?,
        ]);
    }
    report.table(drift);
    Ok(())
}

/// `port path`, or empty when the service declares none.
fn endpoint(endpoint: master_capnp::endpoint_node::Reader<'_>) -> Result<String, Error> {
    let port = rpc::text(endpoint.get_port()?)?;
    if port.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("{port} {}", rpc::text(endpoint.get_path()?)?))
}

async fn trace(
    client: master::Client<vm_config::Owned>,
    trace_id: &str,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_trace_request();
    request.get().set_trace_id(trace_id);
    let response = request.send().promise.await?;
    let spans = decode_result::<capnp::struct_list::Owned<common_capnp::span::Owned>>(
        response.get()?.get_result()?,
    )?;
    let mut table = Table::new(&[
        "start_ms",
        "vm",
        "service",
        "kind",
        "peer",
        "request",
        "status",
        "duration_ms",
        "span",
        "parent",
        "error",
    ]);
    for span in spans {
        table.row(vec![
            span.get_start_unix_ms().to_string(),
            rpc::text(span.get_vm()?)?,
            rpc::text(span.get_service()?)?,
            rpc::text(span.get_kind()?)?,
            rpc::text(span.get_peer()?)?,
            format!(
                "{} {}",
                rpc::text(span.get_method()?)?,
                rpc::text(span.get_route()?)?
            ),
            span.get_status().to_string(),
            span.get_duration_ms().to_string(),
            rpc::text(span.get_span_id()?)?,
            rpc::text(span.get_parent_span_id()?)?,
            rpc::text(span.get_error_type()?)?,
        ]);
    }
    table.print(json)
}

/// Upper bounds of the worker's latency buckets, in ms
/// (`worker/src/guest/requests.rs` `LATENCY_BOUNDS_MS`).
const LATENCY_BOUNDS_MS: [u64; 13] = [1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10_000];

/// The bound under which `share` of `counts` fall: `>10000` past the last.
fn percentile(counts: &[u64], share: f64) -> String {
    let total: u64 = counts.iter().sum();
    if total == 0 {
        return String::from("-");
    }
    let mut seen = 0;
    for (index, count) in counts.iter().enumerate() {
        seen += count;
        // Why the casts: counts stay far below 2^53.
        #[allow(clippy::cast_precision_loss)]
        if seen as f64 >= share * total as f64 {
            return LATENCY_BOUNDS_MS
                .get(index)
                .map_or_else(|| String::from(">10000"), |bound| format!("≤{bound}"));
        }
    }
    String::from(">10000")
}

async fn requests(
    client: master::Client<vm_config::Owned>,
    (worker, vm, key): (&str, &str, &str),
    since: i64,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_request_series_request();
    request.get().set_worker_id(worker);
    request.get().set_vm_id(vm);
    request.get().set_since(since);
    request.get().set_key(key);
    let response = request.send().promise.await?;
    let points =
        decode_result::<history_capnp::request_series::Owned>(response.get()?.get_result()?)?
            .get_points()?;
    let mut table = Table::new(&[
        "at",
        "requests",
        "4xx",
        "5xx",
        "latency_ms_sum",
        "p50_ms",
        "p95_ms",
        "p99_ms",
    ]);
    // Counters are cumulative: each point's percentiles are of the requests
    // since the point before (of all of them for the first).
    let mut before: Vec<u64> = Vec::new();
    for point in points {
        let now: Vec<u64> = point.get_latency_buckets()?.iter().collect();
        let delta: Vec<u64> = now
            .iter()
            .enumerate()
            .map(|(index, count)| count.saturating_sub(before.get(index).copied().unwrap_or(0)))
            .collect();
        table.row(vec![
            point.get_at().to_string(),
            point.get_requests().to_string(),
            point.get_client_errors().to_string(),
            point.get_server_errors().to_string(),
            point.get_latency_ms_sum().to_string(),
            percentile(&delta, 0.5),
            percentile(&delta, 0.95),
            percentile(&delta, 0.99),
        ]);
        before = now;
    }
    table.print(json)
}

/// The columns of one flow, after its VM.
fn flow_row(flow: common_capnp::flow_stats::Reader<'_>) -> Result<Vec<String>, Error> {
    Ok(vec![
        rpc::text(flow.get_protocol()?)?,
        format!(
            "{}:{}",
            flow.get_destination()?.to_str().unwrap_or("?"),
            flow.get_port()
        ),
        rpc::text(flow.get_peer()?)?,
        flow.get_bytes_out().to_string(),
        flow.get_bytes_in().to_string(),
        flow.get_packets_out().to_string(),
        flow.get_packets_in().to_string(),
        flow.get_opened().to_string(),
        flow.get_connections().to_string(),
    ])
}

async fn flows(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_topology_request().send().promise.await?;
    let topology = response.get()?.get_topology()?;
    let mut table = Table::new(&[
        "vm",
        "worker",
        "protocol",
        "destination",
        "peer",
        "bytes_out",
        "bytes_in",
        "packets_out",
        "packets_in",
        "opened",
        "open_now",
        "verdict",
        "external",
    ]);
    for scope in topology.get_scopes()? {
        for vm in scope.get_vms()? {
            for node in vm.get_flows()? {
                let mut row = vec![rpc::text(vm.get_key()?)?, rpc::text(vm.get_worker()?)?];
                row.extend(flow_row(node.get_flow()?)?);
                row.push(rpc::text(node.get_verdict()?)?);
                row.push(rpc::text(node.get_external()?)?);
                table.row(row);
            }
        }
    }
    table.print(json)
}

async fn flow_series(
    client: master::Client<vm_config::Owned>,
    since: i64,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_flow_series_request();
    request.get().set_since(since);
    let response = request.send().promise.await?;
    let points = decode_result::<history_capnp::flow_series::Owned>(response.get()?.get_result()?)?
        .get_points()?;
    let mut table = Table::new(&[
        "at",
        "worker",
        "vm",
        "protocol",
        "destination",
        "peer",
        "bytes_out",
        "bytes_in",
        "packets_out",
        "packets_in",
        "opened",
        "open_now",
    ]);
    for point in points {
        let mut row = vec![
            point.get_at().to_string(),
            rpc::text(point.get_worker()?)?,
            rpc::text(point.get_vm()?)?,
        ];
        row.extend(flow_row(point.get_flow()?)?);
        table.row(row);
    }
    table.print(json)
}

async fn hardware(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_topology_request().send().promise.await?;
    let topology = response.get()?.get_topology()?;
    let status = client.get_cluster_status_request().send().promise.await?;
    let status = status.get()?.get_status()?;
    let mut hosts = Table::titled(
        "hosts",
        &[
            "machine", "cpu", "cores", "threads", "bios", "power", "watts",
        ],
    );
    let mut nics = Table::titled(
        "nics",
        &[
            "machine", "nic", "mac", "driver", "firmware", "mbps", "state", "neighbor", "port",
        ],
    );
    let mut disks = Table::titled("disks", &["machine", "disk", "model", "bytes", "smart"]);
    for machine in topology.get_machines()? {
        let id = rpc::text(machine.get_id()?)?;
        let hardware = machine.get_hardware()?;
        let mut watts = String::from("unknown");
        for worker in status.get_workers()? {
            let power = worker.get_metrics()?.get_power_watts();
            if rpc::text(worker.get_id()?)? == id && power >= 0.0 {
                watts = format!("{power:.1}");
            }
        }
        hosts.row(vec![
            id.clone(),
            rpc::text(hardware.get_cpu_model()?)?,
            hardware.get_cores().to_string(),
            hardware.get_threads().to_string(),
            format!(
                "{} {} {}",
                rpc::text(hardware.get_bios_vendor()?)?,
                rpc::text(hardware.get_bios_version()?)?,
                rpc::text(hardware.get_bios_date()?)?
            ),
            rpc::text(hardware.get_power()?)?,
            watts,
        ]);
        for nic in hardware.get_nics()? {
            nics.row(vec![
                id.clone(),
                rpc::text(nic.get_name()?)?,
                rpc::text(nic.get_mac()?)?,
                rpc::text(nic.get_driver()?)?,
                rpc::text(nic.get_firmware()?)?,
                nic.get_speed_mbps().to_string(),
                rpc::text(nic.get_state()?)?,
                rpc::text(nic.get_neighbor()?)?,
                rpc::text(nic.get_neighbor_port()?)?,
            ]);
        }
        for disk in hardware.get_disks()? {
            disks.row(vec![
                id.clone(),
                rpc::text(disk.get_name()?)?,
                rpc::text(disk.get_model()?)?,
                disk.get_size_bytes().to_string(),
                rpc::text(disk.get_smart()?)?,
            ]);
        }
    }
    let mut report = Report::new();
    report.table(hosts);
    report.table(nics);
    report.table(disks);
    report.print(json)
}

async fn devices(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_topology_request().send().promise.await?;
    let topology = response.get()?.get_topology()?;
    let mut devices = Table::titled(
        "devices",
        &[
            "device",
            "address",
            "state",
            "sys_name",
            "descr",
            "polled_at",
            "error",
        ],
    );
    let mut ports = Table::titled(
        "ports",
        &[
            "device",
            "index",
            "port",
            "status",
            "mbps",
            "in_octets",
            "out_octets",
            "in_errors",
            "out_errors",
            "neighbor",
            "neighbor_port",
        ],
    );
    for device in topology.get_devices()? {
        let name = rpc::text(device.get_name()?)?;
        devices.row(vec![
            name.clone(),
            rpc::text(device.get_address()?)?,
            rpc::text(device.get_state()?)?,
            rpc::text(device.get_sys_name()?)?,
            rpc::text(device.get_descr()?)?,
            device.get_polled_at().to_string(),
            rpc::text(device.get_error()?)?,
        ]);
        for port in device.get_ports()? {
            let mut row = vec![name.clone(), port.get_index().to_string()];
            row.extend(port_row(port)?);
            ports.row(row);
        }
    }
    let mut report = Report::new();
    report.table(devices);
    report.table(ports);
    report.print(json)
}

/// A port's columns after its device and index.
fn port_row(port: common_capnp::device_port::Reader<'_>) -> Result<Vec<String>, Error> {
    Ok(vec![
        rpc::text(port.get_name()?)?,
        rpc::text(port.get_status()?)?,
        port.get_speed_mbps().to_string(),
        port.get_in_octets().to_string(),
        port.get_out_octets().to_string(),
        port.get_in_errors().to_string(),
        port.get_out_errors().to_string(),
        rpc::text(port.get_neighbor()?)?,
        rpc::text(port.get_neighbor_port()?)?,
    ])
}

async fn device_series(
    client: master::Client<vm_config::Owned>,
    since: i64,
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_device_series_request();
    request.get().set_since(since);
    let response = request.send().promise.await?;
    let points =
        decode_result::<history_capnp::device_series::Owned>(response.get()?.get_result()?)?
            .get_points()?;
    let mut table = Table::new(&[
        "at",
        "device",
        "port",
        "status",
        "mbps",
        "in_octets",
        "out_octets",
        "in_errors",
        "out_errors",
        "neighbor",
        "neighbor_port",
    ]);
    for point in points {
        let mut row = vec![point.get_at().to_string(), rpc::text(point.get_device()?)?];
        row.extend(port_row(point.get_port()?)?);
        table.row(row);
    }
    table.print(json)
}

async fn cost(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_topology_request().send().promise.await?;
    let topology = response.get()?.get_topology()?;
    let mut table = Table::new(&[
        "kind", "name", "on", "monthly", "fixed", "power", "watts", "share", "currency",
    ]);
    for machine in topology.get_machines()? {
        let id = rpc::text(machine.get_id()?)?;
        table.row(cost_row(
            ("machine", id, String::new()),
            machine.get_cost()?,
        )?);
    }
    let mut totals: Vec<(String, String, f64)> = Vec::new();
    for scope in topology.get_scopes()? {
        let project = rpc::text(scope.get_project()?)?;
        for vm in scope.get_vms()? {
            let cost = vm.get_cost()?;
            table.row(cost_row(
                (
                    "vm",
                    rpc::text(vm.get_key()?)?,
                    rpc::text(vm.get_worker()?)?,
                ),
                cost,
            )?);
            if cost.get_monthly() >= 0.0 {
                let currency = rpc::text(cost.get_currency()?)?;
                match totals
                    .iter_mut()
                    .find(|(name, unit, _)| *name == project && *unit == currency)
                {
                    Some(total) => total.2 += cost.get_monthly(),
                    None => totals.push((project.clone(), currency, cost.get_monthly())),
                }
            }
        }
    }
    for (project, currency, monthly) in totals {
        table.row(vec![
            String::from("project"),
            project,
            String::new(),
            format!("{monthly:.2}"),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            currency,
        ]);
    }
    table.print(json)
}

/// One priced thing's columns; "—" when it has no price.
fn cost_row(
    (kind, name, on): (&str, String, String),
    cost: master_capnp::cost_node::Reader<'_>,
) -> Result<Vec<String>, Error> {
    let monthly = cost.get_monthly();
    if monthly < 0.0 {
        let mut row = vec![String::from(kind), name, on, String::from("—")];
        row.resize(9, String::new());
        return Ok(row);
    }
    let watts = cost.get_watts();
    Ok(vec![
        String::from(kind),
        name,
        on,
        format!("{monthly:.2}"),
        format!("{:.2}", cost.get_fixed()),
        format!("{:.2}", cost.get_power()),
        if watts < 0.0 {
            String::from("unknown")
        } else {
            format!("{watts:.1}")
        },
        format!("{:.3}", cost.get_share()),
        rpc::text(cost.get_currency()?)?,
    ])
}

async fn incidents(
    client: master::Client<vm_config::Owned>,
    (open, since): (bool, i64),
    json: bool,
) -> Result<(), Error> {
    let mut request = client.get_incidents_request();
    request.get().set_open_only(open);
    request.get().set_since(since);
    let response = request.send().promise.await?;
    let items = decode_result::<history_capnp::incidents::Owned>(response.get()?.get_result()?)?
        .get_items()?;
    let mut table = Table::new(&[
        "id",
        "opened_at",
        "resolved_at",
        "worker",
        "vm",
        "service",
        "cause",
        "owner",
        "on_call",
        "runbooks",
    ]);
    for item in items {
        let resolved = item.get_resolved_at();
        table.row(vec![
            item.get_id().to_string(),
            item.get_opened_at().to_string(),
            if resolved == 0 {
                String::from("open")
            } else {
                resolved.to_string()
            },
            rpc::text(item.get_worker()?)?,
            rpc::text(item.get_vm()?)?,
            rpc::text(item.get_service()?)?,
            rpc::text(item.get_cause()?)?,
            rpc::text(item.get_owner()?)?,
            joined_texts(item.get_on_call()?)?,
            joined_texts(item.get_runbooks()?)?,
        ]);
    }
    table.print(json)
}

/// A text list as one comma-separated cell.
fn joined_texts(list: capnp::text_list::Reader<'_>) -> Result<String, Error> {
    let mut out = Vec::with_capacity(list.len() as usize);
    for item in list {
        out.push(rpc::text(item?)?);
    }
    Ok(out.join(", "))
}
