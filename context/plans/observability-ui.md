# Plan: format 2 releases and the observability UI

The user asked on 2026-12-01 to "make everything" in [../specs/observability-ui.md](../specs/observability-ui.md), format 2 first.

This plan takes over these system-model tasks:
- T03–T06, as T01 here;
- T10, as T02;
- T07, as T03.

[system-model.md](system-model.md) points here for them.

## Decisions taken to start (2026-12-01; the user can still reverse them)
- **D1 · Schema:**
  - Format 2 is built from the working prototype's schema (`services`, `vms`, `dependsOn`, `healthcheck` in `nix/lib/system/`), not from the spec's C4 names (`model.containers`, `deployment.<env>.nodes`).
  - The release's `model` section is derived from it: services, the VM each runs on, ports, health checks, relationships (`dependsOn`).
  - C4 extras (people, external systems, descriptions) can be added later as optional metadata.
  - **Why:** the prototype runs the shop today. The spec's names were never approved (T03 in review).
- **D2 · Reads over Cap'n Proto (the user, 2026-12-01):**
  - No HTTP API on the control plane. Readers call `Master`: `getClusterStatus` (filled: per worker host metrics, every desired or reported VM, the deploying repo and run) and the history calls `getGenerations`, `getEvents`, `getWorkerSeries`, `getVmSeries` (types in `commands/schema/history.capnp`).
  - Repohub has a Cap'n Proto client (`repohub/src/adapters/control_plane/`): a thread with a `LocalSet` owns the connection; axum handlers send it calls over a channel. Config: `control_plane_addr`.
  - **Why:** the user asked for it; one protocol to the control plane. A first HTTP API (axum, `/api/...`) was built and removed the same day.
- **D3 · Real heartbeat metrics:** the worker sends real VM and host metrics in `pushData`, which today are zeroed. The metrics module stores rollups of them.
- **D4 · Health checks run in the guest:** the declared tests are shell commands needing the service's env and tools, so a timer per service runs them in the VM and logs the result as journal fields; the guest agent streams the journal over vsock; the worker reads results from it. One channel for logs (T07) and health.
- **D5 · App ingress on the worker (the user, 2026-12-01):** a plain HTTP listener (`ingress_addr`) routes by Host `<service>.<env>.<system>.<domain>` to the VM's IP and the service's declared port from the release model, counting requests per service and path. No TLS yet.
- **D6 · Access (the user):** a service's pages, metrics and app logs are visible to whoever can read the repo.
- **D7 · Charts (the user):** a small pinned JS chart library in repohub.
- **D8 · Hexagonal reads (the user):** repohub defines ports for the CI and the cache; the monolith plugs in adapters that call `ci_service` and `cache` directly (no HTTP), a standalone repohub uses HTTP adapters with URLs in its TOML. The control plane stays behind Cap'n Proto (D2).

## Tasks

- [x] T01: `Release format 2 from mkSystem, with the model` (status:done 2026-12-01)
  - Scope: In —
    - `nix/lib/system/release.nix`: `releases.<env>`, a JSON file (version 2):
      - `system`, `environment`;
      - `vms[]` with `id`, `worker`, `labels`, `kernel`, `initramfs`, `cmdline`, `storeDisk`, `volumes[{name,sizeMiB}]`, `cpus`, `memoryMiB`;
      - `model`, with `services[{name, vm, kind, use, ports{}, health}]` and `relationships[{from,to}]`.
    - `mkSystem` outputs `releases`.
    - The shop's flake exposes `procuratorRelease`.
    - `nix/tests/system-release.nix`: a pure-eval check of the JSON shape.
  - Out — CI, the control plane and the worker.
  - Done when: `nix build ./examples/shop#procuratorRelease.prod` gives the JSON and the eval test passes.
  - Evidence (2026-12-01):
    - **Code:** `nix/lib/system/release.nix`. `mkSystem` returns `releases.<env>` (a `writeText` file) and `releaseData.<env>`. The VM fields reuse `mkVm`'s `hypervisor` data.
    - **Build:** the shop's prod release built (`procurator-release-shop-prod.json`):
      - VM `all` with a read-only store disk and volumes `api-uploads` (64 MiB) and `db-data` (512 MiB);
      - 5 services with ports and health checks, 7 relationships.
    - **Check:** `checks.x86_64-linux.system-release` (`nix/tests/system-release.nix`, two VMs, eval only) passes.
    - **Shop flake:** `procuratorRelease` (all environments) and `procuratorDeployment = releases.prod`, plus `procurator.nix`. Its `procurator` input is now `github:lucas-montes/procurator`, with nixpkgs following it, like hello-python, because the CI can't resolve `path:../..`.

