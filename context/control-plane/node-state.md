# Control Plane Node State

In-memory desired-state store behind the `Master` RPC surface. Implemented
slice: `NodeState` + channel loop in `control_plane/src/node.rs`, message
types in `control_plane/src/dto.rs`, explicit placement in
`control_plane/src/scheduler.rs`, storage in `control_plane/src/store.rs`,
inventory in `control_plane/src/registry.rs`, file loading in
`control_plane/src/config.rs`.

Worker poll + heartbeat run against this surface (`worker/src/pull.rs`,
`worker/src/heartbeat.rs`); cross-crate e2e lives in `worker/src/e2e.rs`.
Not yet wired: persistence (restart loses all generations).

## Spec identity + payloads (plan T09)

`Common.VmSpec` carries additive `id` + `targetWorker` (wire-compatible;
absent reads as `""`). Publish maps each spec to `DesiredEntry{key, target,
spec-bytes}`: blank ids and unparseable targets fail loudly through the
`Result` union, undeclared targets fail in Node — then the store retains the
opaque bytes per (worker, key), replaced wholesale per publish (automatic
pruning). `getAssignment` rebuilds each `desiredVm` from retained bytes
(validated key + requesting worker for identity, bytes for the backend spec;
response lists are branded `any_pointer` by generated code, so the backend
crosses via `set_as`). Same-key-different-target is last-write-wins,
documented; no scheduler change.

## RPC translation (`server.rs`, T04 narrowed, T09 payloads)

Thin delegation from `Master` handlers to the node channel
(`NodeMessenger::request`).

| Method | Wire → Node | Reply mapping |
|---|---|---|
| `publishState` | commit/generation/intentHash + specs (id/target validated, bytes retained) | `Published` → `ok`; `NodeError` → `err` text |
| `getAssignment` | `workerId` (validated) + `lastSeen` | `Assignment` → generation + rebuilt `desiredVms` |
| `pushData` | `RunningVm.id` → keys (blank ids rejected); healthy = true-on-receipt (liveness only); metrics debug-logged, zero-filled downstream | `Observed` → `ok` |
| `getClusterStatus` | — | snapshot → generation/commit/percent + worker rows (zeroed resources/metrics, empty `vms`) |
| `getWorker` | validated id → node lookup → `WorkerDirectory` (see below) | unknown/unavailable → Cap'n Proto failure |

Content rejections answer through the `Result` union; only broken framing
or a lost node channel becomes a `Promise` failure.

## Worker capability directory (`directory.rs`)

`Sessions`: the capability each worker registered, per connection (see "Worker sessions and reports" below). Thread-local next to the RPC loop, since capability clients are not `Send`. The capability type is erased to `any_pointer`, as the generated `getWorker` setter requires.

## Event → reply

| Event | Reply | Notes |
|---|---|---|
| `PublishState{commit, generation, intent_hash, entries}` | `Published(generation)` or `NodeError` | Full desired-state replace per generation; entries carry spec bytes |
| `Deploy{commit, intent_hash, entries}` | `Published(generation)` or `NodeError` | In-process publisher (`control_plane::Publisher`, used by the CI in the monolith): the node picks active + 1; an intent equal to the active one returns the active generation unchanged |
| `GetAssignment{worker_id, last_seen}` | `Assignment{generation, vms[key+spec]}` | Empty slice (never error) when unknown, unpublished, or up-to-date |
| `PushData{report}` | `Observed` | Always succeeds; undeclared workers ignored |
| `GetClusterStatus` | `Cluster(ClusterSnapshot)` | Read-only snapshot |
| `GetWorker{worker_id}` | `Worker(Option<View>)` | `None` when undeclared |

Every loop iteration replies exactly once (`NodeMessenger::request`).
Transport failures (`Send`, `ReplyClosed`) are distinct from node
rejections (`NodeError`), so RPC mapping (T04) can tell them apart.

## Validation rules (`NodeState::publish`)

- Blank commit → `EmptyCommit`; nothing stored.
- `generation <= active` → `StaleGeneration{proposed, active}`; nothing stored.
- Entry target outside declared inventory → `Schedule(UnknownWorker)`; nothing stored.
- Generations start at 1 (0 is never newer per store poll semantics).

## Explicit placement (`explicit_map`)

Pure `desired × declared inventory → per-worker slices`. v1 pins every VM
to a target worker; no bin-packing, labels, or resource fit. Unknown targets
rejected (typos never silently drop VMs). Keys sorted per worker for
deterministic polls.

## Convergence (`ClusterSnapshot`)

- Per worker `up_to_date`: observed generation == active generation **and**
  reported running keys equal desired keys (order-insensitive).
- `convergence_percent`: up-to-date / declared workers, 0–100; 100 with no
  declared workers (vacuous). `is_converged` matches.
- Heartbeats carry `ObservedReport{worker_id, observed_generation,
  running: [VmKey], healthy}`; `running.len()` feeds `ObservedState`.

## Inventory seeding

