# Control Plane Node State

The state behind the `Master` RPC surface:
- **Node:** `NodeState` + channel loop in `control_plane/src/node.rs`, message types in `control_plane/src/dto.rs`, inventory in `control_plane/src/registry.rs`, worker sessions in `control_plane/src/directory.rs`, VM keys in `control_plane/src/store.rs` (`VmKey`), file loading in `control_plane/src/config.rs`.
- **Deployments:** `control_plane/src/deployments/`: publishing, Nix profiles per scope, cache roots, label index (below).
- **Reconciler:** `control_plane/src/reconcile/` (below). Workers answer every command "not implemented" until the worker executor, so nothing runs on workers yet.

## Scopes and generations

A **scope** is a project and environment; one deployment file (schema 3, `../specs/deployment-schema.md`) replaces one scope.
- **Where generations live:** a Nix profile per scope, `<profiles_dir>/<project>/<environment>` (`profiles.rs`, `nix-env --set/--switch-generation/--delete-generations`). Generation numbers are the profile's; links are `<environment>-<N>-link`.
  - Default `profiles_dir`: `/var/lib/procurator-control-plane/profiles` (NixOS module), not `/nix/var/nix/profiles/procurator`: the service runs unprivileged with `ProtectSystem=strict`.
- **In memory:** `NodeState.scopes` maps each scope to its current `Installed{generation, path, file}`. Desired VMs per worker are derived from those files (`desired_for`), never stored apart.
- **Restart:** `Deployments::load` reads every profile's current generation and installs it, then rebuilds the label index. Nothing else is persisted for this.

## Publish (`deployments/book.rs` `Deployments::publish`)

Input: only a store path. Steps, in order; any failure leaves the scope as it was:
1. **Realise** the path on the host (`nix.rs` `NixStore::realise`: `nix-store --realise --add-root <profiles_dir>/.roots/<name> --indirect`), with `extra-substituters` `<url>/<name>`, the cache's public key and netrc when `[deployments.cache]` is set. Files over 1 MiB are refused.
2. **Parse** the `deployment::Model`.
3. **Republishing the scope's current path** answers `changed = false` with the current generation.
4. **Validate** in the node (`NodeEvent::Validate`): `deployment::Cluster::new` over every other scope's current file plus this one and the declared workers (unknown worker, repeated scope, a call no deployment answers, the model's own rules); only this file's own scope refuses it (another scope that does not fit is held by the plan, which leaves its VMs as they are, and the reconciler logs it), then the facts (`facts.rs` `FactRules::check`: tags the cluster defines, owners that are directory groups when a directory is configured). `getPlan` runs the same checks.
5. **Set** the profile to the path (new generation), **install** it in the node (`NodeEvent::Install`), **root** it in the cache (`cache_roots.rs`, `PUT …/roots/<hash>` with a `root` token; skipped without `token_file`).
6. **Prune** to `retention` generations per scope: older profile generations are deleted, their host roots removed and cache roots unregistered.
7. **Record** the generation in history (`Recorder::generation`) and log a `change` line.

A file with `vms: []` empties the scope: no VMs, profile and history kept, so it can be rolled back.

## Reconciler (`reconcile/`)

Runs only with `[deployments]`. The node decides; the executor calls.
- **Trigger:** after each install (publish, rollback, startup load), `register`, heartbeat and command outcome, the node runs `Cluster::plan(Applied, Status)` over the current files, the ledger and the heartbeats (`Reconciler::reconcile`).
- **Dispatch:** each step the reconciler may run now is encoded (`Step::encode`) and sent to the executor (`executor.rs`), a task on the RPC thread that calls `execute` on the worker's session and sends the outcome back as `NodeEvent::Executed`.
- **What waits:**
  - a worker without a live session (`NodeEvent::Register` connects it, `NodeEvent::Disconnected` from `serve_on` ends it);
  - a VM with a command in flight: one at a time per VM, in plan order;
  - a worker at `[deployments] commands_in_flight` (NixOS default 1);
  - a VM backing off after `failed`: 2 s, doubling, at most 5 min;
  - the delete of a moved VM, until its create on the new worker is applied (`Step::moved`, `Ledger::elsewhere`).
