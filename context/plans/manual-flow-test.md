# Plan: manual test of the whole flow, push to deployment

The user, 2026-12-01: test the whole flow by hand, from push to deployment, and mark what is missing and what is broken. Missing tasks are added after the test (T09).

## Scope
- **In:** the `cargo run` monolith (`dev/procurator.toml`), three workers of different sizes: worker-1 on the host (`dev/worker.json`, root, `br0`), worker-2 and worker-3 in QEMU (`nix run .#dev-worker-2`, `-3`, own stores; sizes in `devWorkers`, `flake.nix`), the console (`dev/console.toml`), the `shop` example (format 2), and `hello-python` (format 1) as a second app.
- **Out:** the NixOS dev cluster (automated, passes), QEMU `dev-worker-1` (the no-root stand-in for the host worker), fixing anything during the test. A fix waits for T09 unless it blocks the next step; then it is logged as a finding and fixed with the user's go-ahead.
- **Steps source:** `examples/hello-python/README.md` ("The whole loop on your machine"), `examples/shop/README.md` ("Deploy it"), `context/dev/local-dev.md`. Where the docs are wrong or missing a step, that is a finding too (kind `docs`).

## How to record
- Each task's steps are marked as they run: `ok`, `broken`, `missing`, `friction` (works, but hard), `docs` (the docs are wrong or silent).
- Everything not `ok` goes in **Findings** below, with an ID `F01..`, the task, the kind, what happened, and evidence (command, output, page, log line).
- A task is done when every step has run, or was blocked by a finding it names.

## Known before testing (not to log again)
- No git server hook in dev: the run is queued by hand with `POST /api/runs`.
- No auth on queuing runs (`hook_token_sha256` unset); access control is open.
- Placement is manual: the release's `worker` field (system-model T08).
- No `pcr cp` CLI (system-model T11).
- The control plane keeps everything in memory; after its restart a worker can delete all its VMs (system-model T09, `console/console.md`).
- A split of the shop's services across VMs needs networking between VMs, not wired.

## Tasks

- [ ] T01: `Clean start and preflight` (status:todo)
  - Steps:
    - Stop leftovers: `pgrep -x procurator`, `pgrep -x worker`, `pgrep -x console`, `pgrep -f qemu`; free ports 7001, 7101, 8081–8083, 8095, 8443, 18101.
    - Host worker: `br0` at 10.0.0.1, `worker/tests/data/dev-tls/` present, `cloud-hypervisor` on `PATH`.
    - Memory: the QEMU workers take 3 + 6 GiB; check `free -g` leaves room for the host worker's VMs (shop: 2 GiB).
    - Start over: `rm -rf /tmp/procurator-dev /tmp/procurator-dev-*` and `~/.local/state/procurator/dev-worker-{2,3}*`; `sudo` for the host worker's files under `/tmp/procurator-dev/worker/`.
    - Nested KVM: `/sys/module/kvm_{intel,amd}/parameters/nested` is `Y`/`1`.
    - Dev shell has `nix-eval-jobs`.
  - Done: a clean state, nothing listening on the dev ports.

- [ ] T02: `Start the services` (status:todo)
  - Steps:
    - Terminal 1: the monolith, `tee /tmp/procurator-dev-monolith.log`.
    - Terminal 2: the host worker, `cargo build -p worker` then `sudo env PATH="$PATH" ./target/debug/worker dev/worker.json`.
    - Terminals 3 and 4: `nix run .#dev-worker-2`, `nix run .#dev-worker-3`; each boots and polls `10.0.2.2:7001`.
    - Terminal 5: the console on `dev/console.toml`.
  - Expected: the console at http://127.0.0.1:8095 shows generation 0 and `worker-1` to `worker-3` healthy, each with its own size; repohub answers on 8083, CI on 8082, cache on 8081.
  - Note: first boot time of the QEMU workers (each rebuilds its store image).

