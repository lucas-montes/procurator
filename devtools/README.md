# pcr-test: manual tests for workers and the control plane

`pcr-test` is the CLI for testing the platform by hand. It is separate from
the user-facing `pcr` CLI (`cli/`).

- `pcr-test worker …` talks to **one worker** directly (Cap'n Proto
  `Worker`). The control plane isn't involved.
- `pcr-test cp …` talks to the **control plane** (Cap'n Proto `Master`),
  which then drives the workers.

This file is the manual test scenario. Plan
[`context/plans/platform-local.md`](../context/plans/platform-local.md)
builds what it needs (T03–T13), and T14 runs it from a clean state. The
command reference is added with the code (T11).

Run everything from the repo root. Each example uses the short form
`cargo run -p devtools -- <command>`; the full command reference is at the
end of this file.

```sh
cargo run -p devtools -- worker read                  # worker-1 (127.0.0.1:7100)
cargo run -p devtools -- worker --addr 127.0.0.1:7102 read   # worker-2
cargo run -p devtools -- cp status                    # control plane (127.0.0.1:7001)
```

The scenario below was written for nushell and an older host layout. Its
`pcr-test` lines mean `cargo run -p devtools --`, and it has known gaps
(findings F1–F5 in the plan).

## The platform under test

```
host                                                QEMU VM: worker-2 (own store, own br0)
 procurator-control-plane 0.0.0.0:7001     ◄───────── polls 10.0.2.2:7001
 procurator-cache         0.0.0.0:8081/public ◄────── substitutes from 10.0.2.2:8081/public
 procurator-worker-1 (nix run .#worker-1)            worker RPC :7100        → host :7102
   RPC :7100, ingress :18100, br0 10.0.0.1           ingress    :18100       → host :18102
 procurator-console 127.0.0.1:8095                   journal-gatewayd :19531 → host :19532
                                                     ssh :22 (root / dev)    → host :2222
```

- **Host services:** control plane, cache, console and the `vmm` bridge
  come from `~/.dotfiles/services/procurator.nix`, applied with
  `nixos-rebuild switch --flake ~/.dotfiles#luctop --override-input procurator path:/home/lucas/Projects/procurator`.
- **worker-1** runs on the host, as the transient unit
  `procurator-worker-1`. Its state is in `/var/lib/procurator-dev/worker-1`.
- **worker-2** is a separate machine: it has its own Nix store, and
  everything it runs is substituted from the cache. Its disk is
  `~/.local/state/procurator/worker-2.qcow2`.
- **The app:** `examples/python-server`. `GET /` returns
  `{"message": "Hello, <HELLO_NAME>!", "host": <hostname>}` and
  `GET /health` returns `{"status": "ok"}`. Its route is
  `hello.dev.python-server`, on port 8000. Each worker's ingress domain is
  `apps.local`, so the full `Host` is
  `hello.dev.python-server.apps.local`.
- **Dev-only secrets:** the cache's sign key (`cache/cache-*.pem`), its
  admin token `dev-admin-token` and the worker's JWT secret are throwaway
  test values.

| Address | What |
|---|---|
| `127.0.0.1:7001` | control plane (`pcr-test cp --addr`, the default) |
| `127.0.0.1:7100` | worker-1 RPC (`pcr-test worker --addr`, the default) |
| `127.0.0.1:7102` | worker-2 RPC |
| `127.0.0.1:18100` / `:18102` | worker-1 / worker-2 ingress |
| `http://127.0.0.1:8081/public` | the cache |
| `http://127.0.0.1:8095` | the console (`/api/model` is its JSON) |
| `127.0.0.1:19532` | worker-2's journal gateway (the console reads it) |
| `127.0.0.1:2222` | ssh into worker-2 |

## Rules while testing

- **Part A** uses `pcr-test worker` on worker-1 only. worker-1 stays
  attached to the control plane with no config change. The worker
  reconciles to its assignment (`worker/src/pull.rs`), so a VM created by
  hand is deleted when a new generation arrives, or on the first poll
  after the worker starts. Don't publish during part A.
- **Part B** uses `pcr-test cp` to change things. `pcr-test worker` only
  *looks* (`read`, `list`, `logs`, `curl`); the control plane owns the
  VMs. Step 13 is the one exception, on purpose.
- **Anything unexpected** goes into the plan's **Findings** table: the
  step, what happened and the evidence. Don't fix it during the run.

## Part A: one worker, directly

worker-1 is on the host. In part A, the control plane only needs to be up
so the worker can poll it, and it must stay at its current generation.

### 1. Clean start

```nu
ss -ltnp | lines | where $it =~ ':(7100|18100) '      # nothing
pgrep -x cloud-hypervisor                             # nothing
cat /sys/module/kvm_intel/parameters/nested           # Y (kvm_amd: 1)
ip -br addr show br0                                  # UP, 10.0.0.1
systemctl is-active procurator-control-plane          # active
```

- **Expect:** each command prints what its comment says.
- **If not:**
  - a port is taken: a leftover process (`ss -ltnp` names it);
  - no `br0`: the dotfiles' `vmm` isn't applied;
  - nested is off: set it in the dotfiles.

### 2. Worker up

```nu
nix run .#worker-1          # starts procurator-worker-1, follows its journal; Ctrl-C detaches
pcr-test worker read
```

- **Expect:**
  - the journal shows the worker listening on `127.0.0.1:7100`, then
    polling `127.0.0.1:7001`;
  - `read` shows id `worker-1`, healthy, with 0 VMs.
- **If not:** `journalctl -u procurator-worker-1`. Missing
  `cloud-hypervisor` or `nix-store` means the script's config or `PATH` is wrong.

### 3. Create a VM

```nu
nix build ./examples/python-server#vm --out-link result-vm
pcr-test worker create --image result-vm --id hello-a
pcr-test worker list
```

- **Expect:** `list` shows `hello-a` running, with an IP on `br0`
  (`10.0.0.x`).
- **If not:**
  - `journalctl -u procurator-worker-1` for the cloud-hypervisor error;
  - `pcr-test worker logs hello-a` once the guest is up.

### 4. Talk to it

```nu
let ip = (pcr-test worker list --json | from json | where id == hello-a | first | get ip)
http get $"http://($ip):8000/"           # {message: "Hello, procurator!", host: …}
http get $"http://($ip):8000/health"     # {status: ok}
http get -H [Host hello.dev.python-server.apps.local] http://127.0.0.1:18100/
pcr-test worker curl hello-a /           # through the worker's TLS proxy (mints the JWT)
pcr-test worker logs hello-a             # the guest's journal
```

- **Expect:**
  - every request answers 200;
  - the ingress request is the same reply as the direct one, and it
    counts in `pcr-test worker list` (requests per path);
  - `logs` shows the server's `listening on 0.0.0.0:8000` line, plus the
    health check lines with `PROCURATOR_HEALTH_STATUS=passing`;
  - the health column in `list` reads `hello: passing`.
- **If not:**
  - no reply by IP: the guest's network or the service (`logs`);
  - the ingress gives 404: the VM has no route (`create` from an image
    without routes); 502: the service is down;
  - `curl` gives 401: a JWT secret mismatch with the worker's config.

### 5. Lifecycle

```nu
pcr-test worker pause hello-a
http get --max-time 3sec $"http://($ip):8000/health"    # times out
pcr-test worker resume hello-a
http get $"http://($ip):8000/health"                    # ok again
pcr-test worker delete hello-a
pcr-test worker list                                     # empty
ip -br link | lines | where $it =~ '^tap'                # nothing
```

- **Expect:** what the comments say. After `delete`, the VM's runtime
  directory under `/var/lib/procurator-dev/worker-1` is gone.
- **If not:** the worker's journal for the failing call.

### 6. Stop the worker

```nu
nix run .#worker-1 -- stop
systemctl is-active procurator-worker-1    # inactive (or unknown)
pgrep -x cloud-hypervisor                  # nothing
ss -ltnp | lines | where $it =~ ':(7100|18100) '   # nothing
```

- **Expect:** nothing is left running and no port is held.

## Part B: through the control plane

Both workers are attached. `pcr-test cp` publishes, and the workers pull
their assignments.

### 7. Clean start

```nu
ss -ltnp | lines | where $it =~ ':(7001|7100|7102|8081|8095|18100|18102|19532|2222) '
```

- **Expect:** nothing, apart from the host services (7001, 8081, 8095) if
  they are already running.
- **Optional, for a run from scratch** (T14 does this):

  ```nu
  sudo systemctl stop procurator-control-plane
  sudo rm -rf /var/lib/procurator-dev/worker-1
  rm -f ~/.local/state/procurator/worker-2.qcow2
  ```

### 8. Platform up

```nu
systemctl is-active procurator-control-plane procurator-cache procurator-console
nix run .#worker-1             # Ctrl-C once it polls
nix run .#qemu-worker          # in its own terminal; boots worker-2
pcr-test cp status
http get http://127.0.0.1:8095/api/model
```

- **Expect:**
  - the three services are active;
  - `status`: generation 0, no VMs, `worker-1` and `worker-2` healthy
    and up to date;
  - the console at http://127.0.0.1:8095 shows both workers healthy, with
    poll and heartbeat traffic, and `/api/model` agrees.
- **If not:**
  - worker-2 missing: `ssh -p 2222 root@127.0.0.1` then
    `journalctl -u procurator-worker`; it must reach `10.0.2.2:7001`;
  - the console misses worker-2's lines: `http get http://127.0.0.1:19532/entries`.

### 9. worker-2 is a separate machine

```nu
ssh -p 2222 root@127.0.0.1 'findmnt /nix/store; nix config show substituters'
let p = (nix build ./examples/python-server#vm --no-link --print-out-paths | str trim)
ssh -p 2222 root@127.0.0.1 $'nix-store --check-validity ($p)'   # fails: not in worker-2's store
```

- **Expect:**
  - `/nix/store` is on the VM's own disk, not a 9p/virtiofs share from the
    host;
  - substituters: `http://10.0.2.2:8081/public` first, then
    cache.nixos.org;
  - a path that exists only on the host is not valid inside worker-2.

### 10. First deploy

```nu
cd examples/python-server
nix build .#vm .#spec            # result-vm, result-spec
pcr-test cp cache-token dev      # write token from dev-admin-token, written as a netrc
pcr-test cp publish result-spec/spec.json
pcr-test cp status
```

- **Expect:**
  - `publish` copies the closures to the cache, then prints generation 1;
  - `hello-1` runs on worker-1 almost at once (the paths are in the host
    store);
  - `hello-2` on worker-2 is `pending` until worker-2 substitutes the
    closure from the cache, then running. The cache's journal shows the
    narinfo and NAR requests from `10.0.2.2`;
  - both VMs show `hello: passing`, both workers are up to date, and
    convergence is 100 %;
  - the console shows generation 1 with both VMs on their workers.
- **If not:**
  - `publish` fails at the copy: the token (redo `cache-token`) or a stale
    narinfo cache (`--option narinfo-cache-positive-ttl 0`);
  - `hello-2` stays pending: worker-2's journal for the `nix-store --realise`
    error (signature, substituter, network).

### 11. Requests

```nu
let h = [Host hello.dev.python-server.apps.local]
http get -H $h http://127.0.0.1:18100/          # worker-1
http get -H $h http://127.0.0.1:18100/health
http get -H $h http://127.0.0.1:18102/          # worker-2
http get -H $h http://127.0.0.1:18102/health
http get -H [Host nope.apps.local] -e http://127.0.0.1:18100/   # 404 "no such service here"
pcr-test worker list
pcr-test worker --addr 127.0.0.1:7102 list
pcr-test worker --addr 127.0.0.1:7102 logs hello-2
```

- **Expect:**
  - all four requests answer 200, and `host` differs between worker-1 and
    worker-2;
  - an unknown host gets the ingress's 404;
  - request counts per path go up in both `list` outputs and in the
    console;
  - what each worker lists matches `pcr-test cp status`.

### 12. Redeploy

Change the greeting: set `HELLO_NAME = "redeploy"` in
`examples/python-server/service.nix` (revert after the run).

```nu
nix build .#vm .#spec
pcr-test cp publish result-spec/spec.json
pcr-test cp generations
http get -H $h http://127.0.0.1:18100/
http get -H $h http://127.0.0.1:18102/
```

- **Expect:**
  - generation 2 in `generations`;
  - both VMs are replaced, and `/` says `Hello, redeploy!` on both
    workers;
  - worker-2 fetches only the changed paths from the cache (the cache's
    journal shows a few NARs, not the whole closure).

### 13. The control plane owns the VMs

```nu
pcr-test worker create --image result-vm --id stray
pcr-test worker list                       # stray is there, for now
pcr-test cp publish result-spec/spec.json  # generation 3, same VMs
pcr-test worker list                       # stray is gone
```

- **Expect:** `stray` is deleted at the next generation. This is the
  intended behaviour: record it, it's not a finding.

### 14. Lose a worker

Stop the QEMU VM (Ctrl-A X in its terminal, or kill it).

```nu
pcr-test cp status
http get -H $h http://127.0.0.1:18100/
```

- **Expect:**
  - after the console's `staleAfterMillis` (15 s), the console marks
    worker-2 unhealthy;
  - record what `pcr-test cp status` shows for worker-2 (healthy flag,
    convergence);
  - worker-1 and `hello-1` keep serving.
- **Then** start it again with `nix run .#qemu-worker`:
  - worker-2 rejoins;
  - `hello-2` comes back at the current generation (the qcow2 keeps its
    store, so nothing is substituted again).

### 15. Restart the control plane

```nu
sudo systemctl restart procurator-control-plane
pcr-test cp status
pcr-test worker list
pcr-test worker --addr 127.0.0.1:7102 list
```

- **Expect:**
  - the workers keep their VMs running;
  - record what `status` shows for the generation and the VMs. The
    control plane keeps its state in memory only, so this is a known gap,
    not something to fix here.

### 16. Remove the app

```nu
'{"vms": []}' | save -f ~/.local/state/procurator/empty-spec.json   # spec format: T11
pcr-test cp publish ~/.local/state/procurator/empty-spec.json
pcr-test cp status
```

- **Expect:**
  - the next generation, with no VMs;
  - both workers delete their VM, and the ingresses answer 404;
  - the console shows no VMs.

### 17. Tear down

```nu
nix run .#worker-1 -- stop
# Ctrl-A X in the qemu-worker terminal
pgrep -x cloud-hypervisor           # nothing
pgrep -f qemu-system                # nothing
```

To start over from nothing, also delete:
- `/var/lib/procurator-dev/worker-1` (sudo);
- `~/.local/state/procurator/worker-2.qcow2` and
  `~/.local/state/procurator/worker-2/`;
- the cache's store (only when testing substitution from scratch).

Revert the `HELLO_NAME` change from step 12.

## Which task makes which step pass

| Task | Steps |
|---|---|
| T03 root flake evaluates | all (`nix run`, `nix build`) |
| T04 worker config | 2, 8 |
| T05 NixOS modules | 8, 9 |
| T06 `nix run .#worker-1` | 1, 2, 6, 8, 17 |
| T07 `nix run .#qemu-worker` | 8, 9, 14, 17 |
| T08 dotfiles host config | 1, 7, 8, 15 |
| T09 verify step 1 | 8 |
| T10 VM image builder | 3 |
| T11 `pcr-test` | 2–5, 8, 10–16 |
| T12 health check in the guest | 4, 10 |
| T13 python-server example | 3, 4, 10–12, 16 |
| T14 validation | the whole run |

## Command reference

Global: `--json` prints tables as JSON (one object per row). Exit status is 1
on any error, with the message on stderr.

### `pcr-test worker` (one worker, its Cap'n Proto `Worker`)

`--addr` (env `PCR_WORKER_ADDR`, default `127.0.0.1:7100`) before the command.

| Command | What it does |
|---|---|
| `read` | Worker status: id, healthy, generation, running VMs, up to date. |
| `list` | Its VMs: id, worker, status, ip, uptime, drifted, health, request count. |
| `create --image <dir> [--id <id>] [--cpus 1] [--memory-mib 1024]` | Create a VM from an image directory (`nix build .#packages.x86_64-linux.vm-image`). Without `--id` the worker picks one. |
| `delete <id>` / `pause <id>` / `resume <id>` | Lifecycle of one VM. |
| `logs <id> [--after 0] [--limit 500]` | The VM's journal, oldest first, until the worker has no more. |
| `curl <vm> <path> --config <worker.toml> [--proxy 127.0.0.1:8443] -- <curl args>` | GET through the worker's TLS proxy. Mints the HS256 JWT from the config's `proxy.jwt_hs256_secret`, for host `<vm>.<proxy.base_domain>`. Env `PCR_WORKER_CONFIG`. |

### `pcr-test cp` (the control plane, its Cap'n Proto `Master`)

`--addr` (env `PCR_CP_ADDR`, default `127.0.0.1:7001`) before the command.

| Command | What it does |
|---|---|
| `status` | Active generation, commit, convergence, workers and VMs. |
| `publish <spec.json> --netrc <file> [--cache http://127.0.0.1:8081/public]` | `nix copy` each VM's image to the cache, then publish generation + 1. |
| `generations [--limit 20]` | Published generations, newest first (needs `[metrics]`). |
| `events [--since 0] [--limit 100]` | Cluster events, oldest first (needs `[metrics]`). |
| `cache-token <name> [--netrc ~/.config/nix/netrc] [--cache public]` | Mint a write token with the cache's admin API (env `PCR_CACHE_ADMIN_TOKEN`, default `dev-admin-token`) and write it to the netrc (mode 0600). The token is not printed. |

Spec file for `publish`:

```json
{
  "commit": "abc123",
  "intent": "examples/python-server",
  "vms": [
    {
      "id": "hello-a",
      "worker": "worker-1",
      "image": "/path/to/image-dir",
      "cpus": 1,
      "memory_mib": 1024,
      "routes": [ { "host": "hello.dev.python-server", "service": "hello", "port": 8000 } ]
    }
  ]
}
```

`cpus`, `memory_mib` and `routes` are optional.
