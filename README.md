# Procurator — Nix-Native VM Orchestrator

A GitOps-driven VM orchestrator. Think Kubernetes, but replacing containers and YAML with **Nix closures** and **cloud-hypervisor VMs**. Git commits produce immutable VM images via Nix; the system continuously reconciles running VMs to match.

**Core invariant:** The cluster converges to a set of Nix derivations produced from a Git commit, evaluated outside the cluster, scheduled deterministically, and executed immutably.


## Architecture

```mermaid
flowchart LR
    user([git push]) --> repohub[Repohub<br/>git server + web UI]
    repohub -- post-receive hook<br/>POST /api/runs --> ci[CI service<br/>flake checks]
    ci -- nix copy --> cache[(Cache<br/>Nix binary cache)]
    ci -- procuratorDeployment<br/>on deploy branch --> cp[Control plane<br/>desired state]
    worker[Worker<br/>cloud-hypervisor VMs] -- register, heartbeat<br/>(Cap'n Proto; the control plane<br/>calls back on that connection) --> cp
    worker -- substitute --> cache
    console[Console<br/>read-only UI] -. reads JSON logs .-> ci & cp & worker
```

## GitOps flow

1. `git push` to repohub; its post-receive hook queues a CI run.
2. The CI evaluates the flake's `checks` (and `procuratorDeployment` on the deploy branch) with `nix-eval-jobs`, builds what is not cached, and pushes results to the cache. Per-repo settings come from the repo's `procurator.nix`.
3. A passing run on the deploy branch hands the deployment (VMs pinned to workers) to the control plane.
4. Workers register with the control plane and send heartbeats; the control plane calls back on that connection to pull metrics and will send commands (reconciler pending: nothing deploys to workers yet). Workers substitute missing store paths from the cache and boot cloud-hypervisor VMs.

The CI, repohub, the cache and the control plane can run as separate services or in one process: the root `procurator` crate (`src/`), which runs CI, repohub and the cache, and the control plane when its config is given.

## Components

### Rust crates (workspace)

| Crate | Role | Details |
|-------|------|---------|
| [`worker`](worker/README.md) | Runs cloud-hypervisor VMs on a host; registers with the control plane and heartbeats; HTTPS proxy to VMs | [README](worker/README.md) |
| [`control_plane`](control_plane/README.md) | Stores desired state; keeps each worker's session and pulls its metrics | [README](control_plane/README.md) |
| [`ci_service`](ci_service/README.md) | Runs flake checks per push, stores logs, pushes to the cache, deploys | [README](ci_service/README.md) |
| [`repohub`](repohub/README.md) | Git server, web UI, users, tokens, repo visibility | [README](repohub/README.md) |
| [`cache`](cache/README.md) | Nix binary cache: named public/private caches, token auth | [README](cache/README.md) |
| [`console`](console/README.md) | Read-only web UI built from the services' JSON logs | [README](console/README.md) |
| [`cli`](cli/README.md) | User CLI (`pcr`) and the worker test binary (`pcr-worker-test`) | [README](cli/README.md) |
| [`commands`](commands/README.md) | Cap'n Proto RPC schema definitions | [README](commands/README.md) |
| [`repo_outils`](repo_outils/README.md) | Git & Nix utility library | [README](repo_outils/README.md) |
| [`autonix`](autonix/README.md) | Scans repos, auto-generates Nix flakes | [README](autonix/README.md) |
| [`ui`](ui/Cargo.toml) | Shared stylesheet (design system "Ledger") for the console and repohub | — |
| root `procurator` (`src/`) | The monolith: CI + repohub + cache (+ control plane) in one process | — |

### Nix and examples

| Directory | Role | Details |
|-----------|------|---------|
| [`nix/`](nix/README.md) | Procurator's Nix: crane packages, NixOS modules, VM lib | [README](nix/README.md) |
| [`examples/`](examples/README.md) | Self-contained example projects (code, their own flake, `procurator.nix`) | [README](examples/README.md) |

## Tech Stack

- **Language:** Rust (edition 2024), Tokio async runtime
- **RPC:** Cap'n Proto (zero-copy, capability-based)
- **Hypervisor:** Cloud Hypervisor (one process per VM, REST API over unix socket)
- **Package/Image:** Nix (flakes, closures, binary cache, content-addressed store); Rust builds with crane
- **Persistence:** SQLite (repohub, ci_service, cache index), in-memory (control plane)

## Using the NixOS modules

The root flake exports `nixosModules.default`, which imports the role modules in `nix/modules/` (`services.procurator.worker`, `control-plane`, `console`, `cache`) and sets each service's package to the crane build:

```nix
# flake inputs: procurator.url = "github:lucas-montes/procurator";
nixosSystem {
  modules = [ inputs.procurator.nixosModules.default ./procurator.nix ];
}
```

Each module has `enable`, `package` and `settings`; `settings` is the service's TOML config, written over the module's defaults.

## Development

```sh
nix develop                     # Rust toolchain, capnproto, cloud-hypervisor
cargo build --workspace         # Build all workspace members
cargo test --workspace          # Run all tests
cargo clippy --workspace        # Lints are deny-level (clippy all + pedantic)
```

Running the services by hand is described in [`context/dev/local-dev.md`](context/dev/local-dev.md).

### The monolith

`cargo run` starts CI, repohub and the cache in one process. It takes one flag, `--config <path>`, pointing at a TOML file with the paths of the services' own configs:

```toml
ci = "ci.toml"
repohub = "repohub.toml"
cache = "cache/example.toml"
# control_plane = "control-plane.toml"   # optional: without it, deploys go to deploy.url
```

The cache's example config is [`cache/example.toml`](cache/example.toml); run it on its own with `cargo run -p cache -- --config ./cache/example.toml`. Each service's own README lists its config keys.

## Project Status

| Component | Status |
|-----------|--------|
| Worker | Working: VM lifecycle, register + heartbeat, proxy, store-path substitution; commands from the control plane pending |
| Nix packages and modules | Working: crane builds per workspace member; `worker`, `control-plane`, `console`, `cache` modules. CI, repohub and the VM image builder are not imported yet |
| Nix VM lib | Being rebuilt: the old `mkVm` was removed; VM image builder pending |
| CI service | Working: checks, logs, cache reuse, remote builders, deploy; VM isolation pending |
| Cache | Working: named public/private caches, token auth |
| Repohub | Working: git server, UI, API tokens, visibility |
| Control plane | Partial: generations, worker sessions, metrics pulled on heartbeat; no delivery to workers yet (reconciler pending), in-memory only, no placement |
| Console | Working: read-only, built from logs |
| Monolith | Runs CI, repohub and cache from one config; end-to-end boot not yet verified |
| System model | Spec only ([`context/specs/system-model.md`](context/specs/system-model.md)); no Nix library yet |
| CLI | Partial: vcs, stack, `init`; agent commands are stubs |
| Manual test CLI (`pcr-test`) | Working: `worker` and `cp` subcommands ([`devtools/README.md`](devtools/README.md)) |
