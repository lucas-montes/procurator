# Control Plane Node State

In-memory desired state behind the `Master` RPC surface: `NodeState` +
channel loop in `control_plane/src/node.rs`, message types in
`control_plane/src/dto.rs`, explicit placement in
`control_plane/src/scheduler.rs`, the desired VMs per worker in
`control_plane/src/store.rs` (`DesiredState`), inventory in
`control_plane/src/registry.rs`, worker sessions in
`control_plane/src/directory.rs`, file loading in `control_plane/src/config.rs`.
Not yet wired: persistence (restart loses all generations), and delivery of
the desired state to workers (the reconciler, T09).

## Spec identity

`Common.VmSpec` carries `id` + `targetWorker`. Publish maps each spec to
`DesiredEntry{key, target, spec bytes}`: blank ids and unparseable targets
fail loudly through the `Result` union, undeclared targets fail in Node.
The store keeps the keys per worker, replaced wholesale per publish; the
spec bytes are checked at publish and not stored (nothing reads them until
T08 replaces publishing).

## RPC translation (`server.rs`)

Thin delegation from `Master` handlers to the node channel
(`NodeMessenger::request`).

| Method | Wire → Node | Reply mapping |
|---|---|---|
| `publishState` | commit/generation/intentHash + specs (id/target validated) | `Published` → `ok`; `NodeError` → `err` text |
| `register` | registration + the worker's capability (see "Worker sessions") | `Reported` → `ok`; `NodeError` → `err` |
| `heartbeat` | VMs by id and state, plus what is pulled back (see "Worker sessions") | `Reported` → `ok`; blank VM id or `NodeError` → `err` |
| `getClusterStatus` | — | snapshot → generation/commit/percent, worker rows, VM rows |
| `getWorker` | validated id → node lookup → the worker's session | unknown/not connected → Cap'n Proto failure |

Content rejections answer through the `Result` union; only broken framing
or a lost node channel becomes a `Promise` failure.

## Event → reply

| Event | Reply | Notes |
|---|---|---|
| `PublishState{commit, generation, intent_hash, entries}` | `Published(generation)` or `NodeError` | Full desired-state replace per generation |
| `Deploy{commit, intent_hash, entries}` | `Published(generation)` or `NodeError` | In-process publisher (`control_plane::Publisher`, used by the CI in the monolith): the node picks active + 1; an intent equal to the active one returns the active generation unchanged |
| `Register{worker_id, registration}` | `Reported` or `UnknownWorker` | Keeps the registration bytes |
| `Heartbeat{worker_id, heartbeat, report}` | `Reported` or `UnknownWorker` | Keeps the heartbeat bytes, merges the report (liveness, convergence), records it in history |
| `GetClusterStatus` | `Cluster(ClusterSnapshot)` | Read-only snapshot |
| `GetWorker{worker_id}` | `Worker(Option<View>)` | `None` when undeclared |

Every loop iteration replies exactly once (`NodeMessenger::request`).
Transport failures (`Send`, `ReplyClosed`) are distinct from node
rejections (`NodeError`).

## Validation rules (`NodeState::publish`)

- Blank commit → `EmptyCommit`; nothing stored.
- `generation <= active` → `StaleGeneration{proposed, active}`; nothing stored.
- Entry target outside declared inventory → `Schedule(UnknownWorker)`; nothing stored.

## Explicit placement (`explicit_map`)

Pure `desired × declared inventory → per-worker slices`. v1 pins every VM
to a target worker; no bin-packing, labels, or resource fit. Unknown targets
rejected (typos never silently drop VMs). Keys sorted per worker.

## Convergence (`ClusterSnapshot`)

- Per worker `up_to_date`: a generation is active and the heartbeat's
  running keys equal the desired keys (order-insensitive).
- `convergence_percent`: up-to-date / declared workers, 0–100; 100 with no
  declared workers (vacuous). `is_converged` matches.
- Each heartbeat becomes an `ObservedReport{worker_id, running: [VmKey],
  healthy, vms: [VmSample], host}`; `healthy` means "sent a heartbeat".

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

- [../worker/runtime.md](../worker/runtime.md) — the worker's side: register, heartbeat, what it serves back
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
- **State line:** `cluster` carries `repo` and `run` of the deploying CI run (the console's VM origin).
- **Wiring:** `embedded::start` and the standalone `main` both open the store, spawn the recorder and give the store to the server. NixOS: `services.procurator.control-plane.metrics.*`.

## Worker sessions

Decision: `../decisions/deployment-pipeline.md` P2. Wire: `commands/schema/master.capnp` `register`, `heartbeat`.
- **`register(registration, worker)`:** read with `deployment::Worker::read` (blank id refused). The node refuses workers outside the inventory (`NodeError::UnknownWorker`). On success, `Sessions` (`directory.rs`) keeps the capability for the connection it came on.
  - A worker that registers again replaces its session.
  - When a connection closes, `serve_on` drops the sessions it registered.
  - `getWorker` answers with the session; a worker without one answers "not connected".
- **`heartbeat(heartbeat)`:** read with `deployment::Status::read` (blank id or partial labels refused). Then `server.rs` `observe` calls back on the worker's session, when it has one:
  - `inventory()` when the heartbeat's `inventoryVersion` differs from the one kept on the session (`Sessions::remember`); the session keeps each VM's IP;
  - `metrics(0)`, every heartbeat (its own interval is T14); the newest sample gives the host and each VM's counters, health and proxy counters.
  - A failed pull is logged; the report then carries what runs and nothing measured. A blank VM id is refused.
- **Storage:** `NodeState.runtime` keeps each worker's last registration and heartbeat as serialized messages, read again by the reconciler (T09); the mapped report feeds liveness, `getClusterStatus` and the history.
- **Not yet:** nothing calls `execute` on a session (T09).