- [x] T02: `Worker boots format 2 VMs` (status:done 2026-12-01; was system-model T10)
  - Scope: In —
    - The VM spec carries several disks, each with read-only, serial and volume fields.
    - The store disk is used in place from `/nix/store`, read-only, with no copy.
    - Each volume is a sparse raw file under `<state_dir>/volumes/<vm>/<name>.img`, created at `sizeMiB` on first use and kept across restarts. It is attached with the serial `<name>`.
    - Format 1, a single copied disk, still works.
  - Done when: the shop's `all` VM boots on a worker, and postgres data survives a VM restart.
  - Verify: worker unit tests; by hand on `dev-worker-1`.
  - Evidence (2026-12-01):
    - **Schema:** `ch.capnp` `DiskConfig` gains `role`, `readonly`, `serial`, `sizeMiB`. A format 1 spec's one disk reads as root.
    - **Worker:**
      - `ch/dtos.rs` `read_disk` checks each disk (volume serial 1-20 of `[A-Za-z0-9_-]`, size > 0, at most one root).
      - `ch/factory.rs` `prepare_artifacts`: root is copied; store is used in place (substituted if missing); volume is `<state_dir>/volumes/<vm key>/<serial>.img`, sparse, created once. A VM key that isn't a plain name is refused.
      - `Handle` keeps `Option<PathBuf>` for backups.
    - **Health:** `Handle::health` reads `/proc/<pid>/stat` (gone or zombie means failed; it was a stub that always passed). On failure the supervisor logs change `vm_failed`, deletes the VM and forgets the applied generation (`AppliedGeneration::forget`), so the next poll recreates it.
    - **Tests:** worker 69, including store in place, volume kept with its data, bad serials, a path-like VM key, zombie detection, and a failed VM dropped and the generation forgotten.
    - **By hand** on `dev-worker-2` (isolated store): the shop booted from the release; `/health` showed postgres, redis, the uploads volume and the secret. After a full reboot of the worker VM, `db_jobs` was 250. After killing cloud-hypervisor: `vm_failed`, then `vm_deleted`, then `vm_created` within 1 s, and `db_jobs` was 252. Redis, which has no volume, started from 0.
    - **Known:** the VM's IP can change across worker restarts (the lease database keeps the old one), so `dev-worker`'s forward to `10.0.0.2:8000` can miss it.

- [x] T03: `Format 2 through CI and control plane` (status:done 2026-12-01, labels deferred to T05; was system-model T07)
  - Scope: In —
    - The CI evaluates `procuratorRelease.<env>`, or `procuratorDeployment` for format 1.
    - It validates the release, pushes its closure, and delivers it.
    - The control plane encodes multi-disk VM specs and labels each desired VM with `system`, `environment`, `repo`, `commit` and `services`.
    - The dev loop deploys the shop.
  - Done when: the shop deploys end to end from a push, like hello-python.
  - Evidence (2026-12-01):
    - **CI:** `domain/deploy.rs` `Deployment::parse` reads version 1 or 2 from the one attribute `procuratorDeployment`; a repo points it at the release it deploys. Version 2 keeps `disks`, `labels`, `services` and the `Release` (system, environment, model). It checks that the worker is pinned, the disks are valid, model services refer to real VMs, and relationships refer to known services. Tests: ci_service 102.
    - **Control plane:** `embedded.rs` `ImageDisk` and `VmImage::with_disks`, encoded with role, readonly, serial and size. Tests: control_plane 35.
    - **Monolith:** `src/deploy.rs` maps release VMs to `ImageDisk`s.
    - **Push fix:** both `nix copy` calls pass `narinfo-cache-positive-ttl 0` (`FRESH_CACHE_LOOKUPS`). Before, a cache wiped or replaced at the same URL never got paths Nix remembered it having (glibc and others), and the worker couldn't substitute the store image.
    - **End to end:** push the shop, then run 3 passed, pushed the deployment's closure (462 paths, 0 missing from the cache) and deployed generation 1 to worker-2, which booted it (see T02). Test state was under `~/.cache/procurator-e2e`, with the dev configs copied.
    - **Not done here:** VM labels (repo, commit, system, services) on desired VMs move to T05.

