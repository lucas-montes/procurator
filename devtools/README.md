# pcr-test

Manual test CLI for the platform. Run from the repo root:

```sh
cargo run -p devtools -- [--json] <worker|cp> <command> [args]
```

- `worker …` talks to one worker directly. Default `127.0.0.1:7100`; `worker --addr <addr>` or env `PCR_WORKER_ADDR`.
- `cp …` talks to the control plane. Default `127.0.0.1:7001`; `cp --addr <addr>` or env `PCR_CP_ADDR`.
- `--json` (before the group) prints tables as JSON.
- Errors go to stderr with exit status 1. `--help` on any command lists its options.

## Setup

- Host services (control plane, cache, console, worker-1 as the `procurator-worker` unit) come from `~/.dotfiles/services/procurator.nix`.
- worker-2 runs in QEMU: `nix run .#worker`.
- VM image: `nix build .#vm-image -o vm-image`. The directory holds `kernel`, `initrd`, `rootfs.img` and `cmdline`.

## Smoke test (verified)

Each step below was run on luctop on 2026-12-15.

```sh
# 1. Platform is up
cargo run -p devtools -- cp status
cargo run -p devtools -- worker read

# 2. Netrc for publishing (writes ~/.config/nix/netrc, mode 0600)
cargo run -p devtools -- cp cache-token dev-me

# 3. Publish one VM through the control plane
cargo run -p devtools -- cp publish devtools/examples/spec.json --netrc ~/.config/nix/netrc   # starts example-a on worker-1
cargo run -p devtools -- cp status          # wait until convergence=100%

# 4. The worker runs it
cargo run -p devtools -- worker list
cargo run -p devtools -- worker logs <vm-id>
cargo run -p devtools -- worker pause <vm-id>
cargo run -p devtools -- worker resume <vm-id>

# 5. Remove it: publish a spec with no VMs
echo '{"commit":"clean","intent":"remove","vms":[]}' > ./empty.json
cargo run -p devtools -- cp publish ./empty.json --netrc ~/.config/nix/netrc
cargo run -p devtools -- worker list        # empty
```

Example: `devtools/examples/spec.json` publishes one VM, `example-a`, from `vm-image`. Its `image` is an absolute path, so change it if your checkout is elsewhere. Format:

```json
{
  "commit": "abc123",
  "intent": "hello",
  "vms": [
    {
      "id": "hello-a",
      "worker": "worker-1",
      "image": "/absolute/path/to/vm-image",
      "cpus": 1,
      "memory_mib": 1024,
      "routes": [{ "host": "hello.apps.local", "service": "hello", "port": 8000 }]
    }
  ]
}
```

`cpus`, `memory_mib` and `routes` are optional. `worker` is `worker-1` or `worker-2`. Publishing copies the image to the cache first, so the target worker can substitute it.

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
| `publish <spec.json> --netrc <file> [--cache http://127.0.0.1:8081/public]` | Copy the VM images to the cache, then publish generation + 1 |
| `generations [--limit 20]` | Published generations, newest first |
| `events [--since 0] [--limit 100]` | Cluster events, oldest first: the control plane's (`worker_seen`, `vm_started`, `service_unhealthy`, …) and the workers' (`vm_created` with its timings, `service_restarted`, `health_failing`, …) |
| `cache-token <name> [--netrc ~/.config/nix/netrc]` | Mint a cache write token and write it to the netrc. The token is not printed |

`generations` and `events` need `[metrics]` in the control plane's config.

## Known limits

Tracked in the findings table of `context/plans/platform-local.md`:

- **VMs you create with `worker apply` are deleted by the control plane's reconciler** when no current deployment file of its own places them there (F3).
- `worker apply` needs a worker that can create TAPs on its bridge (the NixOS unit has `CAP_NET_ADMIN`); the store paths must be in the worker's store or a substituter it trusts.
- `worker read` always reports generation 0 (F7).
- `worker list` never shows `paused` (F8).
- `worker curl` on a VM with no service on the route port returns 504 after a timeout; an unknown VM returns 404 (F9).
- A control-plane restart leaves every worker with no VMs (F6).
