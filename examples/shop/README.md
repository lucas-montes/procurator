# shop (experimental)

The system model on a real app: an online shop's whole system written once
with `procurator.libs.<system>.mkSystem` (`nix/lib/system/`), instead of one
NixOS VM per service by hand. Spec: `context/specs/system-model.md`
("Prototype findings" lists what using it taught us).

It goes through the whole local loop: its `procurator.nix` turns deploys on,
the CI deploys `procuratorDeployment` (the prod release, format 2) and the
control plane places its one VM on `worker-1`. Steps: "Deploy it" below.

| File | What it is |
|------|------------|
| `shop/api.py` | HTTP API; `GET /health` checks postgres, redis, the uploads volume and the secret |
| `shop/worker.py` | Background worker using redis and postgres |
| `shop/migrate.py` | One-shot migration, ordered before its dependents |
| `procurator/api.nix`, `worker.nix` | The app services: command, packages, ports, volumes, secrets, env |
| `procurator/db.nix`, `cache.nix` | postgres 16 and redis as ready-made services |
| `procurator/default.nix` | Imports the above and places every service in one VM, `vms.all` |

What `mkSystem` gives: references between files
(`config.services.db.host`, `.ports.<p>.port`), ports assigned by Nix
(20000+), names `<svc>.<env>.shop.internal` in the VM's `/etc/hosts`,
volumes from services (`api-uploads`, `db-data`), and every schema error
reported at once.

## Use it

From the repository root:

```sh
# Validate the definitions (fails on invalid declarations)
nix build ./examples/shop#check

# Boot the local environment's `all` VM: no network, only /dev/kvm needed
STATE_DIR=./shop-state SERIAL=file=shop-serial.log \
  nix run ./examples/shop#all
# watch the services come up
tail -f shop-serial.log
```

Only one VM works for now: splitting the services across VMs needs
networking between them, which the model does not wire yet. Delete
`STATE_DIR` to drop postgres's data.

## Deploy it

The same loop as `examples/hello-python` ("Try the whole loop"): start
terminals 1 to 3 there (the monolith, `nix run .#dev-worker-1`, the
console), then run this in terminal 4, from the repository root. It
creates `dev/shop` in project `demo`, pushes the shop, and deploys the
prod release to `worker-1`.

```nu
let repohub = "http://127.0.0.1:8083"
let ci = "http://127.0.0.1:8082"
let json = "Content-Type: application/json"

# 1. The repo, public (anyone reads its runs and pages).
curl -s -H $json $"($repohub)/users" -d '{"username":"dev"}'
curl -s -H $json $"($repohub)/dev/projects" -d '{"name":"demo"}'
curl -s -H $json $"($repohub)/dev/demo/repositories" -d '{"name":"shop"}'
cargo run -q -p repohub -- --config dev/repohub.toml repo visibility dev shop public

# 2. Fill it with this example, `procurator` locked to this checkout.
let src = (nix flake metadata --json . | from json | get path)
let work = "/tmp/procurator-dev/work/shop"
git clone -q /tmp/procurator-dev/git/dev/shop.git $work
cp -r ...(glob examples/shop/*) $work
cd $work
git checkout -q -b main
git add -A
nix flake lock --override-input procurator $"path:($src)"
git add -A
git -c user.name=dev -c user.email=dev@example.org commit -qm "shop"

# 3. Push and queue the run (on a real install the git hook queues it).
#    The first run builds the VM (a few minutes) and uploads its closure.
git push -q origin main
let run = (curl -s -H $json $"($ci)/api/runs" -d ({repo: "dev/shop", commit: (git rev-parse HEAD | str trim), ref: "refs/heads/main", pusher: "dev"} | to json) | from json)
while ((curl -s $"($ci)/api/runs/($run.id)" | from json | get status) in [queued running]) { sleep 5sec }
curl -s $"($ci)/api/runs/($run.id)" | from json | get status          # passed
cd -

# 4. The worker downloads the VM from the cache and boots it. Then the
#    shop answers through the worker's ingress, by host
#    (<service>.<environment>.<system>.<ingress domain>):
curl -s -H 'Host: api.prod.shop.apps.local' http://127.0.0.1:18101/health
```

What to look at once it runs:

| Where | What |
|---|---|
| http://127.0.0.1:8083/dev/demo/shop/-/runs | runs: commit, branch, tags, checks, run and queue time with deploys marked |
| …/shop/-/runs/<id> | a run: each check's output paths (`.drv` under "derivation"), cache uploads, the deploy |
| …/shop/-/deployments | now: VM `all` on `worker-1`, health per service, requests; generations, events |
| …/shop/-/services/api | the api: health check results, CPU, memory, network, requests and latency through the ingress, its log lines |
| …/shop/-/cache | hits and misses of the caches it pushed to, uploads by run |
| http://127.0.0.1:8083/dev/demo/-/map | the five services, what depends on what, where each runs and how it is |
| http://127.0.0.1:8083/dev/demo/-/insights | deploy frequency, lead time, change failure rate, time to restore, CI numbers |
| http://127.0.0.1:8095/placement | the console: where the VM should run and how long it has been in its state |

Health checks run inside the VM (`healthcheck` in `procurator/api.nix`,
`db.nix`) every `interval_secs`. The guest streams its journal to the
worker, which keeps the newest part as the VM's logs. A check that fails
turns `retrying`, then `failing` after `retries` failures in a row; the
deployments page then lists a `health_failing` event and insights count the
deploy as failed.

Start over: stop the monolith and the worker, delete `/tmp/procurator-dev*`
and `~/.local/state/procurator/dev-worker-1*`.
