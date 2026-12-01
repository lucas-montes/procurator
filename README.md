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

### The monolith with `cargo run`

```nu
nix develop -c cargo run -- --config dev/procurator.toml
```

`nix develop` puts `nix-eval-jobs` on `PATH`; the CI needs it to evaluate checks. One process starts four services, each on the address its own file in `dev/` names:

| Service | Address | What it does |
|---|---|---|
| repohub | http://127.0.0.1:8083 | Web UI and JSON API for users, projects and repos. Creating a repo runs `git init --bare` in `/tmp/procurator-dev/git/<user>/<repo>.git`. Owns API tokens and repo visibility. |
| CI | http://127.0.0.1:8082 | `POST /api/runs` queues a run. The CI clones the commit, evaluates `checks` with `nix-eval-jobs`, builds them, then pushes the outputs to the cache. Run reads ask repohub who may see the repo. |
| cache | http://127.0.0.1:8081/public | A Nix binary cache (`public`: anyone reads, a write token uploads), signed with the dev key in `cache/`. Admin token: `dev-admin-token`. |
| control plane | 127.0.0.1:7001 | Cap'n Proto, not HTTP; you can't curl it. Workers poll it for desired state. A passing run of a flake with `procuratorDeployment` publishes the next generation here. For a worker (`dev/worker.json`, as root) and the console (`dev/console.toml`) next to it, follow [hello-python's "The whole loop on your machine"](examples/hello-python/README.md#the-whole-loop-on-your-machine). |

There's no git server and no hook locally. You push to the bare repo by path and queue the run yourself, which is the request the hook would send. State lives in `/tmp/procurator-dev`, `/tmp/procurator-dev-ci.db`, `/tmp/procurator-dev-repohub.db` and `/tmp/procurator-dev-ci.netrc`; delete them to start over.

Test every endpoint from a second [nushell](https://www.nushell.sh) at the repo root:

```nu
let repohub = "http://127.0.0.1:8083"
let ci = "http://127.0.0.1:8082"
let cache = "http://127.0.0.1:8081"
let admin = "Authorization: Bearer dev-admin-token"
let json = "Content-Type: application/json"

# --- cache: probes (no auth), the Nix endpoints, admin endpoints
curl -s $"($cache)/healthz"                          # ok
curl -s $"($cache)/readyz"                           # ok
curl -s $"($cache)/public/nix-cache-info"            # StoreDir, Priority
curl -s -H $admin $"($cache)/metrics"                # Prometheus text; 401 without the token
# Mint a write token for the CI. The CI reads the netrc when it pushes, so no restart is needed.
let minted = (curl -s -X POST -H $admin -H $json $"($cache)/_api/v1/tokens" -d '{"name":"ci","grants":[{"cache":"public","permission":"write"}]}' | from json)
$"machine 127.0.0.1 password ($minted.token)\n" | save -f /tmp/procurator-dev-ci.netrc
curl -s -H $admin $"($cache)/_api/v1/tokens" | from json | get tokens

# --- repohub: create user dev, project hello, repo hello (JSON API)
curl -s -H $json $"($repohub)/users" -d '{"username":"dev"}'                  # {"id":1}
curl -s -H $json $"($repohub)/dev/projects" -d '{"name":"hello"}'
curl -s -H $json $"($repohub)/dev/hello/repositories" -d '{"name":"hello"}'
# Repos start private. Make this one public so anonymous reads work; or mint a token: `token create dev laptop`.
cargo run -q -p repohub -- --config dev/repohub.toml repo visibility dev hello public
# HTML pages (open them in a browser too)
for p in ["/" "/dev" "/dev/hello" "/dev/hello/hello" "/dev/hello/hello/flake"
          "/dev/hello/testing" "/dev/hello/configuration" "/dev/hello/agents"
          "/dev/hello/documentation" "/dev/hello/stats" "/dev/hello/milestones"
          "/gerrit/dev/hello/hello/changes" "/gerrit/dev/hello/hello/changes/ui"] {
  print $"(curl -s -o /dev/null -w '%{http_code}' $'($repohub)($p)') ($p)"
}

# --- a flake with one check, pushed to the bare repo
# The nonce keeps the check new. If its output is already in your store, the check reports `cached` and nothing is pushed.
let nonce = (random chars)
let work = (mktemp -d)
cd $work
git init -q -b main
$'{
  outputs = { self }: {
    checks.x86_64-linux.hello = derivation {
      name = "hello-check"; system = "x86_64-linux";
      builder = "/bin/sh"; args = [ "-c" "echo ($nonce) > $out" ];
    };
  };
}' | save flake.nix
git add -A
git -c user.name=dev -c user.email=dev@example.org commit -qm hello
git push -q /tmp/procurator-dev/git/dev/hello.git HEAD:refs/heads/main
let commit = (git rev-parse HEAD | str trim)
cd -

# --- CI: queue the run (what the git hook sends), then read it
curl -s $"($ci)/health"                                                     # OK
let run = (curl -s -H $json $"($ci)/api/runs" -d ({repo: "dev/hello", commit: $commit, ref: "refs/heads/main", pusher: "dev"} | to json) | from json)
sleep 15sec
curl -s $"($ci)/api/runs/($run.id)" | from json                             # status: passed
curl -s $"($ci)/api/repos/dev/hello/runs?limit=5" | from json | get runs    # newest first; page with &before=<id>
curl -s $"($ci)/api/runs/($run.id)/checks" | from json | get checks
curl -s $"($ci)/api/runs/($run.id)/checks/checks.x86_64-linux.hello/log"    # the build log
curl -s $"($ci)/api/runs/($run.id)/log"                                     # ends with "pushed 1 paths to cache public"

# --- cache: the check's output is now in it
let out = (nix-store -q --outputs (curl -s $"($ci)/api/runs/($run.id)/checks" | from json | get checks.0.drv_path) | str trim)
curl -s $"($cache)/public/($out | path basename | split row '-' | first).narinfo"
nix path-info --store $"($cache)/public" $out

# --- cache: revoke the token
let id = (curl -s -H $admin $"($cache)/_api/v1/tokens" | from json | get tokens.0.id)
curl -s -o /dev/null -w "%{http_code}\n" -X DELETE -H $admin $"($cache)/_api/v1/tokens/($id)"   # 204
```

A private repo reads with a repohub token: `curl -s -H $"Authorization: Bearer ($token)" $"($ci)/api/runs/1"`, where `$token` comes from `cargo run -q -p repohub -- --config dev/repohub.toml token create dev laptop`. Without one, reads answer 403.

### Test everything: the dev cluster

Every service, wired the way a real install is (the NixOS modules in `nix/modules/`), on two QEMU VMs. Needs `/dev/kvm` with nested virtualisation (`cat /sys/module/kvm_*/parameters/nested` → `1`/`Y`); no root.

| VM | Runs |
|---|---|
| `monolith` | git server, the monolith (`procurator`: CI, repohub, cache, embedded control plane), the console |
| `worker1` | the worker (id `worker-1`) with its VM bridge; boots deployed VMs with cloud-hypervisor (nested); fetches them from the monolith's public cache |

The scripted run, the same as CI would do it:

```sh
nix build .#checks.x86_64-linux.nixos-dev-cluster -L
```

It pushes a sample app (`nix/tests/dev-cluster/app.nix`) to the git server, waits for the CI run to pass, for the control plane to publish the deploy, for the worker to boot the VM and answer on port 8000, and for the console to show both machines and the VM.

To play with it:

```sh
nix run .#dev-cluster        # a Python REPL that drives the VMs
>>> start_all()              # boot monolith and worker1
>>> test_script()            # optional: the scripted run above (push, CI, deploy)
>>> monolith.shell_interact()   # a root shell in a VM (Ctrl-D to leave)
```

| What | Where (from your host) |
|---|---|
| Console (machines, VMs, live messages) | http://localhost:18095 |
| Repohub (users, projects, repos) | http://localhost:18083 |
| CI API (`/api/repos/<owner>/<repo>/runs`, `/api/runs/<id>/log`) | http://localhost:18082 |
| Cache (`/public/nix-cache-info`) | http://localhost:18081 |
| Git over SSH (root, password `dev`) | `ssh://root@localhost:2222/var/lib/git-server/<owner>/<repo>.git` |

What to look at after `test_script()`:

- CI: `curl localhost:18082/api/repos/dev/hello/runs`, then the run's `/log` and `/checks`.
- Cache: the deploy's paths, e.g. `curl localhost:18081/public/<hash>.narinfo`.
- Control plane and worker: `monolith.succeed("journalctl -u procurator | grep -i deploy")`, `worker1.succeed("journalctl -u procurator-worker | tail -50")`.
- The deployed VM: `worker1.succeed("curl -s 10.0.0.2:8000")`.
- The console: the map shows `worker-1` with the `hello` VM and the polls and heartbeats between it and the control plane.

Pushing your own project: in the REPL the VMs reach the internet, and the CI allows `github:` inputs. Create a bare repo (`monolith.succeed("git init -q --bare --shared=group /var/lib/git-server/me/app.git && chgrp -R git /var/lib/git-server/me")`), add a `procurator.nix` like `examples/hello-python/procurator.nix` with `ci.cache = "public"`, deploy to worker `worker-1`, and `git push ssh://root@localhost:2222/var/lib/git-server/me/app.git HEAD:main`. A project whose `procurator` input comes from GitHub needs this checkout pushed first (see `examples/hello-python/README.md`).

The VMs keep no state between runs (`--keep-vm-state` keeps their disks).

### Workers in QEMU for the `cargo run` monolith

```nu
nix run .#dev-worker-2
nix run .#dev-worker-3     # optional, in another terminal
```

These VMs are for testing only, not part of Procurator. Each stands in for a remote server, isolated from your machine:
- **Inside each VM:** the worker, its VM bridge and cloud-hypervisor (nested KVM). They don't need root and don't touch your host's network.
- **Its own `/nix/store`:** deployed VMs are substituted from the monolith's cache (`http://10.0.2.2:8081/public`), then cache.nixos.org. So a deploy shows up as cache traffic.
- **Only the network reaches your machine:** the worker polls the control plane at `10.0.2.2:7001`, which is your host as seen from QEMU, as `worker-<n>`. `dev/control-plane.toml` declares `worker-1` to `worker-3`.
- **Sizes:** one line per worker in `devWorkers` (`flake.nix`), each like a different server; a new worker is one more line there, plus its id in `dev/control-plane.toml`, `dev/console*.toml` and `dev/repohub.toml`.

| Worker | Cores | Memory | Disk |
|---|---|---|---|
| `dev-worker-1` | 2 | 4 GiB | 20 GiB |
| `dev-worker-2` | 2 | 3 GiB | 15 GiB |
| `dev-worker-3` | 4 | 6 GiB | 40 GiB |

`worker-1` is usually the worker on your host (`dev/worker.json`, root and `br0`, see below), with the same API and ingress ports as `dev-worker-1`, its no-root stand-in. Run one or the other. The console reads the host's worker-1 and the QEMU worker-2 and worker-3 with `dev/console.toml`, and all three in QEMU with `dev/console-qemu.toml`.

Worker `n` forwards these ports to localhost:

| Port | worker-1 | worker-2 | worker-3 | What |
|---|---|---|---|---|
| 19530+n | 19531 | 19532 | 19533 | its journal, for the console |
| 18000+n | 18001 | 18002 | 18003 | the first deployed VM's port 8000 |
| 18100+n | 18101 | 18102 | 18103 | its app ingress: `curl -H 'Host: api.prod.shop.apps.local' localhost:18101/health` |
| 7100+n | 7101 | 7102 | 7103 | its Cap'n Proto API (VM logs for repohub, `worker_addrs` in `dev/repohub.toml`); loopback only |
| 2222+n | 2223 | 2224 | 2225 | ssh as `root`, password `dev` |

Its state is under `~/.local/state/procurator/`: the disk `dev-worker-<n>.qcow2` and QEMU's scratch directory `dev-worker-<n>/`, which holds the store image rebuilt each boot. The full loop is in [hello-python's "The whole loop on your machine"](examples/hello-python/README.md#the-whole-loop-on-your-machine).

### The worker

```sh
# terminal 1: start the worker (sudo for TAP devices; generates dev TLS)
nix run .#dev-worker-host

# terminal 2: build VM artifacts into ./result, then call the worker's RPCs
nix build ./examples/python-workload#artifacts
nix run .#worker-test -- read
nix run .#worker-test -- list
nix run .#worker-test -- create
nix run .#worker-test -- delete --id <vm-id>
```

`worker-test` defaults to `--addr 127.0.0.1:7101` (the API in `dev/worker.json`) and accepts extra inline flags for `create` (kernel, initramfs, disk, cmdline, cpu, memory, console, serial).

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
