# hello-python

A tiny Python HTTP service with everything Procurator needs, for trying
the whole loop as it works today: build, test, VM, CI, deploy (format 1).
Start here; for the worker see `../python-workload`, for the system model
`../shop`.

| File | What it is |
|------|------------|
| `src/hello/server.py` | The app (stdlib only): `GET /` greets, `GET /health` → `{"status":"ok"}` |
| `tests/` | pytest suite, run inside the package build |
| `service.nix` | The app as a NixOS service (port 8000) |
| `vm.nix` | The deployed VM: service + `procurator.vm` resources |
| `flake.nix` | Package, checks, `runVm`, `procuratorDeployment` |
| `procurator.nix` | CI config: all checks, deploy `main` |

Flake outputs:

- `packages.default`: the app; `apps.default` runs it on `:8000`.
- `checks`: `unit` (package build + pytest), `lint` (ruff), `vm-boot`
  (NixOS test: boots the service in QEMU and curls it; needs `kvm`).
- `packages.runVm` / `apps.runVm`: boots the deploy VM by hand on `br0`.
- `procuratorDeployment`: VM `hello-python` on `worker-1`.

## Procurator input

`flake.nix` takes `procurator` from GitHub because the CI evaluates with
`restrict-eval` and allows `github:` by default. That needs the libs this
uses (`mkVm` with `name`, `runner`) to be pushed. To build against this
checkout instead, add `--override-input procurator path:../..` to any
command below (it does not change `flake.lock`).

## Try it

These commands work in both nushell and sh.

```nu
# 1. the app on the host
nix run .                       # then: curl localhost:8000/
# 2. every check, as the CI would build them
nix flake check -L
# 3. the deploy VM on br0, no control plane or worker (needs root for the tap)
sudo nix run .#runVm            # then: curl 10.0.0.40:8000/
# 4. what a deploy would publish
nix build --no-link --print-out-paths .#procuratorDeployment | str trim | open $in
```

## The whole loop on your machine

This runs on the monolith from `cargo run` (`dev/`): create the repo in repohub, build the checks locally, push them to the cache, then push the code. The CI finds the checks already in the cache and deploys to the embedded control plane. The console shows that deploy live.

With a worker in terminal 2, the VM also boots. There are two ways to run it:
- **In a QEMU VM:** no root, nothing on your host's network.
- **On your host:** root and a `br0` bridge.

Without a worker, the VM is desired but never boots; the rest works the same.

