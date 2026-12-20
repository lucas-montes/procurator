//! Procurator console: a read-only web UI that shows the cluster live by
//! following each service's own logs (see `context/specs/log-events.md`).

mod access;
mod atlas;
mod config;
mod http;
mod model;
mod operate;
mod parse;
mod sources;

use std::path::PathBuf;

use tokio::sync::mpsc;

use config::{Config, SourceKind};
use sources::{follow_file, follow_gateway, follow_journalctl};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: console <config.toml> [token <user> [label]]");
        std::process::exit(2);
    };
    let mut config = Config::from_file(&path).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });
    if std::env::args().nth(2).as_deref() == Some("token") {
        create_token(&config).await;
        return;
    }
    let access = match config.take_access() {
        Some(section) => match access::AccessStore::open(section.db()).await {
            Ok(store) => Some((store, section)),
            Err(err) => {
                eprintln!("cannot open the console store: {err}");
                std::process::exit(1);
            }
        },
        None => None,
    };

    let http_addr = config.http_addr();
    let master_addr = config.atlas().master_addr();
    let feed = atlas::spawn(config.atlas().master_addr(), config.atlas().refresh()).unwrap_or_else(
        |err| {
            eprintln!("cannot start the atlas: {err}");
            std::process::exit(1);
        },
    );
    let entries = config.bootstrap_entries();
    let (model, channels) = model::Model::new(config.sources(), config.stale_after_millis());

    let (events_tx, events_rx) = mpsc::channel(4096);
    for (index, source) in config.into_sources().into_iter().enumerate() {
        let tx = events_tx.clone();
        tracing::info!(name = source.name(), kind = %source.kind(), "following source");
        match source.into_kind() {
            SourceKind::File { path } => {
                tokio::spawn(follow_file(index, path, entries, tx));
            }
            SourceKind::JournalGateway { url, unit } => {
                tokio::spawn(follow_gateway(index, url, unit, entries, tx));
            }
            SourceKind::JournalLocal { unit } => {
                tokio::spawn(follow_journalctl(index, unit, entries, tx));
            }
        }
    }
    drop(events_tx);

    tokio::spawn(model.run(events_rx));

    let (atlas, deltas, directory) = feed.into_parts();
    // Commands still need login (`access`); the thread also serves reads
    // (VM logs), which are open without `[access]`.
    let operator = operate::Operator::spawn(master_addr).unwrap_or_else(|err| {
        eprintln!("cannot start the command thread: {err}");
        std::process::exit(1);
    });
    let reads = access::Reads::new(atlas.clone(), operator);
    let gate = match access {
        Some((store, section)) => {
            access::Gate::Login(access::Access::new(store, directory, reads, section))
        }
        None => access::Gate::Open(reads),
    };
    if let Err(err) = http::serve(http_addr, channels, (atlas, deltas), gate).await {
        tracing::error!(%err, "console HTTP server failed");
        std::process::exit(1);
    }
}

/// `console <config> token <user> [label]`: prints a new login token for
/// `user` once; the store keeps only its digest.
async fn create_token(config: &Config) {
    let Some(user) = std::env::args().nth(3) else {
        eprintln!("usage: console <config.toml> token <user> [label]");
        std::process::exit(2);
    };
    let label = std::env::args().nth(4).unwrap_or_default();
    let Some(section) = config.access() else {
        eprintln!("the config has no [access] section");
        std::process::exit(1);
    };
    let store = access::AccessStore::open(section.db())
        .await
        .unwrap_or_else(|err| {
            eprintln!("cannot open the console store: {err}");
            std::process::exit(1);
        });
    match store
        .create_token(&user, &label, chrono::Utc::now().timestamp())
        .await
    {
        Ok(token) => println!("{token}"),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
