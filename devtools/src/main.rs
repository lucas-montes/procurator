//! `pcr-test`: manual tests for workers and the control plane.
//!
//! `pcr-test worker …` talks to one worker directly; `pcr-test cp …` talks to
//! the control plane. The scenario is in `devtools/README.md`.

mod cp;
mod error;
mod measured;
mod output;
mod rpc;
mod worker;

use std::{net::SocketAddr, process::ExitCode};

use clap::{Args, Parser, Subcommand};
use commands::{ch_capnp::vm_config, master_capnp::master, worker_capnp};
use tokio::task::LocalSet;

use crate::error::{Error, Peer};

#[derive(Debug, Parser)]
#[command(
    name = "pcr-test",
    version,
    about = "Manual tests for workers and the control plane"
)]
struct Cli {
    /// Print tables as JSON.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    group: Group,
}

#[derive(Debug, Subcommand)]
enum Group {
    /// Test one worker directly (its Cap'n Proto `Worker`).
    Worker(WorkerArgs),
    /// Test the control plane (its Cap'n Proto `Master`).
    Cp(CpArgs),
}

#[derive(Debug, Args)]
struct WorkerArgs {
    /// The worker's Cap'n Proto address.
    #[arg(
        long,
        env = "PCR_WORKER_ADDR",
        default_value = "127.0.0.1:7100",
        global = false
    )]
    addr: SocketAddr,

    #[command(subcommand)]
    command: worker::WorkerCommand,
}

#[derive(Debug, Args)]
struct CpArgs {
    /// The control plane's Cap'n Proto address.
    #[arg(
        long,
        env = "PCR_CP_ADDR",
        default_value = "127.0.0.1:7001",
        global = false
    )]
    addr: SocketAddr,

    #[command(subcommand)]
    command: cp::CpCommand,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    // Why: Rust ignores SIGPIPE, so `pcr-test … | head` panics on the broken
    // pipe. Restoring the default makes the process exit quietly instead.
    // SAFETY: setting a signal disposition at startup, before any threads run.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    let local = LocalSet::new();
    match local.run_until(run(cli)).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // The command as typed, then the error, one cause per line.
            let command: Vec<String> = std::env::args().skip(1).collect();
            eprintln!("pcr-test {} failed:", command.join(" "));
            for line in err.to_string().lines() {
                eprintln!("  {line}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Error> {
    let json = cli.json;
    match cli.group {
        Group::Worker(args) => {
            let client = rpc::connect::<worker_capnp::worker::Client<vm_config::Owned>>(
                Peer::Worker,
                args.addr,
            )
            .await?;
            worker::run(client, args.command, json).await
        }
        Group::Cp(args) => {
            let client =
                rpc::connect::<master::Client<vm_config::Owned>>(Peer::ControlPlane, args.addr)
                    .await?;
            cp::run(client, args.command, json).await
        }
    }
}