Every block is [nushell](https://www.nushell.sh), run from the repo root. Each service logs JSON to a file the console follows (`dev/console.toml`).

**Terminal 1, the monolith** (`dev/procurator.toml`). CI on 8082, repohub on 8083, the cache on 8081, the control plane on 7001:

```nu
nix develop -c sh -c 'cargo run -- --config dev/procurator.toml | tee /tmp/procurator-dev-monolith.log'
```

**Terminal 2, the worker: in QEMU** (`nix/dev/worker-vm.nix`), a test-only stand-in for a remote server. It needs `/dev/kvm` with nested virtualisation (`open /sys/module/kvm_intel/parameters/nested` → `Y`, or `kvm_amd` → `1`).
- **Inside the VM:** `worker-1`, its VM bridge, and cloud-hypervisor.
- **Control plane:** QEMU's user network makes your host `10.0.2.2` inside the VM, so the worker polls `10.0.2.2:7001`.
- **Store:** the VM has its own, like a remote server. A deploy is substituted from the monolith's cache at `http://10.0.2.2:8081/public`, which the CI pushes the deployment's whole closure to, then from cache.nixos.org.
- **Forwarded to localhost:**
  - 19531: its journal, read by the console.
  - 18001: the deployed app.
  - 2223: ssh as root, password `dev`.
- **State:** `~/.local/state/procurator/dev-worker-1.qcow2` (its store and the VMs' root disk copies) and `dev-worker-1/` (QEMU's scratch files). Delete them to start over.
- **More workers:** `nix run .#dev-worker-2` and `.#dev-worker-3` in other terminals (ports in the root README's "Workers in QEMU"; sizes in `devWorkers`, `flake.nix`). A VM lands on one when the deployment says `worker = "worker-2"`.

```nu
nix run .#dev-worker-1          # the VM's serial console; log in as root/dev, or stop it with Ctrl-a x
```

**Terminal 2, the worker: on your host** (`dev/worker.json`), instead of QEMU. It polls the control plane at 127.0.0.1:7001 as `worker-1`. It needs:
- **Root and a bridge:** root for the tap devices, and a `br0` bridge at `10.0.0.1`, which `services.procurator.vmm` sets up on NixOS.
- **Ports:** 7101 for its API (repohub reads VM logs there), 18101 for the app ingress (both as QEMU worker-1), and 8443 for its TLS proxy.
- **State:** its log is `/tmp/procurator-dev-worker.log`, and VM state is under `/tmp/procurator-dev/worker/`.
- **The VM's files:** it boots the VM from your own `/nix/store`, where the CI built it.

```nu
# Once: the proxy's self-signed TLS cert.
mkdir worker/tests/data/dev-tls
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=*.worker.local" -addext "subjectAltName=DNS:*.worker.local,DNS:worker.local" -keyout worker/tests/data/dev-tls/server.key -out worker/tests/data/dev-tls/server.crt
# Build as you, run as root. PATH is kept for cloud-hypervisor and nix-store.
nix develop -c sh -c 'cargo build -q -p worker && sudo env PATH="$PATH" ./target/debug/worker dev/worker.json'
```

**Terminal 3, the console.** Then open http://127.0.0.1:8095. It reads the monolith's log file and the worker's logs:
- **QEMU workers:** `dev/console-qemu.toml` reads worker-1 to worker-3 through their VMs' journal gateways, on localhost:19531 to 19533.
- **Host worker:** `dev/console.toml` reads worker-1's log file, and the QEMU worker-2 and worker-3.

```nu
nix develop -c cargo run -p console -- dev/console-qemu.toml    # QEMU worker
nix develop -c cargo run -p console -- dev/console.toml         # host worker
```

The map starts at generation 0. `worker-1` shows as healthy if the worker runs, and never seen if it doesn't. Keep the map open; it updates when the deploy lands.

**Terminal 4, the loop:**

```nu
let repohub = "http://127.0.0.1:8083"
let ci = "http://127.0.0.1:8082"
let cache = "http://127.0.0.1:8081"
let json = "Content-Type: application/json"
let admin = "Authorization: Bearer dev-admin-token"

# 1. The repo in repohub: user dev, project demo, repo hello-python.
#    Repohub runs `git init --bare` at /tmp/procurator-dev/git/dev/hello-python.git.
curl -s -H $json $"($repohub)/users" -d '{"username":"dev"}'
curl -s -H $json $"($repohub)/dev/projects" -d '{"name":"demo"}'
curl -s -H $json $"($repohub)/dev/demo/repositories" -d '{"name":"hello-python"}'
# Public: anyone can read its runs, and its outputs go to the public cache.
cargo run -q -p repohub -- --config dev/repohub.toml repo visibility dev hello-python public
# Browse it: http://127.0.0.1:8083/dev/demo/hello-python

# 2. Cache write tokens: one for you (nix copy), one for the CI.
#    The CI reads its netrc when it pushes, so it needs no restart.
let mint = {|name| curl -s -X POST -H $admin -H $json $"($cache)/_api/v1/tokens" -d ({name: $name, grants: [{cache: "public", permission: "write"}]} | to json) | from json | get token }
$"machine 127.0.0.1 password (do $mint ci)\n" | save -f /tmp/procurator-dev-ci.netrc
$"machine 127.0.0.1 password (do $mint dev)\n" | save -f /tmp/procurator-dev-netrc

# 3. Clone it and fill it with this example. `procurator` is locked to this checkout's
#    store copy, which dev/ci.toml allows (path:/nix/store/); GitHub may be behind.
let src = (nix flake metadata --json . | from json | get path)
let work = "/tmp/procurator-dev/work/hello-python"
git clone -q /tmp/procurator-dev/git/dev/hello-python.git $work
cp -r ...(glob examples/hello-python/*) $work
cd $work
git checkout -q -b main
git add -A
nix flake lock --override-input procurator $"path:($src)"
git add -A
git -c user.name=dev -c user.email=dev@example.org commit -qm "hello-python"

# 4. Work locally: build every check (vm-boot boots a VM, a few minutes the first time),
#    then push the results to the cache.
let outs = (nix build --no-link --print-out-paths .#checks.x86_64-linux.lint .#checks.x86_64-linux.unit .#checks.x86_64-linux.vm-boot | lines)
# The ttl: Nix remembers what a cache held, which is stale after a start-over.
nix copy --to $"($cache)/public" --option netrc-file /tmp/procurator-dev-netrc --option narinfo-cache-positive-ttl 0 ...$outs
curl -s -H $admin $"($cache)/metrics" | lines | where $it =~ '^procurator_cache_paths'

# 5. Push the code, then queue the run. On a real install the git hook sends this request.
git push -q origin main
let commit = (git rev-parse HEAD | str trim)
let run = (curl -s -H $json $"($ci)/api/runs" -d ({repo: "dev/hello-python", commit: $commit, ref: "refs/heads/main", pusher: "dev"} | to json) | from json)
while ((curl -s $"($ci)/api/runs/($run.id)" | from json | get status) in [queued running]) { sleep 5sec }
curl -s $"($ci)/api/runs/($run.id)" | from json | get status          # passed
# The three checks are `cached`. procuratorDeployment is `passed`: it's the only thing built.
curl -s $"($ci)/api/runs/($run.id)/checks" | from json | get checks | select attr status
curl -s $"($ci)/api/runs/($run.id)/log" | lines | last 1               # deploying 1 vms from /nix/store/…
cd -

# 6. What the console now shows: generation 1 at this commit, and VM hello-python
#    desired on worker-1. It's `missing` without a worker; with one, it's running once booted.
curl -s http://127.0.0.1:8095/api/model | from json | get cluster
curl -s http://127.0.0.1:8095/api/model | from json | get workers.0.vms

# 7. With a worker: the app answers. The VM's IP is 10.0.0.2, the first in the worker's pool.
curl -s http://127.0.0.1:18001/       # QEMU worker-1 (forwarded)
curl -s http://10.0.0.2:8000/         # host worker
```

Push a new commit (edit `src/hello/server.py`, commit, then repeat step 5) to watch the CI build what changed and the console move to generation 2.

### Test the console

The console (`console/`, config `dev/console-qemu.toml`, every key commented there) only reads logs. Each check below has something to look at in the browser at http://127.0.0.1:8095, and the same thing from its JSON API, `/api/model`, in nushell. Run them in terminal 4.

```nu
let console = "http://127.0.0.1:8095"

# 1. Its sources. Each config [[sources]] table is one row: the monolith's log file and one
#    journal gateway per QEMU worker. A running worker's source is connected with lines
#    growing; a worker that isn't running shows its error and the console keeps retrying.
#    Browser: the Sources page.
curl -s $"($console)/api/model" | from json | get sources | select name kind connected lines unparsed error

# 2. The workers, before any deploy. Each running worker is healthy, at generation 0, with
#    no VMs. Browser: the map has one machine per worker, and dots run between it and the
#    control plane: a poll every 2 s, a heartbeat every 5 s.
curl -s $"($console)/api/model" | from json | get workers | select id healthy generation up_to_date count

# 3. The live stream the pages use: a few seconds of it, counted by event type.
#    Expect `message` (polls, heartbeats) and `state` (the model changed).
timeout 5 curl -sN $"($console)/api/stream" | lines | where $it starts-with "event:" | uniq --count

# 4. After step 5 deploys: the cluster moves to generation 1 at the pushed commit, and
#    worker-1 has VM hello-python, `missing` until the worker boots it, then `running` at
#    10.0.0.2. With the isolated QEMU workers, booting first downloads the VM from the
#    cache, so `missing` lasts longer the first time.
#    Browser: the map pulses a publish from the control plane, then the VM appears.
curl -s $"($console)/api/model" | from json | get cluster
curl -s $"($console)/api/model" | from json | get workers | where id == "worker-1" | get 0.vms | select key state ip cpu_pct rss_bytes

# 5. The VM's page: status, CPU, memory, network and disk, live.
#    Browser: click the VM on the map, or open the page directly.
start $"($console)/vms/worker-1/hello-python"

# 6. A worker going away: stop `nix run .#dev-worker-1` (Ctrl-a x in its terminal).
#    After 15 s without a heartbeat (stale_after_millis) it turns unhealthy.
curl -s $"($console)/api/model" | from json | get workers | select id healthy age_s
```

The console doesn't show CI runs, cache hits or app requests yet: those services don't write the log lines it reads. Their own pages and APIs cover them (steps 5 and 7 above).

Start over: stop every terminal, then run this. sudo is only for the host worker, whose state belongs to root.

```nu
sudo rm -rf /tmp/procurator-dev ...(glob /tmp/procurator-dev-*)
rm -rf ...(glob ~/.local/state/procurator/dev-worker-*)     # the QEMU workers' disks and scratch files
```