- [x] T04: `CI records: deployments, push results, run summaries` (status:done 2026-12-01)
  - Scope: In —
    - **Stored on runs:** push results (cache, paths, closure size).
    - **Deployment records:** run, repo, commit, release path, model, generation returned by the control plane, delivery outcome.
    - **APIs:**
      - `GET /api/repos/{o}/{n}/deployments`
      - `GET /api/deployments/{id}`
      - check counts in the run list.
  - Evidence (2026-12-01):
    - **Domain:** `ci_service/src/domain/record.rs` has `PushRecord`/`PushKind`, `DeploymentRecord`/`DeliveryState`.
    - **Store** (`RunStore`): `record_push`, `pushes`, `deployments` and `check_counts`.
      - **SQLite:** a new `pushes` table. Deployments are read from the outbox (`deliveries` of kind `deploy`, joined on runs by repo, ids descending), so a delivery and its record can't disagree.
      - **Memory:** tracks delivery state and last error.
      - The store contract covers both.
    - **Pipeline:** each push, built or closure, is recorded with paths or the error.
    - **Service:** `pushes`, `deployments` and `check_counts`, behind the same access checks as runs.
    - **HTTP:**
      - the run list includes `checks` (count per status);
      - `GET /api/runs/{id}/pushes`;
      - `GET /api/repos/{o}/{n}/deployments` (`before`, `limit`), with the whole deployment: VMs, and for a release its system, environment and model.
    - **The generation** each deployment produced is not stored here. The control plane knows it, keyed by run (its deploy event carries repo, run and commit), and serves it in T05.
    - **Tests:** ci_service 102.
    - **Live** against the test monolith: run 4 listed `{"cached":2}`; its pushes listed the closure (462 paths); deployments listed 3 deliveries of `shop`/`prod`, each with VM `all` on worker-2, 5 services and 7 relationships.

- [x] T05: `Control plane read API and metrics module` (status:done 2026-12-01)
  - Scope: In —
    - **Worker:** sends real host and VM metrics in `pushData`.
    - **Metrics module** (`control_plane/src/metrics/`): its own SQLite store and retention config (resolutions and durations in TOML), rollups per worker and VM, health and failure events.
    - **Reads** (D2): status and history through `Master`; repohub's client.
  - Progress (2026-12-01):
    - **Done (a):** real heartbeat metrics.
      - `common.capnp`: `RunningVm.ip`; `VmMetrics.cpuMs/diskReadBytes/diskWriteBytes` (cumulative); `WorkerMetrics.memTotal/memAvailable/load1/cpus`.
      - The worker fills them from `Handle::stats`, `Handle::ip` and `metrics::host` (`heartbeat.rs`, `pull.rs`).
    - **Done (b):** `control_plane/src/metrics/`.
      - `config.rs` (`[metrics] database`, `[[metrics.retention]] resolution_secs, keep_secs`), `sample.rs`, `store.rs`, `recorder.rs`.
      - **Store:** `samples` per tier and bucket (last heartbeat wins), `generations` (repo, run, commit, intent), `events`. `prune` drops by tier; reads pick the finest tier that covers the range.
      - **Recorder:** an mpsc handle (`Recorder::spawn`) and a writer task, so the node never waits on disk.
      - Store tests pass.
    - **Done (c):**
      - `ObservedReport::with_samples` (`VmSample`, `HostSample`) is filled by `server.rs` from the wire.
      - **Node:** `Node::with_recorder`. `handle` records generations (`Deploy` with repo and run; `PublishState` without) only when the generation changes. `record` emits events (`worker_seen`, `vm_started`, `vm_failed`, `vm_recovered`, `vm_gone`) and hands the heartbeat to the recorder.
      - `ClusterSnapshot` carries the deploying repo and run (`with_origin`).
      - **Reads:** `server.rs` writes the snapshot into `ClusterStatus` (`write_cluster`) and answers the history calls from the store (each row type has `write`).
    - **Done (d):**
      - **Config:** `[metrics]` (validated); `start()` and the standalone `main` open the store, spawn the recorder and hand the store to the server (`Server::with_history`).
      - **Repohub:** `ControlPlane::spawn(addr)` with `status`, `generations`, `events`, `worker_series`, `vm_series`; `control_plane_addr` in its TOML (`dev/repohub.toml`: 127.0.0.1:7001; NixOS `services.procurator.repohub.controlPlaneAddr`).
      - `dev/control-plane.toml`: metrics at `/tmp/procurator-dev-metrics.db` with tiers 60 s/7 d and 3600 s/90 d.
      - **NixOS module:** `services.procurator.control-plane.metrics.{enable,database,retention}`.
  - Evidence (2026-12-01):
    - **Tests:** control_plane 38, including bucket, retention and tier choice in the store, the server round trip (a VM row in `getClusterStatus`; `getEvents` without `[metrics]` answers err), and the node test (deploy, two heartbeats running then failed: the snapshot's origin, VMs and host, events `worker_seen`, `vm_started`, `vm_failed`, the generation's run). Clippy: no new findings. `nixos-control-plane-fast` still passes. worker 69.
    - **Repohub client** (`repohub/tests/control_plane_client.rs`, against `control_plane::start`): status with origin and a pending VM, generations, empty events and series; an absent control plane answers `Unreachable` twice (redial). repohub 13 + 2.
    - **Live** (test monolith, shop on worker-2 with the rebuilt worker): (checked on the HTTP API before D2 changed; the same data now goes over `Master`)
      - `/api/status`: generation 1 from `dev/shop` run 5, VM `all` running with its IP, uptime, CPU ms, RSS, network and disk counters, and host memory, load and CPUs;
      - `/api/metrics/vms/worker-2/all`: points per minute;
      - `/api/events`: `worker_seen` and `vm_started`;
      - `/api/generations`: generation 1 with its run and release path.
    - **Not covered:** VM labels (system, services) on desired VMs. Repohub gets them from the CI deployment record, which holds the whole release.

