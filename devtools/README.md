# pcr-test

Manual test CLI for the platform. Run from the repo root:

```sh
cargo run -p devtools -- [--json] <worker|cp> <command> [args]
```

- `worker …` talks to one worker directly. Default `127.0.0.1:7100`; `worker --addr <addr>` or env `PCR_WORKER_ADDR`.
- `cp …` talks to the control plane. Default `127.0.0.1:7001`; `cp --addr <addr>` or env `PCR_CP_ADDR`.
- Output is a table per section, titled, with bytes, durations and shares in human units and states coloured (off when piped or with `NO_COLOR`). Some columns (packets, peaks, revisions, …) are only in JSON.
- `--json` (before the group) prints the raw values, numbers as numbers: an array of rows for a one-table command, an object keyed by section (and headline values such as `convergence_percent`) for `cp status`, `worker list`, `cp topology`, `cp directory`, `cp hardware`, `cp devices`.
- Errors go to stderr with exit status 1, under the command that failed: what went wrong, where (address, file, field), and what to try. `cp plan`, `cp publish` and `worker apply` check the deployment file here first, so a refused file says why whatever control plane runs, and `publish` copies nothing. `--help` on any command lists its options.

## Setup

- Host services (control plane, cache, console, worker-1 as the `procurator-worker` unit) come from `~/.dotfiles/services/procurator.nix`.
- worker-2 runs in QEMU: `nix run .#worker`.
- Deployment files are schema 3 JSON from `procurator.lib.<system>.deployment`; the walk-through app is [`examples/python-server`](../examples/python-server), whose flake outputs `procuratorDeployment`.

## Flow

Not yet run end to end with schema 3: the verified run is R01 of `context/plans/deploy-and-atlas.md`, recorded in `examples/python-server/README.md`.

```sh
# 1. Platform is up
cargo run -p devtools -- cp status
cargo run -p devtools -- worker read

# 2. Netrc for publishing (writes ~/.config/nix/netrc, mode 0600)
cargo run -p devtools -- cp cache-token dev-me

# 3. What publishing would do, then publish (builds the flake ref, copies its
#    closure to the cache, publishes the store path)
cargo run -p devtools -- cp plan ./examples/python-server#procuratorDeployment
cargo run -p devtools -- cp publish ./examples/python-server#procuratorDeployment --netrc ~/.config/nix/netrc
cargo run -p devtools -- cp status          # wait until "convergence 100%"

# 4. History of the scope
cargo run -p devtools -- cp generations python-server dev
cargo run -p devtools -- cp diff python-server dev 1 2
cargo run -p devtools -- cp deployment python-server dev 1
cargo run -p devtools -- cp label <store path of a service package>
cargo run -p devtools -- cp directory
cargo run -p devtools -- cp topology
cargo run -p devtools -- cp rollback python-server dev 1

# 5. The worker runs it
cargo run -p devtools -- worker list
cargo run -p devtools -- worker logs hello.dev.python-server --service hello
cargo run -p devtools -- cp events
```

## Worker commands

| Command | Does |
|---|---|
| `read` | Id, health, generation, VM count |
| `list` | VMs: id, worker, status, IP, uptime, drifted, health, requests; then, from the worker's newest sample, each service (unit state, health and time to first pass, CPU, memory, IO, IP traffic, restarts, result, exit status, OOM kills, app metrics size) and each VM's TAP counters and startup timings |
| `apply <deployment.json> --worker <id> [--vm <vm>.<env>.<project>]` | Send the worker each `createVm` the deployment file (`lib.deployment`) places on it, through `execute`; prints `created <key>` or the worker's error |
| `delete <vm>.<env>.<project>` | `execute(deleteVm)`; its volumes are kept |
| `pause <id>` · `resume <id>` | Act on one VM |
| `logs <id> [--after <seq>] [--limit 500] [--service <name>]` | The VM's journal, oldest first; `--service` keeps only its unit's lines. `--limit` is the page size: the command reads every page |
| `curl <vm> <path> --config <worker.toml> [--proxy 127.0.0.1:8443] -- <curl args>` | GET through the worker's TLS proxy; mints the JWT from the config |

```sh
cargo run -p devtools -- worker --addr 127.0.0.1:7102 read      # worker-2
cargo run -p devtools -- worker apply ./deployment.json --worker worker-1
cargo run -p devtools -- worker delete web.dev.shop
```

`curl` reads the worker's config from the unit's `ExecStart`:

```sh
CFG="$(systemctl show procurator-worker -p ExecStart --value | grep -o '/nix/store/[^ ;]*procurator-worker.toml' | head -1)"
cargo run -p devtools -- worker curl <vm-id> / --config "$CFG" -- -sS -w '%{http_code}\n'
```

## Control plane commands

| Command | Does |
|---|---|
| `status` | Convergence; each scope's generation; workers with CPUs, CPU busy, load, memory, disk and uptime; VMs with IP, uptime, CPU and RSS; then the services (with the generation and revision their package came from) and the TAP and startup tables, from each worker's last pulled sample |
| `publish <store path or flake ref> --netrc <file> [--cache http://127.0.0.1:8081/public]` | Build a flake ref if given, copy the deployment file's closure to the cache, then publish it as its scope's next generation |
| `plan <store path or flake ref>` | The steps publishing it would take now; publishes nothing |
| `generations [<project> <environment>] [--limit 20]` | A scope's generations from its profile, oldest first, with the current one; without a scope, every published generation from the history, newest first (needs `[metrics]`) |
| `diff <project> <environment> <from> <to>` | What changes between two generations, one line per change |
| `rollback <project> <environment> <generation>` | Make an earlier generation current again |
| `deployment <project> <environment> <generation>` | That generation's deployment file (JSON on stdout) |
| `label <store path>` | The scope, generation and revision that first deployed a store path |
| `directory` | Users and groups (members, nested groups, everyone, on-call list, rotation, who is on call now, runbooks) from `services.procurator.directory` |
| `topology` | Scopes with their VMs (worker, size, state, IP, TAP, MAC, bridge) and services (reload, ports, routes, health and metrics endpoints, last health result); machines (state, capacity, ceiling, subnet, VMs); drift (missing, orphan) |
| `events [--since 0] [--limit 100]` | Cluster events, oldest first: the control plane's (`worker_seen`, `vm_started`, `service_unhealthy`, …) and the workers' (`vm_created` with its timings, `service_restarted`, `health_failing`, …) |
| `cache-token <name> [--netrc ~/.config/nix/netrc]` | Mint a cache write token and write it to the netrc. The token is not printed |

`events` and `generations` without a scope need `[metrics]` in the control plane's config; the scope commands need `[deployments]`.

## Known limits

Open findings are tracked in `context/plans/deploy-and-atlas.md`:

- **VMs you create with `worker apply` are deleted by the control plane's reconciler** when no current deployment file of its own places them there (F3).
- `worker apply` needs a worker that can create TAPs on its bridge (the NixOS unit has `CAP_NET_ADMIN`); the store paths must be in the worker's store or a substituter it trusts.
- `worker curl` on a VM with no service on the route port returns 504 after a timeout; an unknown VM returns 404 (F9).
