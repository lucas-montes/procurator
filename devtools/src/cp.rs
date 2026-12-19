//! `pcr-test cp …`: the control plane over its Cap'n Proto `Master`. The
//! control plane owns the VMs; these commands change what it wants.

use std::{io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, process::Command};

use commands::{
    ch_capnp::vm_config,
    common_capnp::result,
    history_capnp,
    master_capnp::{self, master},
};

use crate::{error::Error, output::Table, rpc};

#[derive(Debug, clap::Subcommand)]
pub enum CpCommand {
    /// Cluster status: each scope's generation, convergence, workers and VMs.
    Status,
    /// Push a deployment file's closure to the cache, then publish it as
    /// its scope's next generation.
    Publish(PublishArgs),
    /// Published generations, newest first (needs `[metrics]`).
    Generations {
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Cluster events since a unix time, oldest first (needs `[metrics]`).
    Events {
        #[arg(long, default_value_t = 0)]
        since: i64,
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
    /// Mint a write token for the cache and write it to a netrc file.
    CacheToken(CacheTokenArgs),
}

#[derive(Debug, clap::Args)]
pub struct PublishArgs {
    /// The deployment file's store path (schema 3), e.g. the output of
    /// `nix build .#procuratorDeployment`.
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
        CpCommand::Generations { limit } => generations(client, limit, json).await,
        CpCommand::Events { since, limit } => events(client, since, limit, json).await,
        CpCommand::CacheToken(args) => cache_token(&args),
    }
}

async fn status(client: master::Client<vm_config::Owned>, json: bool) -> Result<(), Error> {
    let response = client.get_cluster_status_request().send().promise.await?;
    let status = response.get()?.get_status()?;
    println!("convergence={}%", status.get_convergence_percent());
    let mut deployments = Table::new(&[
        "project",
        "environment",
        "generation",
        "revision",
        "vms",
        "path",
    ]);
    for deployment in status.get_deployments()? {
        deployments.row(vec![
            rpc::text(deployment.get_project()?)?,
            rpc::text(deployment.get_environment()?)?,
            deployment.get_generation().to_string(),
            rpc::text(deployment.get_revision()?)?,
            deployment.get_vms().to_string(),
            rpc::text(deployment.get_store_path()?)?,
        ]);
    }
    deployments.print(json)?;
    let mut workers = Table::new(&[
        "id",
        "healthy",
        "running_vms",
        "up_to_date",
        "cpus",
        "cpu_busy",
        "load1",
        "mem_available",
        "disk_used",
        "disk_total",
        "uptime_s",
    ]);
    for worker in status.get_workers()? {
        let host = worker.get_metrics()?;
        workers.row(vec![
            rpc::text(worker.get_id()?)?,
            worker.get_healthy().to_string(),
            worker.get_running_vms().to_string(),
            worker.get_up_to_date().to_string(),
            host.get_cpus().to_string(),
            format!("{:.2}", host.get_cpu_busy()),
            format!("{:.2}", host.get_load1()),
            host.get_mem_available().to_string(),
            host.get_disk_usage().to_string(),
            host.get_disk_total().to_string(),
            host.get_uptime().to_string(),
        ]);
    }
    workers.print(json)?;
    let mut vms = Table::new(&[
        "id", "worker", "status", "ip", "uptime_s", "cpu_ms", "rss", "drifted",
    ]);
    for vm in status.get_vms()? {
        let metrics = vm.get_metrics()?;
        vms.row(vec![
            rpc::text(vm.get_id()?)?,
            rpc::text(vm.get_worker_id()?)?,
            rpc::text(vm.get_status()?)?,
            rpc::text(vm.get_ip()?)?,
            vm.get_uptime().to_string(),
            metrics.get_cpu_ms().to_string(),
            metrics.get_memory_usage().to_string(),
            vm.get_drifted().to_string(),
        ]);
    }
    vms.print(json)?;
    crate::measured::print(status.get_vms()?, json)
}

async fn publish(client: master::Client<vm_config::Owned>, args: PublishArgs) -> Result<(), Error> {
    // The control plane realises the file from the cache, and workers
    // substitute what it names from there, so its closure goes there first.
    let status = Command::new("nix")
        .args(["copy", "--to", &args.cache, "--option", "netrc-file"])
        .arg(&args.netrc)
        .arg(&args.path)
        .status()?;
    if !status.success() {
        return Err(Error::Input(format!("nix copy to {} failed", args.cache)));
    }
    let mut request = client.publish_request();
    request.get().set_store_path(&args.path);
    let response = request.send().promise.await?;
    let published = decode_result::<master_capnp::published::Owned>(response.get()?.get_result()?)?;
    let (project, environment) = (
        rpc::text(published.get_project()?)?,
        rpc::text(published.get_environment()?)?,
    );
    if published.get_changed() {
        println!(
            "published {project}/{environment} generation {}",
            published.get_generation()
        );
    } else {
        println!(
            "{project}/{environment} generation {} is already this file",
            published.get_generation()
        );
    }
    Ok(())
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
        .output()?;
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
