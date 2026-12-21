//! `pcr-test worker …`: one worker over its Cap'n Proto `Worker`, for
//! testing it on its own. No control plane is involved: `apply` sends the
//! worker the `createVm` commands a deployment file plans for it.

use std::{net::SocketAddr, path::PathBuf, process::Command};

use commands::{
    ch_capnp::vm_config,
    common_capnp::{command, command_result},
    worker_capnp::worker,
};
use deployment::{Applied, Ceiling, Cluster, Effect, Model, Status, Worker};
use serde::{Deserialize, Serialize};

use crate::{
    error::Error,
    output::{Cell, Report, Table},
    rpc,
};

#[derive(Debug, clap::Subcommand)]
pub enum WorkerCommand {
    /// Worker status: id, health, running VMs.
    Read,
    /// The VMs the worker runs, with their state and routes' request counts.
    List,
    /// Create the VMs a deployment file (`lib.deployment`) places on this
    /// worker.
    Apply(ApplyArgs),
    /// Delete a VM, named `<vm>.<environment>.<project>`.
    Delete { key: String },
    /// Pause a running VM.
    Pause { id: String },
    /// Resume a paused VM.
    Resume { id: String },
    /// The VM's journal, oldest first.
    Logs(LogsArgs),
    /// GET a path on a VM through the worker's TLS proxy, minting its JWT.
    /// Arguments after `--` go to curl.
    Curl(CurlArgs),
}

