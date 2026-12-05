# Observability UI: what the console and repohub show

Status: built 2026-12-01 (its plan was deleted 2026-12-04): repohub delivery pages (`../repohub/delivery-pages.md`), console overview/placement/origin, health checks and logs through the worker, the worker ingress, cache stats. Open: observed traffic between VMs (below). Screens drawn so far: https://claude.ai/artifact/M6MV4AF93dcZkdEirUGdRT (drawn before the service map and metrics requirements below).

Related decisions:
- [../decisions/repohub-services-ui.md](../decisions/repohub-services-ui.md): the split between the two apps.
- [../decisions/ui-design-system.md](../decisions/ui-design-system.md): the look, "Ledger" (`ui/`).

## Split

| App | For | Shows | Built from |
|---|---|---|---|
| Console | operators | the control plane, workers and VMs **now**: generations, placement, health, the messages between them | service logs, live only, no history |
| Repohub | a project's developers | code (commits, tags), CI, the cache, deployments, a **service map**, service health, metrics with history | the services' own APIs |

The two link through a deployed VM: repohub → the console's VM page, and the console's VM page → the repo, run and commit that deployed it.

## Repohub requirements

### Code and build identifiers (user, 2026-12-01)
- **Per run:** the commit id (short, copyable full), the branch, and the git tags on that commit.
- **Per check:** the output store path(s), copyable. The `.drv` path sits behind a "details" toggle.
- **Not in scope yet:** closure sizes and diffs between runs, which the user didn't choose. They may come later.
- **Data:**
  - The CI stores each check's `.drv` and output paths, so those exist.
  - Tags come from repohub's bare repo (`git tag --points-at <commit>`).

### Service map (user, 2026-12-01)
- **Scope:** one project. A project is repohub's grouping (`dev/demo`), so it covers the services of all its repos.
- **Nodes:**
  - The system model's containers (services), external systems and people (`model` in `procurator/system.nix`).
  - Each container instance is placed on its VM (a deployment node) and that VM's worker.
- **Edges, declared first:** `model.relationships` (from, to, technology, port).
- **Edges, observed later:** real traffic overlaid on the declared edges, starting with what the worker's proxy sees. Traffic between VMs needs new instrumentation.
- **Overlay per node:** what is deployed (generation, commit), where (worker, VM, IP), load, errors and health. Each edge gets request rate and errors once traffic is observed.
- **Depends on:**
  - **The model reaching the services:** the system model must be published with the release. The format 2 releases that carried it were deleted on 2026-12-04, along with the Nix that built them; a later project-infra plan replaces them.
  - **Repo ↔ service mapping:** which repo a container comes from. For a single-repo system it is the repo itself. Multi-repo systems are in the system-model backlog.

### Per-service data (user, 2026-12-01: all four)
| Data | Source | Status |
|---|---|---|
| VM metrics: CPU, memory, network, disk | worker heartbeats → the control plane's metrics module | built |
| Request rate, 4xx/5xx, latency | the worker's ingress (by Host) and JWT proxy | built; covers traffic through the worker |
| Health checks | the release's `health`, run in the guest, reported over the guest channel | built |
| App logs | the guest's journal → vsock → its worker (newest `guest_log_bytes`), read with `Worker.readLogs` | built |

### Metrics groups (user, 2026-12-01: all, "all DORA metrics and adjacent can be useful")
- **Delivery (DORA):**
  - Deployment frequency: generations per repo or project per week.
  - Lead time for changes: commit or push → VM running.
  - Change failure rate: deploys followed by a failure.
  - Time to restore: failure detected → healthy again.
  - Deploy markers on every time chart.
- **CI efficiency:** run duration trend, queue wait, flaky checks (passed on a rerun), cached vs built ratio, slowest derivations, run success rate.
- **Runtime reliability:** VM restarts and crash loops (`vm_start_failed`), boot time, out-of-memory kills, volume disk fill, TLS certificate expiry on public endpoints.
- **Capacity and cache:**
  - CPU and memory requested by VMs against each worker's total (headroom).
  - Bytes and time each deploy spent downloading from the cache.
  - Cache hit rate overall and per worker, and quota pressure.

### History (user, 2026-12-01)
- **Each service keeps its own rollups** in its SQLite database and serves them over its API. Starting proposal: per minute for 7 days, per hour for 90 days. There is no separate time-series database.
- **Repohub reads them** the same way it reads everything else.
- **The console stays live only.**

### Pages
These are the drawn screens plus what the requirements above add.
- **Project:** the service map (new) and a board of the project's repos.
- **Repo:** latest run per branch (with tags), what's deployed, cache.
- **Runs:** commit, tags, branch, pusher, status, checks summary.
- **Run:** checks with output paths (`.drv` under details), logs, the cache push, the deploy.
- **Deployments:** now (VM, worker, state, IP) and history by generation.
- **Service (new):**
  - Placement and health.
  - Metrics: VM, requests and errors, health checks, over time with deploy markers.
  - App logs.
- **Insights (new):** the DORA and adjacent metrics for the project.
- **Cache:** per owner. Usage, hits and misses, uploads by run.

### Settled on 2026-12-01 (user)
- **VM metric history:** the control plane keeps it, in a **separate module** with its own storage and API, so it can be split into its own service later. It is fed by the heartbeats the control plane already receives. Repohub reads it there.
- **Retention:** configurable per service (resolution and duration in each service's TOML), not fixed in code.
  - **Defaults:** until someone chooses otherwise, per minute for 7 days and per hour for 90 days. They live in the `dev/` and NixOS configs, never as code constants ([../decisions/dev-configs.md](../decisions/dev-configs.md)).
- **A failed deploy** (change failure rate, time to restore) is any of:
  - a VM of the new generation `failed`, or still `missing` after a grace period;
  - a declared health check failing after the deploy;
  - the proxy's 5xx rate over a threshold within a window after the deploy;
  - a later deploy back to an older commit (rollback).
  - Grace period, threshold and window are config too.
  - **Restored:** all of the above clear again: VMs running, checks passing, error rate under the threshold.
- **Order:** format 2 first. Releases must carry the system model (system-model plan T06, then T07) before the service map and service pages. Run, deployment and metrics pages follow.

## Open questions
1. **Observed traffic between VMs:** proxy every VM-to-VM connection through the worker, or measure on the worker's bridge (conntrack, eBPF). Only needed for the "observed" edge stage, after the declared map.
