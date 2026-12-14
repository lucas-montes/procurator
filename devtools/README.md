# pcr-test

Manual test CLI for the platform. Run everything from the repo root:

```sh
cargo run -p devtools -- <group> <command>
```

- `worker …` talks to one worker directly (default `127.0.0.1:7100`, env `PCR_WORKER_ADDR`).
- `cp …` talks to the control plane (default `127.0.0.1:7001`, env `PCR_CP_ADDR`).
- `--json` (before the group) prints tables as JSON. Errors go to stderr with exit status 1.
- `--help` on any command lists its options.

## Setup

- Host services (control plane, cache, console, worker-1 as the `procurator-worker` unit) come from `~/.dotfiles/services/procurator.nix`.
- worker-2 runs in QEMU: `nix run .#worker`.
- Build a VM image: `nix build .#vm-image -o vm-image` (a directory with `kernel`, `initrd`, `rootfs.img`, `cmdline`).

## Commands

### worker

| Command | Does |
|---|---|
| `read` | Id, health, generation, VM count |
| `list` | VMs: id, status, IP, health, request count |
| `create --image <dir> [--id <id>] [--cpus 1] [--memory-mib 1024]` | Start a VM directly (see caveat below) |
| `delete <id>` · `pause <id>` · `resume <id>` | Lifecycle of one VM |
| `logs <id> [--after <seq>] [--limit 500]` | VM journal, oldest first |
| `curl <vm> <path> --config <worker.toml> [--proxy 127.0.0.1:8443] -- <curl args>` | GET through the TLS proxy, minting the JWT from the config |

```sh
cargo run -p devtools -- worker read
cargo run -p devtools -- worker --addr 127.0.0.1:7102 read   # worker-2
cargo run -p devtools -- worker list
cargo run -p devtools -- worker logs <vm-id> --after 0
cargo run -p devtools -- worker pause <vm-id>
cargo run -p devtools -- worker resume <vm-id>
```

`curl` needs the worker's config file. On the host it is the store path in the unit's `ExecStart`:

```sh
cargo run -p devtools -- worker curl <vm-id> /health \
  --config "$(systemctl show procurator-worker -p ExecStart --value | grep -o '/nix/store/[^ ;]*procurator-worker.toml' | head -1)" \
  -- -v
```

> **Caveat:** the control plane owns all VMs, so a VM started with `worker create` is removed on the worker's next poll. Use `cp publish` for VMs you want to keep. `--id` is ignored today and the worker picks a UUID (F2).

### cp

| Command | Does |
|---|---|
| `status` | Generation, convergence, workers, VMs |
| `publish <spec.json> --netrc <file> [--cache http://127.0.0.1:8081/public]` | Copies each VM image to the cache, then publishes generation + 1 |
| `generations [--limit 20]` · `events [--since 0] [--limit 100]` | History; needs `[metrics]` in the control plane config (F4) |
| `cache-token <name> [--netrc ~/.config/nix/netrc]` | Mints a write token for the cache (netrc mode 0600; the token is not printed). Admin token from `PCR_CACHE_ADMIN_TOKEN`, default `dev-admin-token` |

```sh
cargo run -p devtools -- cp status
cargo run -p devtools -- cp cache-token dev-me
cargo run -p devtools -- cp publish ./spec.json --netrc ~/.config/nix/netrc
cargo run -p devtools -- --json cp status
```

Spec file (`image` is the absolute path of the image directory):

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
      "routes": [{ "host": "hello.dev.local", "service": "hello", "port": 8000 }]
    }
  ]
}
```

`cpus`, `memory_mib` and `routes` are optional. `worker` must be a worker the control plane declares (`worker-1`, `worker-2`).

## Smoke test

1. `cp status`: the control plane is up with both workers.
2. `nix build .#vm-image -o vm-image`, then write the spec with that absolute path.
3. `cp publish spec.json --netrc …`, then `cp status` until it converges.
4. `worker list` shows the VM on its worker; `worker logs` and `worker curl` work on it.
5. Publish a spec without the VM to remove it.

Not run end to end yet: the publish-and-converge path is still to be verified on the live platform.

## Known issues

Tracked in the findings table of `context/plans/platform-local.md`:

- F1: `worker read` prints the listen address as the id.
- F2: `create --id` is ignored.
- F3: VMs started with `worker create` are removed on the next poll (by design).
- F4: a control-plane reload doesn't apply `[metrics]`, so `generations` and `events` need a restart.
- F6: a control-plane restart wipes every worker's VMs.