- [ ] T03: `Repo and tokens` (status:todo)
  - Steps:
    - Create user `dev`, project `demo`, repo `shop` (repohub HTTP), set it public (repohub CLI).
    - Mint cache write tokens: the CI's netrc (`/tmp/procurator-dev-ci.netrc`) and yours.
    - Browse http://127.0.0.1:8083/dev/demo/shop.
  - Check: the shop README's "Deploy it" relies on the hello-python steps for the tokens; does the deploy work without the CI's netrc?

- [ ] T04: `Push and CI run` (status:todo)
  - Steps:
    - Clone, fill with `examples/shop`, lock `procurator` to this checkout, commit on `main`.
    - Push, queue the run, wait.
    - `GET /api/runs/<id>`, `/checks`, `/log`.
    - Pages: `…/shop/-/runs`, `…/shop/-/runs/<id>` (checks, outputs, cache uploads, the deploy).
  - Expected: run `passed`, every check listed, the deployment's closure pushed to the cache, the log ends with the deploy.
  - Note: run duration, and whether live logs stream on the run page while it runs.

- [ ] T05: `Deployment lands` (status:todo)
  - Steps:
    - Console: generation 1 at the commit, VM `all` desired on `worker-1`, then running (`/placement`).
    - Worker-1 (host): log `/tmp/procurator-dev-worker.log`; it boots the VM from the host store, where the CI built it.
    - The same release with `worker = "worker-2"` (then worker-3): it substitutes from `http://10.0.2.2:8081/public` (ssh `-p 2224 root@127.0.0.1`, password `dev`), boots, answers on `127.0.0.1:18102` (`18103`).
    - Ingress: `curl -H 'Host: api.prod.shop.apps.local' http://127.0.0.1:18101/health`.
  - Expected: health answers ok; time from run passed to VM running is noted.

- [ ] T06: `What the pages show` (status:todo)
  - Steps, each page against what the shop README promises:
    - `…/shop/-/deployments`: VM, worker, health per service, requests, generations, events.
    - `…/shop/-/services/api`: health results, CPU, memory, network, requests and latency, log lines.
    - `…/shop/-/cache`: hits, misses, uploads by run.
    - `…/demo/-/map`: the five services, dependencies, where and how each runs.
    - `…/demo/-/insights`: deploy frequency, lead time, change failure rate, time to restore, CI numbers.
    - Console: map, machine, VM, sources pages.
  - Also: is anything shown that is wrong, empty, or missing to understand what happened?

- [ ] T07: `Second commit` (status:todo)
  - Steps: change `shop/api.py` (visible in a response), commit, push, queue.
  - Expected: only what changed is built; generation 2; the VM is replaced; the new response through the ingress; insights count two deploys and a lead time.
  - Note: downtime during the replacement.

- [ ] T08: `Failure paths` (status:todo)
  - Steps:
    - A failing check (break a test): run `failed`, no deploy, generation stays.
    - A failing health check (e.g. stop redis in the VM over the worker): `retrying`, then `failing`; a `health_failing` event; insights count a failed deploy; recovery when it is back.
    - Restart the worker VM: it comes back, polls, the VM is running again.
    - Restart the monolith: what survives (runs, repos, cache, generations), what the worker does (known bug above: note, don't relog).
    - `hello-python` (format 1) through the same flow, on the same worker, next to the shop.

- [ ] T09: `Triage the findings into tasks` (status:todo)
  - With the user: each finding is a new task (in `system-model.md`, `ci-service.md`, or a new plan), a docs fix, or dropped. Docs fixes can be done here.
  - Done: every finding has an outcome written next to it.

- [ ] T10: `Validation and cleanup` (status:todo)
  - Docs and `context/dev/local-dev.md` match what ran; `context-map.md` Current Work updated; this plan becomes disposable once its findings are moved.

## Findings

| ID | Task | Kind | What | Evidence | Outcome |
|---|---|---|---|---|---|
