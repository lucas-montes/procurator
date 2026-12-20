mod applied;
mod ch;
mod config;
mod database;
mod executor;
mod flows;
mod guest;
mod hardware;
mod heartbeat;
mod ingress;
pub mod logging;
mod metrics;
mod msglog;
mod observe;
mod proxy;
mod server;
mod session;
mod spec;
mod vmm;

#[cfg(test)]
mod test_support;

use std::path::Path;
use tokio::sync::mpsc;

use proxy::serve_tls_proxy;
use server::Server;
use tokio::select;
use tokio::task;

use tracing::debug;
use vmm::{Factory, Registry, Supervisor};

//TODO: not a fan of this refactor made by the AI but it works
pub async fn ch_main(path: impl AsRef<Path> + std::fmt::Debug) {
    let mut config: config::Config<ch::Factory> = config::Config::from_file(&path);
    debug!(?config, "Loaded worker configuration");

    let db_path = config.vmm().state_db_path();
    // Why: SQLite creates the file, not its directory; systemd's
    // StateDirectory does that under NixOS, nothing does on a manual run.
    if let Some(state_dir) = db_path.parent()
        && let Err(error) = std::fs::create_dir_all(state_dir)
    {
        tracing::error!(path = %state_dir.display(), %error, "cannot create the state dir");
        std::process::exit(1);
    }
    let db_url = format!("{}{}", "sqlite:", db_path.display());

    tracing::debug!(db_url=%db_url, "Constructed database URL");
    let db: database::Database = database::Database::new(&db_url).await;

    let rpc_listen_addr = config.rpc_listen_addr();
    let health_tick_millis = config.health_tick_millis();
    let master_addr = config.master_addr();
    let heartbeat_interval =
        std::time::Duration::from_millis(config.heartbeat_interval_millis().get());
    let ingress = config.take_ingress();
    let advertise = ingress
        .as_ref()
        .and_then(config::IngressConfig::advertise_addr)
        .map(str::to_owned);
    let observe = observe::Settings::new(config.metrics(), config.health())
        .with_ingress_port(ingress.as_ref().map(|ingress| ingress.listen_addr().port()));
    let secrets = config.take_secrets_file();
    let (proxy, vmm, worker_id) = config.into_owned_parts();
    let applied = applied::Applied::new(vmm.applied_dir());
    let factory = ch::Factory::new(vmm, db.clone());
    if let Err(error) = factory.release_leases().await {
        tracing::error!(%error, "cannot free the IP leases of the last run");
        std::process::exit(1);
    }

    run(
        rpc_listen_addr,
        proxy,
        ingress,
        health_tick_millis,
        heartbeat::HeartbeatConfig::new(
            worker_id,
            master_addr,
            heartbeat_interval,
            observe.metrics().collect_interval(),
        )
        .with_ingress(advertise),
        executor::Setup::new(factory, applied, secrets, observe),
        db,
    )
    .await;
}

async fn run<F>(
    rpc_listen_addr: std::net::SocketAddr,
    proxy_config: config::ProxyConfig,
    ingress: Option<config::IngressConfig>,
    health_tick_millis: std::num::NonZeroU64,
    heartbeat_config: heartbeat::HeartbeatConfig,
    setup: executor::Setup<F>,
    db: database::Database,
) where
    F: Factory,
    F::BackendConfig: Unpin,
{
    let registry: Registry<F, _> = Registry::new(db);
    let (reader_registry, writer_registry) = registry.split();

    let (tx, rx) = mpsc::channel(100);

    let observe = setup.observe();
    let executor = setup.into_executor(reader_registry.clone(), tx);
    let collector = executor.clone();
    let prober = executor.clone();
    let ingress_reach = executor.reach().clone();
    // Calls across workers: only with the cluster's peer secret.
    let (locator, questions) = match ingress
        .as_ref()
        .and_then(config::IngressConfig::peer_secret)
    {
        Some(_) => {
            let (locator, questions) = ingress::Locator::new();
            (Some(locator), Some(questions))
        }
        None => (None, None),
    };
    let master_addr = heartbeat_config.master_addr();
    let server = Server::new(
        reader_registry.clone(),
        executor,
        std::sync::Arc::from(heartbeat_config.worker_id()),
    );
    let supervisor = Supervisor::new(writer_registry, rx);

    let supervisor_task = task::spawn(supervisor.run(health_tick_millis));
    let proxy_task = task::spawn(serve_tls_proxy(proxy_config, reader_registry.clone()));
    let ingress_registry = reader_registry.clone();
    let ingress_task = task::spawn(async move {
        match ingress {
            Some(ingress) => {
                ingress::serve_ingress(ingress, ingress_registry, ingress_reach, locator).await
            }
            None => std::future::pending().await,
        }
    });

    // Expired operator flow filters go even while the worker was down.
    task::spawn(flows::sweep());

    let local_set = task::LocalSet::new();
    let rpc_handle = local_set.spawn_local(server.clone().serve(rpc_listen_addr));
    let collect_handle = local_set.spawn_local(observe::collect(
        collector,
        observe.metrics(),
        observe.ingress_port(),
    ));
    let probe_handle = local_set.spawn_local(observe::probe(prober, observe.health()));
    if let Some(questions) = questions {
        local_set.spawn_local(ingress::serve_locator(master_addr, questions));
    }
    let state_log_handle = local_set.spawn_local(heartbeat::run_state_log_loop(
        heartbeat_config.worker_id().to_owned(),
        heartbeat_config.interval(),
        reader_registry.clone(),
    ));
    let heartbeat_handle = local_set.spawn_local(heartbeat::run_heartbeat_loop(
        heartbeat_config,
        reader_registry,
        server.clone(),
    ));

    select! {
        res = supervisor_task => tracing::error!(?res, "supervisor exited"),
        res = proxy_task      => tracing::error!(?res, "proxy exited"),
        res = ingress_task    => tracing::error!(?res, "ingress exited"),
        res = local_set.run_until(async {
            let _ = tokio::join!(
                rpc_handle,
                heartbeat_handle,
                state_log_handle,
                collect_handle,
                probe_handle
            );
        }) => tracing::error!(?res, "local tasks exited"),
    }
}
