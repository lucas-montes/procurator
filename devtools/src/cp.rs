//! `pcr-test cp …`: the control plane over its Cap'n Proto `Master`. The
//! control plane owns the VMs; these commands change what it wants.

use std::{io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, process::Command};

use commands::{ch_capnp::vm_config, common_capnp::result, history_capnp, master_capnp::master};
use serde::Deserialize;

use crate::{
    error::Error,
    output::Table,
    rpc,
    spec::{self, Image, RouteSpec, VmInput},
};

#[derive(Debug, clap::Subcommand)]
pub enum CpCommand {
    /// Cluster status: generation, convergence, workers and VMs.
    Status,
    /// Push each VM's image closure to the cache, then publish a new
    /// generation (active + 1) with the spec file's VMs.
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
    /// The spec file (JSON): `{commit, intent, vms: [{id, worker, image,
    /// cpus?, memory_mib?, routes?}]}`.
    spec: PathBuf,
    /// The cache to push to.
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

/// The spec file `publish` reads.
#[derive(Deserialize)]
struct SpecFile {
    commit: String,
    intent: String,
    vms: Vec<VmEntry>,
}

#[derive(Deserialize)]
struct VmEntry {
    id: String,
    worker: String,
    image: PathBuf,
    #[serde(default = "one")]
    cpus: u32,
    #[serde(default = "one_gib_mib")]
    memory_mib: u64,
    #[serde(default)]
    routes: Vec<RouteSpec>,
}

fn one() -> u32 {
    1
}

fn one_gib_mib() -> u64 {
    1024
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
    println!(
        "generation={} commit={} convergence={}%",
        status.get_active_generation(),
        rpc::text(status.get_active_commit()?)?,
        status.get_convergence_percent(),
    );
    let mut workers = Table::new(&["id", "healthy", "generation", "running_vms", "up_to_date"]);
    for worker in status.get_workers()? {
        workers.row(vec![
            rpc::text(worker.get_id()?)?,
            worker.get_healthy().to_string(),
            worker.get_generation().to_string(),
            worker.get_running_vms().to_string(),
            worker.get_up_to_date().to_string(),
        ]);
    }
    workers.print(json)?;
    let mut vms = Table::new(&["id", "worker", "status", "desired", "observed", "drifted"]);
    for vm in status.get_vms()? {
        vms.row(vec![
            rpc::text(vm.get_id()?)?,
            rpc::text(vm.get_worker_id()?)?,
            rpc::text(vm.get_status()?)?,
            rpc::text(vm.get_desired_hash()?)?,
            rpc::text(vm.get_observed_hash()?)?,
            vm.get_drifted().to_string(),
        ]);
    }
    vms.print(json)
}

async fn publish(client: master::Client<vm_config::Owned>, args: PublishArgs) -> Result<(), Error> {
    let text = std::fs::read_to_string(&args.spec)
        .map_err(|err| Error::Input(format!("{}: {err}", args.spec.display())))?;
    let file: SpecFile = serde_json::from_str(&text)
        .map_err(|err| Error::Input(format!("{}: {err}", args.spec.display())))?;
    let images: Vec<Image> = file
        .vms
        .iter()
        .map(|vm| Image::load(&vm.image))
        .collect::<Result<_, _>>()?;

    // The worker substitutes the boot files from the cache, so they go there first.
    let paths: Vec<&str> = images.iter().flat_map(Image::store_paths).collect();
    // Why: `nix copy` with no paths falls back to the flake in the cwd, so an
    // empty spec (which removes every VM) must skip it.
    if !paths.is_empty() {
        let status = Command::new("nix")
            .args(["copy", "--to", &args.cache, "--option", "netrc-file"])
            .arg(&args.netrc)
            .args(&paths)
            .status()?;
        if !status.success() {
            return Err(Error::Input(format!("nix copy to {} failed", args.cache)));
        }
    }

    let current = client.get_cluster_status_request().send().promise.await?;
    let generation = current.get()?.get_status()?.get_active_generation() + 1;

    let mut request = client.publish_state_request();
    {
        let mut params = request.get();
        params.set_commit(&file.commit);
        params.set_generation(generation);
        params.set_intent_hash(&file.intent);
        let count = u32::try_from(file.vms.len())
            .map_err(|_| Error::Input(String::from("too many VMs")))?;
        let mut wire = params.init_vm_specs(count);
        for (index, (vm, image)) in file.vms.iter().zip(&images).enumerate() {
            let index = u32::try_from(index).unwrap_or(u32::MAX);
            let input = VmInput::new(
                &vm.id,
                &vm.worker,
                image,
                vm.cpus,
                vm.memory_mib * 1024 * 1024,
                &vm.routes,
            );
            spec::fill(wire.reborrow().get(index), &input)?;
        }
    }
    let response = request.send().promise.await?;
    decode_empty(response.get()?.get_result()?)?;
    println!("published generation {generation} ({} VMs)", file.vms.len());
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
    let mut table = Table::new(&["generation", "at", "repo", "run", "commit", "intent"]);
    for item in items {
        table.row(vec![
            item.get_generation().to_string(),
            item.get_at().to_string(),
            rpc::text(item.get_repo()?)?,
            item.get_run().to_string(),
            rpc::text(item.get_commit()?)?,
            rpc::text(item.get_intent()?)?,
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

/// `Result(Empty, Text)`: `Ok` or the server's message.
fn decode_empty(
    result: result::Reader<commands::common_capnp::empty::Owned, capnp::text::Owned>,
) -> Result<(), Error> {
    match result.which().map_err(Error::from)? {
        result::Which::Ok(_) => Ok(()),
        result::Which::Err(text) => Err(Error::Remote(rpc::text(text?)?)),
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