- **Outcomes:** `applied` records the step's `Effect` in the ledger and clears the backoff; `failed` backs off and records `command_failed`; `busy` and `lost` (no session, broken connection) change nothing, so the next plan sends again.
- **Ledger** (`ledger.rs`): per worker and VM, the file its create or resize came from and, per service, the file its last command came from. Persisted after every applied command at `<profiles_dir>/.ledger.json`, with the text of every file it names, so pruned generations never break it. A create applied records every service the VM declares.
- **Events** (history): `vm_missing`, `vm_orphan` when such a step is sent, `command_failed`, and `plan_applied` when a plan with steps becomes empty.

## Reads and rollback

| `Master` call | Answer |
|---|---|
| `publish(storePath)` | `Published{project, environment, generation, changed}` |
| `listGenerations(project, environment)` | each kept generation, oldest first: number, store path, revision, current, created at |
| `getDeployment(project, environment, generation)` | that generation's file text |
| `getDiff(project, environment, from, to)` | `Model::diff` lines between two kept generations |
| `getPlan(storePath)` | the plan the file would give, against registrations and heartbeats (`NodeEvent::Preview`); publishes nothing |
| `rollback(project, environment, generation)` | switches the profile and installs that file, as a publish does |
| `getLabel(storePath)` | the scope, generation and revision that introduced a store path (`labels.rs`, rebuilt from kept generations) |
| `getFlowSeries(since)` | every VM's flows from the `flows` table (needs `[metrics]`) |
| `getTopology()` | scopes (generation, revision, path) with their VMs (worker, size, state from the last heartbeat: `running`, `failed`, `absent`; network identity from the last inventory) and services (package, reload, ports, routes, calls, health and metrics endpoints, last health result, effective facts with their layer and tags: `deployment::Settings::resolve` over `facts.rs`' settings, none when they no longer resolve), and each VM's flows from its last pulled sample with a verdict (`declared`, `platform`, `undeclared`; `specs/request-spans.md` Flows); machines (`connected`, `disconnected`, `unseen`; capacity, ceiling and subnet from the registration; VMs of the last heartbeat; hardware from the last inventory); drift (`missing`, `orphan`) from the reconciler's last plan, or without `[deployments]` from desired against heartbeat. Built by `topology.rs` in the node. Answers without `[deployments]` too |
| `getDirectory()` | the directory (`../specs/directory.md`), loaded at start |
| `cordon(workerId, cordoned)` | in the reconciler (`Reconciler::cordon`): a cordoned worker gets no `createVm`; other steps still run. Events `worker_cordoned`, `worker_uncordoned`. Kept in memory only: a restart forgets it |
| `drain(workerId)` | cordons, then lists the VMs placed there: with static placement they stay (moving them is a deployment file change) |
| `pauseScope(project, environment, paused)` | pauses or resumes each VM of the scope through its worker's capability; a paused VM is `VmState::Paused` in heartbeats and `plan` leaves it alone. Answers how many of how many, with each failure |
| `restartService(project, environment, vm, service)` | `Step::restart` (reason `operator command`), encoded and called on the VM's worker now |
| `recreateVm(project, environment, vm)` | `Step::delete` called now; the next plan creates the VM again |
| `locate(host)` | for a worker forwarding a call: the worker the current files place the service with route host `host` on, and that worker's registered ingress address (`Common.Registration.ingress`); `err` when no current file has the service or its worker registered no ingress. Answers without `[deployments]` too |

Each answers `err` ("no [deployments] …") when the config has no `[deployments]`; content rejections answer through the `Result` union.

## RPC translation (`server.rs`)

Thin delegation from `Master` handlers to the node channel (`NodeMessenger::request`) or to `Deployments` (shared as `Arc<tokio::sync::Mutex<_>>`: publishes and rollbacks run one at a time; the monolith's `Publisher` holds the same one).

| Method | Wire → Node | Reply mapping |
|---|---|---|
| `register` | registration + the worker's capability (see "Worker sessions") | `Reported` → `ok`; `NodeError` → `err` |
| `heartbeat` | VMs by id and state, plus what is pulled back (see "Worker sessions") | `Reported` → `ok`; blank VM id or `NodeError` → `err` |
| `getClusterStatus` | — | convergence percent, worker rows, VM rows, one `DeploymentStatus` per scope (project, environment, generation, revision, store path, VM count) |
| `getWorker` | validated id → node lookup → the worker's session | unknown/not connected → Cap'n Proto failure |

Only broken framing or a lost node channel becomes a `Promise` failure.

## Event → reply

| Event | Reply | Notes |
|---|---|---|
| `Validate{file}` | `Valid(file)` or `NodeError::Invalid` | Hands the file back, so it is not copied |
| `Install(Installed)` | `Installed` | Replaces the scope's current file; logs the change and the state lines |
| `Preview{file}` | `Plan(text)` or `NodeError::Invalid` | `Cluster::plan` against the reconciler's ledger and the last heartbeats: the steps the reconciler would run (an empty ledger without `[deployments]`) |
| `Register{worker_id, registration}` | `Reported` or `UnknownWorker` | Keeps the registration bytes |
| `Heartbeat{worker_id, heartbeat, report, inventory}` | `Reported` or `UnknownWorker` | Keeps the heartbeat bytes and, when this heartbeat's version made the server pull it, the inventory bytes, merges the report (liveness, convergence) with the last measured counters, records VM status events |
| `Measured{worker_id, samples, latest}` | `Reported` or `UnknownWorker` | Records each pulled sample in history; the report keeps the newest |
| `GetClusterStatus` | `Cluster(ClusterSnapshot)` | Read-only snapshot |
| `GetWorker{worker_id}` | `Worker(Option<Box<View>>)` | `None` when undeclared |
| `Redeclare{workers}` | `Declared` | Config reload |

Every loop iteration replies exactly once.

## Convergence (`ClusterSnapshot`)

- Per worker `up_to_date`: the heartbeat's running keys equal the desired keys (order-insensitive).
- `convergence_percent`: up-to-date / declared workers, 0–100; 100 with no declared workers (vacuous).
- Each heartbeat becomes an `ObservedReport{worker_id, running: [VmKey], healthy, vms: [VmSample], host, latest}`; `healthy` means "sent a heartbeat"; `latest` is the last pulled sample, serialized.
- VM keys are `<id>.<environment>.<project>` (`deployment::VmId`).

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
returns a `Publisher` whose `publish(path)` runs `Deployments::publish`.
With `[deployments]` set, the deployments are loaded once the node runs.
`Config::read` loads the TOML config without exiting the process.

## Network devices (`devices.rs`)
- **Config:** `devices = [{ name, address, credentials }]` and `devices_poll_interval_millis` (Nix defaults `[]` and 60 s). The credentials file is TOML: `version = "2c"` with `community`, or `version = "3"` with `user`, `level`, `auth_protocol`, `auth_password`, `priv_protocol`, `priv_password`. Read once at start; the module restarts the unit when the list changes. Empty: no task runs.
- **Poll:** one task, every interval, all devices at once. It runs net-snmp's `snmpget` (sysDescr, sysName) and `snmpbulkwalk` (IF-MIB ifDescr/ifOperStatus/errors, ifXTable name/HC octets/high speed; LLDP-MIB local port descriptions and remote system name, port description and port id), numeric OIDs, no MIB files, 10 s timeout each. Credentials go into a per-device `snmp.conf` (mode 0600, dir 0700) under `$RUNTIME_DIRECTORY/snmp`, else the temp dir, pointed at by `SNMPCONFPATH` and removed after the poll. Never on the command line. A neighbour goes on the port whose ifIndex is its LLDP local port number, else whose name or description matches.
- **State:** `up`, `unreachable` (a tool failed; its stderr in `error`), `misconfigured` (credentials unreadable or invalid).
- **Out:** the node keeps the last round (`NodeEvent::Devices`), and `getTopology` answers it as `devices` (`DeviceNode` with `Common.DevicePort`s). The history keeps each port per tier (`device_ports`, at the poll time), read by `getDeviceSeries(since)`.
- **Readers:** devtools `cp devices`, `cp device-series`; the console draws a `device` card per device and a `wire` link to each machine either side names as its LLDP neighbour.

## Cost (`cost.rs`, D8)
- **Config:** optional `[cost]`: `currency`, `electricity_per_kwh`, `machines = [{ id, monthly }]` or `[{ id, purchase, lifetime_months }]`, each with an optional `extras_monthly`. Checked at start (`CostConfig::check`): exactly one of the two forms, nothing negative, no zero lifetime; the process exits otherwise. Not reloaded.
- **Machine month:** `fixed` (monthly, or purchase / lifetime, plus extras) + `power` (the average of every known `powerWatts` pulled since start × 730 h × the kWh price; 0 while unknown). The node keeps the average per worker (`PowerAverage`), so it restarts with the process.
- **VM share:** ½ × its vCPUs / the machine's registered CPUs + ½ × its memory / the machine's registered memory. A machine fully reserved by its VMs is split exactly among them; unreserved capacity stays with the machine.
- **Out:** `getTopology` gives `Machine.cost` and `VmNode.cost` (`CostNode`: monthly, fixed, power, watts, share, currency; `monthly < 0`: not priced, i.e. no price for the machine or no registered capacity).
- **Readers:** devtools `cp cost` (machines, VMs, totals per project); the console's `cost` and `cost_monthly` facts, the card's cost row (one card: its split; several: the sum of priced ones) and the group summary's total over its VMs.

## Incidents (`incidents.rs`)
- **Reading:** after every heartbeat or pulled sample, the node lists what reads bad (`NodeState::bad`): a VM its worker reports `failed`, a desired VM its worker does not report (`vm missing`; a worker never heard from misses all of its VMs), a service whose health check reads `failing` (`health check failing: <output>`). Subjects are (worker, VM key, service; empty for the VM).
- **Watch:** a subject bad for `incident_after_millis` (Nix default 60 s) opens an incident dated from when it turned bad; one that no longer reads bad resolves it (also when its worker leaves the config or its VM stops being desired). A node without the setting opens nothing.
- **Owner:** the service's `owner` fact, or for a VM the first of its services' that has one; empty when none. On-call at the incident's start (`on_call_at(openedAt)`) and runbook URLs come from the directory loaded now, computed when `getIncidents` answers; neither is stored.
- **Kept:** in the metrics store (`incidents`: opened_at, resolved_at NULL while open, cause, worker, vm, service, owner) with `incident_opened` / `incident_resolved` events and `WARN`/`INFO` log lines. At start the node reloads the open ones, so a restart neither duplicates nor forgets them. Without `[metrics]` incidents are only logged.
- **Reads:** `getIncidents(openOnly, since)`, newest first, at most 1000; devtools `cp incidents [--open] [--since]`; the console adds an `incident` fact to each VM card with one open, shown in the owner panel as "open incident".
- **Not here:** paging, acknowledging, notes.

## See also

- [../worker/runtime.md](../worker/runtime.md) — the worker's side: register, heartbeat, what it serves back
- [../architecture.md](../architecture.md) — system architecture
- [../context-map.md](../context-map.md) — navigation

## Reads and metric history

- **Reads go through `Master`** (no HTTP API; `../decisions/control-plane-reads-capnp.md`):
  - `getClusterStatus`: each scope's current generation, each worker (heartbeat seen, up to date, host memory, load, CPUs, CPU busy, disk, uptime) and every VM a worker should run (`pending` until reported) or reports (`desired = false`), with status, IP, uptime, counters, health and, copied from the last pulled sample, its services (with generation and revision), TAP and startup timings. Written by `server.rs` `write_cluster`.
  - History, from the metrics store (`Server::with_history`); each answers `err` when `[metrics]` is unset: `getGenerations(limit)` (scope, revision, file path; newest first), `getEvents(since, limit)`, `getWorkerSeries(workerId, since)`, `getVmSeries(workerId, vmId, since)`. Wire types in `commands/schema/history.capnp`; the store's row types write themselves (`write`).
  - Readers: repohub's client (`repohub/src/adapters/cluster/`), devtools `cp`.
- **Metrics module** (`src/metrics/`, its own SQLite file, extractable into a service later at the user's request):
  - **Config:** `[metrics] database` plus `[[metrics.retention]] resolution_secs, keep_secs` tiers.
  - **Recorder:** `Recorder::spawn(store)` gives the node a channel, so it never waits on disk.
  - **Tables:** `samples` per tier and bucket (last pulled sample wins; hosts with CPU busy, disk, uptime and power (`power_watts`, null when unknown; `getWorkerSeries` answers -1), VMs with TAP counters), `services` per tier and bucket (unit counters, restarts, result, exit status, OOM kills, generation, revision), `requests` (totals with a `latency_buckets` histogram), `request_keys` (per key: span pairs `<kind> <caller> -> <callee>` and ingress calls `<service> <- <caller>`, with histograms), `flows` (per VM, destination, port and protocol; read by `getFlowSeries`), `published` (scope, generation, revision, path), `events`. Columns added later (`COLUMNS`) are added to an older file at open.
  - **Pruning:** every 5 minutes, per tier.
  - **Reads:** the finest tier covering the range.
- **Node:**
  - `Node::with_recorder` records each new generation and each pulled sample (`NodeEvent::Measured`, at the worker's time).
  - Events from VM status changes between heartbeats: `worker_seen`, `vm_started`, `vm_failed`, `vm_recovered`, `vm_gone`.
  - The worker's own events, as pulled (detail `<service>: <detail>`), and the control plane's reading of them: `service_healthy` on `health_passing`, `service_unhealthy` on `health_failing`.
- **Guest data:** `VmSample` carries health (`HealthSample`) and proxy counters (`EndpointSample`); `getClusterStatus` returns both per VM; the store keeps request totals per VM in `requests` (per tier), read by `getRequestSeries` (an empty key; a key reads `request_keys`). `VmSample`/`VmStatus` also carry span counters (`spans`). `getTrace` asks every session's `Worker.trace` and merges by start time (`specs/request-spans.md`).
- **State lines:** `cluster` carries the scope count; one `deployment` line per scope (project, environment, generation, revision, path, VM count), read by the console.
- **Wiring:** `embedded::start` and the standalone `main` both open the store, spawn the recorder and give the store to the server. NixOS: `services.procurator.control-plane.metrics.*`.

## Worker sessions

Decision: `../decisions/deployment-pipeline.md` P2. Wire: `commands/schema/master.capnp` `register`, `heartbeat`.
- **`register(registration, worker)`:** read with `deployment::Worker::read` (blank id refused). The registration also carries `ingress`, where other workers reach this one's ingress (`locate`). The node refuses workers outside the inventory (`NodeError::UnknownWorker`). On success, `Sessions` (`directory.rs`) keeps the capability for the connection it came on.
  - A worker that registers again replaces its session.
  - When a connection closes, `serve_on` drops the sessions it registered.
  - `getWorker` answers with the session; a worker without one answers "not connected".
- **`heartbeat(heartbeat)`:** read with `deployment::Status::read` (blank id or partial labels refused). Then `server.rs` `observe` calls back on the worker's session, when it has one:
  - `inventory()` when the heartbeat's `inventoryVersion` differs from the one kept on the session (`Sessions::remember`); the session keeps each VM's IP;
  - A blank VM id is refused. The report says what runs; each VM keeps the counters of the last pulled sample (`ObservedReport::carry`).
- **Metrics pull** (`pull.rs`): every `metrics_pull_interval_millis` (Nix 15 s) `metrics(since)` on each session, from where its last pull ended (`Sessions::pulls`/`pulled`; a new session starts at 0, all the worker keeps). Each service gets the generation and revision its package resolves to through the label index, in a copy of the sample; the node gets every sample mapped (`Measured`) and the newest serialized, which `getClusterStatus` copies from. Evicted samples are logged.
- **`register`** also warns when the history's finest tier is finer than the worker's `collectIntervalMs` (its points would repeat).
- **Storage:** `NodeState.runtime` keeps each worker's last registration and heartbeat as serialized messages, read again by the reconciler; the mapped report feeds liveness, `getClusterStatus` and the history.
- **Not yet:** nothing calls `execute` on a session.