- [x] T06: `Worker: health checks and request metrics` (status:done 2026-12-01; app ingress D5, `../worker/ingress.md`; live: 17 requests, 2 5xx counted through `api.prod.shop.apps.local`)
  - Scope: In —
    - Each service's declared health check runs (D4: in the guest, reported over the guest channel shared with T07).
    - The public proxy counts requests, statuses and latency per VM and endpoint.
    - Both go into heartbeats, and from there into the metrics module.
  - Progress (2026-12-01): code and tests done (see `../worker/pull-reconcile.md` "Guest channel", `../control-plane/node-state.md`). worker 78, control_plane 38 (node test: `health_failing` event, request series).
  - Live (2026-12-01, run 6 of `dev/shop` on dev-worker-2 rebuilt from this tree): `getClusterStatus` via repohub's client showed VM `all` running with `api passing` (its /health JSON as output) and `db passing` (`localhost:5432 - accepting connections`); events `worker_seen`, `vm_started`. A failing check was not provoked live (covered by the node test).
  - Open (needs the user): app traffic does not pass through the worker's proxy (JWT-gated, port 4096); request metrics for apps need an app ingress (D5, not decided).

- [x] T07: `App logs through the worker` (status:done 2026-12-01; the page itself is T09)
  - Scope: In —
    - The guest forwards its journal over vsock (a NixOS module in `mkVm`).
    - The worker keeps the last N MB per VM (configurable) and serves it.
    - Repohub reads it.
  - Progress (2026-12-01): `guest-agent.nix`, `worker/src/guest/` (buffer, channel, parser; tests), `Worker.readLogs`, repohub `ClusterClient::logs` (`worker_addrs` in its TOML; dev forwards 7100+n).
  - Live (2026-12-01): `ClusterClient::logs("worker-2", "all")` read 690 journal lines from the worker (app lines such as `api listening on :20000`, its access log, the health results); `dropped = false`.

