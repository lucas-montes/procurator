# Procurator — Nix-Native VM Orchestrator

A GitOps-driven VM orchestrator. Think Kubernetes, but replacing containers and YAML with **Nix closures** and **cloud-hypervisor VMs**. Git commits produce immutable VM images via Nix; the system continuously reconciles running VMs to match.

**Core invariant:** The cluster converges to a set of Nix derivations produced from a Git commit, evaluated outside the cluster, scheduled deterministically, and executed immutably. No `apply` command — Git is the only write interface.

## Architecture

```mermaid
flowchart LR
    user([git push]) --> repohub[Repohub<br/>git server + web UI]
    repohub -- post-receive hook<br/>POST /api/runs --> ci[CI service<br/>flake checks]
    ci -- nix copy --> cache[(Cache<br/>Nix binary cache)]
    ci -- procuratorDeployment<br/>on deploy branch --> cp[Control plane<br/>desired state]
    worker[Worker<br/>cloud-hypervisor VMs] -- poll assignments,<br/>heartbeat (Cap'n Proto) --> cp
    worker -- substitute --> cache
    console[Console<br/>read-only UI] -. reads JSON logs .-> ci & cp & worker
```

## GitOps flow

1. `git push` to repohub; its post-receive hook queues a CI run.
2. The CI evaluates the flake's `checks` (and `procuratorDeployment` on the deploy branch) with `restrict-eval`, builds what is not cached, and pushes results to the cache. Config: the repo's `procurator.nix`.
3. A passing run on the deploy branch hands the deployment (VMs pinned to workers) to the control plane.
4. Workers poll the control plane for their assignments, substitute missing store paths from the cache, and boot cloud-hypervisor VMs.

The CI, repohub, the cache and the control plane can run as separate services or in one process: the root `procurator` crate (`src/`, NixOS `services.procurator.monolith`).

## Components

### Rust crates (workspace)

| Crate | Role | README |
|-------|------|--------|
| [`worker`](worker/README.md) | Runs cloud-hypervisor VMs on a host; pulls assignments; HTTPS proxy to VMs | VM lifecycle, proxy |
| [`control_plane`](control_plane/README.md) | Stores desired state; workers pull their assignments | `Master` RPC |
| [`ci_service`](ci_service/README.md) | Runs flake checks per push, logs, pushes to the cache, deploys | `procurator.nix` |
| [`repohub`](repohub/README.md) | Git server, web UI, users, tokens, repo visibility | Axum + SQLite |
| [`cache`](cache/README.md) | Nix binary cache: named public/private caches, token auth | Serves NARs |
| [`console`](console/README.md) | Read-only web UI built from the services' JSON logs | Map, machines, VMs |
| [`cli`](cli/README.md) | User CLI (`pcr`) + RPC test binaries | vcs, stack, init |
| [`commands`](commands/README.md) | Cap'n Proto RPC schema definitions | Shared wire format |
| [`repo_outils`](repo_outils/README.md) | Git & Nix utility library | Shared plumbing |
| [`autonix`](autonix/README.md) | Scans repos, auto-generates Nix flakes | Onboarding automation |
| root `procurator` (`src/`) | The monolith: CI + repohub + cache (+ control plane) in one process | — |

### Nix and examples

| Directory | Role | README |
|-----------|------|--------|
| [`nix/`](nix/README.md) | Procurator's Nix: lib (`mkVm`, `deployment`), NixOS modules, tests | VM lib, modules |
| [`examples/`](examples/README.md) | Self-contained example projects (code + all their Nix + `procurator.nix`) | each example's README |
| [`example/`](example/README.md) | Build, push to and pull from the cache | cache walkthrough |

## Tech Stack

- **Language:** Rust (edition 2024), Tokio async runtime
- **RPC:** Cap'n Proto (zero-copy, capability-based)
- **Hypervisor:** Cloud Hypervisor (one process per VM, REST API over unix socket)
- **Package/Image:** Nix (flakes, closures, binary cache, content-addressed store)
- **Persistence:** SQLite (repohub, ci_service, cache index), in-memory (control plane)

## Development

```sh
cargo build                     # Build all workspace members
cargo test --workspace          # Run all tests
nix flake check                 # Nix eval tests (and VM tests with KVM)
```

## Trying it

Start with [`examples/`](examples/README.md): `hello-python` for the build → check → deploy loop, `python-workload` for the worker.

### The worker

```sh
# terminal 1: start the worker (sudo for TAP devices; generates dev TLS)
nix run .#worker

# terminal 2: build VM artifacts into ./result, then call the worker's RPCs
nix build ./examples/python-workload#artifacts
nix run .#worker-test -- read
nix run .#worker-test -- list
nix run .#worker-test -- create
nix run .#worker-test -- delete --id <vm-id>
```

`worker-test` defaults to `--addr 0.0.0.0:8080` and accepts extra inline flags for `create` (kernel, initramfs, disk, cmdline, cpu, memory, console, serial).

### The worker's subdomain proxy

The worker runs a TLS-terminated HTTPS reverse proxy so browser/SDK clients can reach OpenCode servers inside VMs. Requests go to `https://<vm-id>.worker.local:8443/<path>` and the proxy routes them by the VM id in the `Host` header.

```sh
# with the worker running: mint a JWT for a VM and curl through the proxy
nix run .#worker-curl -- <vm-id> /doc
nix run .#worker-curl -- <vm-id> /session -X POST -H 'content-type: application/json' -d '{}'
nix run .#worker-curl -- <vm-id> /event -N   # SSE streaming

nix run .#worker-token -- <vm-id>            # just print a JWT
nix run .#worker-bootstrap-url -- <vm-id>    # the bootstrap URL for a VM
```

With no VM, the proxy logs `auth_result = "route_not_found"` for the id: routing works, there is just nothing to route to.

## Project Status

| Component | Status |
|-----------|--------|
| Worker | Working: VM lifecycle, pull reconcile + heartbeat, proxy, store-path substitution |
| Nix VM lib | Working: `mkVm` (root disk or store image, volumes, runner), `deployment` (format 1) |
| CI service | Working: checks, logs, cache reuse, remote builders, deploy; VM isolation pending |
| Cache | Working: named public/private caches, token auth |
| Repohub | Working: git server, UI, API tokens, visibility |
| Control plane | Working for pinned VMs: generations, pull assignments; in-memory only, no placement |
| Console | Working: read-only, from logs |
| Monolith | Packaged (`services.procurator.monolith`); not yet booted end to end |
| System model (`mkSystem`) | Experimental (`examples/shop`) |
| CLI | Partial: vcs, stack, `init`; agent commands are stubs |
