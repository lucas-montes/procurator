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
| `list` | VMs: id, worker, status, IP, uptime, drifted, health, requests |
| `create --image <dir> [--cpus 1] [--memory-mib 1024]` | Start a VM directly. Prints the id the worker picked |
| `delete <id>` · `pause <id>` · `resume <id>` | Act on one VM |
| `logs <id> [--after <seq>] [--limit 500]` | The VM's journal, oldest first. `--limit` is the page size: the command reads every page |
| `curl <vm> <path> --config <worker.toml> [--proxy 127.0.0.1:8443] -- <curl args>` | GET through the worker's TLS proxy; mints the JWT from the config |

```sh
cargo run -p devtools -- worker --addr 127.0.0.1:7102 read      # worker-2
cargo run -p devtools -- worker create --image ./vm-image
cargo run -p devtools -- worker delete <vm-id>
```

`curl` reads the worker's config from the unit's `ExecStart`:

```sh
CFG="$(systemctl show procurator-worker -p ExecStart --value | grep -o '/nix/store/[^ ;]*procurator-worker.toml' | head -1)"
cargo run -p devtools -- worker curl <vm-id> / --config "$CFG" -- -sS -w '%{http_code}\n'
```

## Control plane commands

| Command | Does |
|---|---|
| `status` | Generation, commit, convergence; workers; VMs |
| `publish <spec.json> --netrc <file> [--cache http://127.0.0.1:8081/public]` | Copy the VM images to the cache, then publish generation + 1 |
| `generations [--limit 20]` | Published generations, newest first |
| `events [--since 0] [--limit 100]` | Cluster events (`worker_seen`, `vm_started`, …), oldest first |
| `cache-token <name> [--netrc ~/.config/nix/netrc]` | Mint a cache write token and write it to the netrc. The token is not printed |

`generations` and `events` need `[metrics]` in the control plane's config.

## Known limits

Tracked in the findings table of `context/plans/platform-local.md`:

- **VMs you create with `worker create` are removed when the control plane publishes a generation** that doesn't list them (F3). Use `cp publish` for VMs that should stay.
- `create --id` is ignored; the worker picks a UUID (F2).
- `worker read` always reports generation 0 (F7).
- A VM keeps the routes it was created with: publishing new routes for an existing VM id does nothing, and drift doesn't catch it (F12). Publish under a new id.
- `worker list` never shows `paused` (F8).
- `worker curl` on a VM with no service on the route port returns 504 after a timeout; an unknown VM returns 404 (F9).
- A control-plane restart leaves every worker with no VMs (F6).