- [x] T08: `Cache: counters and owner stats` (status:done 2026-12-01)
  - Scope: In —
    - Hit and miss counts per cache, in time buckets with configurable retention.
    - A stats endpoint the cache's owner can read with their token.
  - Evidence (2026-12-01):
    - **Counting:** `Service` keeps atomic counters per cache (narinfo hit/miss, upload count and NAR bytes), so a lookup is never an index write. `flush_stats` adds them to every tier's current bucket (`Index::add_stats`, upsert-add) and prunes past `keep_secs`. `application::maintain` runs GC and the flush, used by the cache binary and the monolith.
    - **Reading:** `Service::stats(who, cache, since)` needs write access (the owner); picks the finest tier covering the range. HTTP: `GET /_api/v1/caches/{cache}/stats?since=`.
    - **Config:** `[stats] flush_secs`, `[[stats.retention]] resolution_secs, keep_secs` (`dev/cache.toml`; NixOS `services.procurator.cache.stats`, defaults 60 s/7 d and 1 h/90 d).
    - **Tests:** cache 42 + http 7; the index contract (memory and SQLite) covers add, per-tier reads and pruning; a use-case test counts 2 hits, 1 miss, 1 upload of 5 bytes, refuses anonymous and read-only tokens, and prunes after retention. `nixos-cache-fast`, `nixos-monolith-eval` pass.
    - **Not covered:** hit rate per worker (lookups carry no worker identity) and download time per deploy.

- [x] T09: `Repohub pages` (status:done 2026-12-01; `../repohub/delivery-pages.md`; tests: repohub delivery_pages + insights; live: all 8 pages 200 with data on the shop)
  - Scope: In —
    - Clients for the CI and cache APIs (URLs in repohub's TOML). The control plane's Cap'n Proto client exists (`repohub/src/adapters/control_plane/`, D2); the pages create it from `control_plane_addr`.
    - **Pages:**
      - runs and run: commit, tags, output paths, `.drv` under details;
      - deployments;
      - project service map: declared edges and placement overlay;
      - service: metrics, health, logs;
      - insights: DORA and adjacent;
      - cache.
    - Templates moved onto the `ui/` components.

- [x] T10: `Console: overview, placement, VM origin` (status:done 2026-12-01; console test 13, `nixos-console-fast`; not checked in a browser)
  - Scope: In —
    - A "needs attention" list, with time in each state.
    - A placement page, replacing Units.
    - The VM page's origin (repo, run, commit), with a link to repohub.

- [x] T11: `Dev loop and docs for format 2` (status:done 2026-12-01)
  - Scope: In — the shop through the full local loop: README steps, dev configs (retention defaults, API addresses), the dev cluster with format 2.
  - Evidence (2026-12-01):
    - **Docs:** `examples/shop/README.md` "Deploy it" (nushell steps, the pages to look at); root README ports (ingress 18100+n, worker API 7100+n); dev configs (`[insights]`, `[stats]`, `worker_addrs`, `repohub_url`).
    - **Dev cluster:** `app.nix` is a format 2 system with a health check; the test also checks the ingress by host, repohub's health, request count, service page and map. Passes with KVM (`../dev/local-dev.md` §3).
    - **Found by it:** a service's own tools shadowed the health script's (busybox `logger` has no `--journald`), so no result was ever recorded: the script now calls its tools by store path (`nix/lib/system/vm.nix`). The worker now puts cloud-hypervisor's stderr in its error.

- [x] T12: `Validation and cleanup` (status:done 2026-12-01)
  - Scope: every task's checks, context matching the code, unused code removed.
  - Evidence (2026-12-01):
    - **Tests:** every crate passes, `autonix` included (46): its 7 failures were a real bug, `Scan` walked directories in `read_dir` order; entries are now sorted (`autonix/src/repo/scan.rs`) and the tests expect path order.
    - **Lints:** `cargo fmt --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings` are clean under clippy 1.99 (nixpkgs) and 1.100 (rustup), across every crate. Mostly mechanical (`--fix`, `# Errors` docs, asserts that print the value); structural exceptions are `allow`s with a reason (test fakes, one-statement-per-table schema, wiring types without aliases).
    - **`rust-lints` check:** it ran cargo in the sandbox without crates and could never pass; it now builds in the sandbox with crates vendored from Cargo.lock (crane's `cargoClippy` since 2026-12-02, [decisions/nix-crane.md](../decisions/nix-crane.md)) with `cargo fmt --check` first. Passes.
    - **Compatibility:** code must build with nixpkgs' rustc (1.99): `Option::map_or_default` (1.100) is not used.
    - **Flake checks:** all fast checks, `system-release`, `vm-eval`, `rust-lints` pass; `nixos-dev-cluster` passes with KVM.
    - **Committed:** decision records, `context/dev/` and `dev/*.toml` (6516688, f86e1a9).