`Config::declared_workers()` (from Nix `workers`, T02) → `Node::new`
via `control_plane::main` ← crate binary `main.rs`. Fail-fast: unreadable,
unparsable, or duplicate/blank-id inventory exits the process. Peer
discovery from the `role` envelope stays dormant (no HA).

## Config reload (`reload.rs`)

The unit runs `control_plane /etc/procurator/control-plane.toml` (fixed path
from `environment.etc`). `SIGHUP` sets an atomic flag; `reload::watch` polls
it every 500 ms, re-reads the file with `Config::read`, and sends
`NodeEvent::Redeclare { workers }`. `Node` replaces the inventory via
`InMemoryWorkerRegistry::redeclare`: heartbeats of workers still declared are
kept, dropped ids are logged. A rejected file (parse or inventory error) keeps
the current inventory. Only `workers` reloads; `addr` changes log a warning
and need a restart. Nix: `reloadTriggers` on the config makes
switch-to-configuration reload the unit; a new binary changes `ExecStart`
and restarts it.

## Embedded (`embedded.rs`)

`control_plane::start(&Config)` binds `addr`, then runs the node and the
Cap'n Proto server on a `control-plane` thread (current-thread runtime +
`LocalSet`, since capabilities are `!Send`) until the process exits, and
returns a `Publisher`. `DesiredVm::new(id, worker, &VmImage)` encodes the
same `VmSpec(ch.VmConfig)` bytes `publishState` stores (one raw disk,
console and serial `Off`; the worker fills disk copy, serial, network).
`Config::read` loads the TOML config without exiting the process.

## See also

- [../worker/pull-reconcile.md](../worker/pull-reconcile.md) — worker pull + heartbeat
- [../architecture.md](../architecture.md) — system architecture
- [../context-map.md](../context-map.md) — navigation

## Reads and metric history

- **Reads go through `Master`** (no HTTP API; `../decisions/control-plane-reads-capnp.md`):
  - `getClusterStatus`: the generation, commit, intent, the repo and run that deployed it (`ClusterSnapshot::origin`), each worker (heartbeat seen, up to date, host memory, load, CPUs) and every VM a worker should run (`pending` until reported) or reports (`desired = false`), with status, IP, uptime and counters. Written by `server.rs` `write_cluster`.
  - History, from the metrics store (`Server::with_history`); each answers `err` when `[metrics]` is unset: `getGenerations(limit)`, `getEvents(since, limit)`, `getWorkerSeries(workerId, since)`, `getVmSeries(workerId, vmId, since)`. Wire types in `commands/schema/history.capnp`; the store's row types write themselves (`write`).
  - Readers: repohub's client (`repohub/src/adapters/control_plane/`).
- **Metrics module** (`src/metrics/`, its own SQLite file, extractable into a service later at the user's request):
  - **Config:** `[metrics] database` plus `[[metrics.retention]] resolution_secs, keep_secs` tiers.
  - **Recorder:** `Recorder::spawn(store)` gives the node a channel, so it never waits on disk.
  - **Tables:** `samples` per tier and bucket (last heartbeat wins), `generations` (with repo and run), `events`.
  - **Pruning:** every 5 minutes, per tier.
  - **Reads:** the finest tier covering the range.
- **Node:**
  - `Node::with_recorder` records each new generation and each heartbeat.
  - Events from VM status changes between heartbeats: `worker_seen`, `vm_started`, `vm_failed`, `vm_recovered`, `vm_gone`. Health transitions: `health_failing` (detail `<service>: <output>`), `health_recovered`.
- **Guest data:** `VmSample` carries health (`HealthSample`) and proxy counters (`EndpointSample`); `getClusterStatus` returns both per VM; the store keeps request totals per VM in `requests` (per tier), read by `getRequestSeries`.
- **Assignments carry routes:** `getAssignment` copies each stored spec's `routes` (the worker's ingress, `../worker/ingress.md`) with its id and config.
- **State line:** `cluster` carries `repo` and `run` of the deploying CI run (the console's VM origin).
- **Wiring:** `embedded::start` and the standalone `main` both open the store, spawn the recorder and give the store to the server. NixOS: `services.procurator.control-plane.metrics.*`.

## Worker sessions and reports (schema 3, plan `deploy-and-atlas.md` T06)

Decision: `../decisions/deployment-pipeline.md` P2. Wire: `commands/schema/master.capnp` `register`, `heartbeat`.
- **`register(registration, worker)`:** read with `deployment::Worker::read` (blank id refused). The node refuses workers outside the inventory (`NodeError::UnknownWorker`). On success, `Sessions` (`directory.rs`) keeps the capability for the connection it came on.
  - A worker that registers again replaces its session.
  - When a connection closes, `serve_on` drops the sessions it registered.
  - `getWorker` answers with the session; a worker without one answers "not connected".
- **`heartbeat(heartbeat)`:** read with `deployment::Status::read` (blank id or partial labels refused). The node keeps the message.
- **Storage:** `NodeState.runtime` keeps each worker's last registration and heartbeat as serialized messages, read again by the reconciler (T09). Liveness and the cluster snapshot still come from `pushData` until T13.
- **Not yet:** nothing calls commands on a session (T09).
