//! Repohub - Git Repository Management Platform
//!
//! A platform for managing projects and their associated repositories.
//!
//! ## Architecture
//!
//! - **Users**: Can create and own multiple projects
//! - **Projects**: Collections of repositories (like an organization)
//! - **Repositories**: Individual Git repositories within a project
//! - **Collaboration**: Multiple users can collaborate on projects
//!
//! ## Administration
//!
//! `repohub --config <path> token create <user> <label>` prints a new API
//! token once (CI and other clients present it as a bearer token).
//! `repohub --config <path> repo visibility <owner> <repo> <public|private>`
//! sets who may read a repository. Both exit without serving.

use std::path::PathBuf;

use axum::Router;
use tracing::info;

use repohub::config::Config;
use repohub::domain::Visibility;
use repohub::{AccessService, Database};

const USAGE: &str = "usage: repohub --config <path.toml> [token create <user> <label> | repo visibility <owner> <repo> <public|private>]";

/// What the process was asked to do.
enum Command {
    /// Serve the web UI and API.
    Serve,
    /// Mint an API token for a user.
    CreateToken { user: String, label: String },
    /// Set who may read a repository.
    SetVisibility {
        owner: String,
        repo: String,
        visibility: Visibility,
    },
}

/// Parse the command line. Why: usage errors are distinct from config
/// errors; both are reported without a panic.
fn parse_args() -> Result<(PathBuf, Command), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut rest = args.as_slice();
    match rest {
        [flag, path, tail @ ..] if flag == "--config" => {
            rest = tail;
            let command = match rest {
                [] => Command::Serve,
                [token, create, user, label] if token == "token" && create == "create" => {
                    Command::CreateToken {
                        user: user.clone(),
                        label: label.clone(),
                    }
                }
                [repo, visibility, owner, name, level]
                    if repo == "repo" && visibility == "visibility" =>
                {
                    let visibility = Visibility::parse(level)
                        .ok_or_else(|| format!("{USAGE} (visibility is public or private)"))?;
                    Command::SetVisibility {
                        owner: owner.clone(),
                        repo: name.clone(),
                        visibility,
                    }
                }
                _ => return Err(String::from(USAGE)),
            };
            Ok((PathBuf::from(path), command))
        }
        _ => Err(String::from(USAGE)),
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let (path, command) = match parse_args() {
        Err(usage) => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
        Ok(parsed) => parsed,
    };
    // Fail-fast: unreadable, unparsable, or invalid bind/paths exits here.
    let config = Config::from_file(&path)?;

    let db = Database::new(config.database_url()).await?;
    match command {
        Command::Serve => serve(config, &path, db).await,
        Command::CreateToken { user, label } => {
            let token = AccessService::new(db).create_token(&user, &label).await?;
            eprintln!("token for {user} ({label}); store it now, it is not shown again:");
            println!("{token}");
            Ok(())
        }
        Command::SetVisibility {
            owner,
            repo,
            visibility,
        } => {
            AccessService::new(db)
                .set_visibility(&owner, &repo, visibility)
                .await?;
            eprintln!("{owner}/{repo} is now {}", visibility.as_str());
            Ok(())
        }
    }
}

/// Serve the web UI and API until the process ends.
async fn serve(
    config: Config,
    path: &std::path::Path,
    db: Database,
) -> Result<(), Box<dyn std::error::Error>> {
    info!(
        database = config.database_url(),
        bind_address = config.bind_address(),
        repos_path = config.repos_base_path(),
        path = %path.display(),
        "Starting Repohub service"
    );

    let db_for_delivery = db.clone();
    let github_state = repohub::GithubAppState::new(db.clone(), &config);
    let gerrit_state = repohub::GerritAppState::new(db);

    let github_app = repohub::github_routes().with_state(github_state);
    let gerrit_app =
        Router::new().nest("/gerrit", repohub::gerrit_routes().with_state(gerrit_state));
    let app = github_app
        .merge(gerrit_app)
        .merge(
            repohub::delivery_routes().with_state(std::sync::Arc::new(delivery_state(
                &config,
                db_for_delivery,
            )?)),
        );

    info!("Listening on {}", config.bind_address());
    let listener = tokio::net::TcpListener::bind(&config.bind_address()).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

/// The delivery pages' sources when repohub runs on its own: the CI and the
/// cache over HTTP, the cluster over Cap'n Proto.
fn delivery_state(
    config: &Config,
    db: Database,
) -> Result<repohub::DeliveryState<repohub::HttpCi, repohub::HttpCache>, std::io::Error> {
    let mut state =
        repohub::DeliveryState::new(db, config.repos_base_path()).with_insights(config.insights());
    if let Some(url) = config.ci_url() {
        state = state.with_ci(repohub::HttpCi::new(url));
    }
    if let Some((url, token)) = config.cache() {
        state = state.with_cache(repohub::HttpCache::new(url, token.to_owned()));
    }
    if let Some(addr) = config.control_plane_addr() {
        state = state.with_cluster(repohub::ClusterClient::spawn(
            addr,
            config.worker_addrs().to_vec(),
        )?);
    }
    Ok(state)
}