#[derive(Debug, clap::Args)]
pub struct ApplyArgs {
    /// The deployment file (schema 3 JSON).
    file: PathBuf,
    /// This worker's id, as the file's placements name it.
    #[arg(long)]
    worker: String,
    /// Only this VM, `<vm>.<environment>.<project>`.
    #[arg(long)]
    vm: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct LogsArgs {
    id: String,
    /// Entries after this seq (0: the oldest kept).
    #[arg(long, default_value_t = 0)]
    after: u64,
    /// Entries per request.
    #[arg(long, default_value_t = 500)]
    limit: u32,
    /// Only this service's lines (its unit `<service>.service`).
    #[arg(long)]
    service: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct CurlArgs {
    /// The VM, as the proxy's host name starts with it.
    vm: String,
    /// The path on the VM, e.g. `/`.
    path: String,
    /// The worker's TOML config: its `proxy.jwt_hs256_secret` signs the JWT
    /// and its `proxy.base_domain` names the host.
    #[arg(long, env = "PCR_WORKER_CONFIG")]
    config: PathBuf,
    /// The proxy's address.
    #[arg(long, default_value = "127.0.0.1:8443")]
    proxy: SocketAddr,
    /// Arguments for curl, after `--`.
    #[arg(last = true)]
    extra: Vec<String>,
}

/// The parts of the worker's TOML that `curl` needs.
#[derive(Deserialize)]
struct WorkerConfig {
    proxy: ProxyConfig,
}

#[derive(Deserialize)]
struct ProxyConfig {
    jwt_hs256_secret: String,
    base_domain: String,
}

/// The claims the worker's proxy requires: `vm_id` and `exp`.
#[derive(Serialize)]
struct Claims<'a> {
    vm_id: &'a str,
    exp: u64,
}

pub async fn run(
    client: worker::Client<vm_config::Owned>,
    command: WorkerCommand,
    json: bool,
) -> Result<(), Error> {
    match command {
        WorkerCommand::Read => read(client, json).await,
        WorkerCommand::List => list(client, json).await,
        WorkerCommand::Apply(args) => apply(&client, &args).await,
        WorkerCommand::Delete { key } => delete(&client, &key).await,
        WorkerCommand::Pause { id } => {
            let mut request = client.pause_vm_request();
            request.get().set_id(&id);
            request.send().promise.await?;
            println!("paused {id}");
            Ok(())
        }
        WorkerCommand::Resume { id } => {
            let mut request = client.resume_vm_request();
            request.get().set_id(&id);
            request.send().promise.await?;
            println!("resumed {id}");
            Ok(())
        }
        WorkerCommand::Logs(args) => logs(client, args, json).await,
        WorkerCommand::Curl(args) => curl(&args),
    }
}

async fn read(client: worker::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.read_request().send().promise.await?;
    let data = response.get()?.get_data()?;
    let mut table = Table::new(&["id", "healthy", "running_vms", "up_to_date"]);
    table.row(vec![
        rpc::text(data.get_id()?)?,
        data.get_healthy().to_string(),
        data.get_running_vms().to_string(),
        data.get_up_to_date().to_string(),
    ]);
    table.print(json)
}

async fn list(client: worker::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.list_vms_request().send().promise.await?;
    let vms = response.get()?.get_vms()?;
    let mut table = Table::titled(
        "vms",
        &[
            "id", "worker", "status", "ip", "uptime_s", "drifted", "health", "requests",
        ],
    );
    for vm in vms {
        let health: Vec<String> = vm
            .get_health()?
            .iter()
            .map(|check| {
                Ok(format!(
                    "{}: {}",
                    rpc::text(check.get_service()?)?,
                    rpc::text(check.get_status()?)?
                ))
            })
            .collect::<Result<_, Error>>()?;
        let requests: u64 = vm
            .get_requests()?
            .iter()
            .map(commands::common_capnp::endpoint_stats::Reader::get_requests)
            .sum();
        let status = rpc::str(vm.get_status()?)?;
        table.row(vec![
            Cell::from(rpc::str(vm.get_id()?)?),
            Cell::from(rpc::str(vm.get_worker_id()?)?),
            Cell::State(status.into(), crate::measured::vm_tone(status)),
            Cell::from(rpc::str(vm.get_ip()?)?),
            Cell::Seconds(vm.get_uptime()),
            Cell::bad_if(vm.get_drifted()),
            Cell::from(health.join(", ")),
            Cell::Count(requests),
        ]);
    }
    let mut report = Report::new();
    report.table(table);
    crate::measured::add(&mut report, vms)?;
    report.print(json)
}

/// Sends this worker each `createVm` the deployment file plans for it.
async fn apply(client: &worker::Client<vm_config::Owned>, args: &ApplyArgs) -> Result<(), Error> {
    let input = |what: String| Error::Input(format!("{}: {what}", args.file.display()));
    let text = std::fs::read_to_string(&args.file).map_err(|err| input(err.to_string()))?;
    let models = [Model::parse(&text).map_err(|source| Error::Refused {
        path: args.file.display().to_string(),
        source,
    })?];
    let workers = [Worker::new(&args.worker, Ceiling::new(0, 0))];
    let cluster = Cluster::new(&models, &workers).map_err(|err| input(err.to_string()))?;
    if let Some(held) = cluster.held().first() {
        return Err(input(held.to_string()));
    }
    let plan = cluster.plan(&Applied::new(), &Status::new());
    let mut sent = 0;
    for step in plan.steps() {
        let key = step.vm().to_string();
        if !matches!(step.effect(), Effect::Created { .. })
            || args.vm.as_ref().is_some_and(|vm| *vm != key)
        {
            continue;
        }
        let mut message = capnp::message::Builder::new_default();
        step.encode(message.init_root())?;
        let mut request = client.execute_request();
        request
            .get()
            .set_command(message.get_root_as_reader::<command::Reader<'_, vm_config::Owned>>()?)?;
        report(
            &key,
            "created",
            request.send().promise.await?.get()?.get_result()?,
        )?;
        sent += 1;
    }
    if sent == 0 {
        return Err(input(format!("no VM to create on {}", args.worker)));
    }
    Ok(())
}

/// Sends `deleteVm` for `key`, `<vm>.<environment>.<project>`.
async fn delete(client: &worker::Client<vm_config::Owned>, key: &str) -> Result<(), Error> {
    let mut parts = key.splitn(3, '.');
    let (Some(vm), Some(environment), Some(project)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(Error::Input(format!(
            "{key}: expected <vm>.<environment>.<project>"
        )));
    };
    let mut request = client.execute_request();
    let mut labels = request.get().init_command().init_delete_vm();
    labels.set_project(project);
    labels.set_environment(environment);
    labels.set_vm(vm);
    report(
        key,
        "deleted",
        request.send().promise.await?.get()?.get_result()?,
    )
}

/// Prints what the worker answered for `key`.
fn report(key: &str, done: &str, result: command_result::Reader<'_>) -> Result<(), Error> {
    match result.which()? {
        command_result::Which::Applied(()) => {
            println!("{done} {key}");
            Ok(())
        }
        command_result::Which::Busy(()) => Err(Error::Input(format!(
            "{key}: busy, another command for it runs"
        ))),
        command_result::Which::Failed(error) => {
            Err(Error::Input(format!("{key}: {}", rpc::text(error?)?)))
        }
    }
}

async fn logs(
    client: worker::Client<vm_config::Owned>,
    args: LogsArgs,
    json: bool,
) -> Result<(), Error> {
    let mut table = Table::new(&["seq", "at_us", "unit", "priority", "message"]);
    let mut after = args.after;
    loop {
        let mut request = client.read_logs_request();
        request.get().set_id(&args.id);
        request.get().set_after(after);
        request.get().set_limit(args.limit);
        request
            .get()
            .set_service(args.service.as_deref().unwrap_or_default());
        let response = request.send().promise.await?;
        let reply = response.get()?;
        if reply.get_dropped() {
            eprintln!("note: entries after seq {after} were evicted from the worker's log");
        }
        let entries = reply.get_entries()?;
        let count = entries.len();
        for entry in entries {
            table.row(vec![
                entry.get_seq().to_string(),
                entry.get_at().to_string(),
                rpc::text(entry.get_unit()?)?,
                entry.get_priority().to_string(),
                rpc::text(entry.get_message()?)?,
            ]);
        }
        let next = reply.get_next();
        if count == 0 || next == after {
            break;
        }
        after = next;
    }
    table.print(json)
}

/// Mints an HS256 JWT for `vm` (the proxy's `vm_id` claim), then runs curl
/// against `https://<vm>.<base_domain>` through the proxy.
fn curl(args: &CurlArgs) -> Result<(), Error> {
    let text = std::fs::read_to_string(&args.config)
        .map_err(|err| Error::Input(format!("{}: {err}", args.config.display())))?;
    let config: WorkerConfig = toml::from_str(&text)
        .map_err(|err| Error::Input(format!("{}: {err}", args.config.display())))?;
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|err| Error::Input(format!("clock: {err}")))?
        .as_secs()
        + 900;
    let claims = Claims {
        vm_id: &args.vm,
        exp,
    };
    let token = jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(config.proxy.jwt_hs256_secret.as_bytes()),
    )?;

    let host = format!(
        "{}.{}",
        args.vm,
        config.proxy.base_domain.trim_end_matches('.')
    );
    let port = args.proxy.port();
    let url = format!("https://{host}:{port}{}", args.path);
    let status = Command::new("curl")
        .args(["-sS", "-k"])
        .args(["--resolve", &format!("{host}:{port}:{}", args.proxy.ip())])
        .args(["-H", &format!("Authorization: Bearer {token}")])
        .args(&args.extra)
        .arg(&url)
        .status()
        .map_err(|source| Error::Spawn {
            program: "curl",
            source,
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Curl(format!("exited with {status} for {url}")))
    }
}
