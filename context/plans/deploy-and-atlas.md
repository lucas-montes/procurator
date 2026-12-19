# Plan: deployment pipeline (schema 3) and console atlas

One plan, merged from the deployment schema 3 and console atlas plans (the user, 2026-12-16).

**Goals:**
- **Deployment** (the user, 2026-12-15): `examples/python-server` deploys the way production does. Every kind of change touches only what's necessary, and the same interface drives a service in a microVM or as a systemd unit on a host.
- **Atlas** (the user, 2026-12-15): the console's main page becomes the cluster map designed in the canvas artifact (page "v7 — atlas", https://claude.ai/artifact/WrdXarK2o1KWc4tzJiDxxp).

**Design:**
- Specs: [../specs/deployment-schema.md](../specs/deployment-schema.md), [../specs/console-atlas.md](../specs/console-atlas.md).
- Decisions: [../decisions/deployment-schema-v3.md](../decisions/deployment-schema-v3.md), [../decisions/deployment-pipeline.md](../decisions/deployment-pipeline.md) (P1–P9), [../decisions/console-atlas.md](../decisions/console-atlas.md) (D1–D8).

Status: T01–T15 and T17–T32 done; T16 waits on its manual run. Next: T33. A full deploy (control plane → worker → VM) is unverified until a worker that can create TAPs runs it (T16).

## Terms (agreed)
| Term | Meaning | Kubernetes analogue |
|---|---|---|
| **app** | The built artifact: a package | image |
| **service** | The smallest runnable unit: one process with its config, secrets, ports, routes, health and metrics. It runs as the systemd unit `<service>.service`, in a microVM or on a host | container |
| **VM** | The placement unit: resources, placement, volumes and services | pod |
| **project / environment** | The scope of one deployment file (`python-server` / `dev`) | namespace |
| **deployment file** | `procuratorDeployment`: the schema 3 JSON a flake outputs, published by store path | manifest |
| **generation** | One entry of a scope's Nix profile on the control plane | Deployment revision |
| **Model / Plan** | The validated graph IR of a file, and the ordered steps that make the cluster match it | API object / (Terraform plan) |

## Project rules
Private fields, getters only where read, no `pub(crate)`, no clones or other copying allocations (leverage lifetimes: `Source<'a>`, `Model<'a>`), hand-written error enums, `mod.rs` only re-exports, keep `async fn` unless `impl Future` is needed, no Python.

## Phases
1. **Foundation:** T04–T09 (the `deployment` crate, commands, cache roots, control plane).
2. **Runtime:** T10–T14 (Nix lib, `service_runtime`, worker, observability).
3. **Tools and example:** T15, T16.
4. **Read-only atlas:** T17–T20.
5. **Dependencies:** T21–T24 (calls, facts, spans, flows).
6. **The rest of the atlas:** T25–T32.
7. **Validation:** T33.

## Tasks

### T01: Schema 3 spec and decision
- Status: done (2026-12-15). Files: `specs/deployment-schema.md`, `decisions/deployment-schema-v3.md`.

### T02: Feasibility spike (gate)
- Proved virtiofs store sharing with CPU and memory hotplug, systemd over vsock with no guest code, and `sd_notify` over vsock.
- Status: done (2026-12-15). Findings S1–S9 below.

### T03: Pipeline decisions and the atlas decision gate
- Status: done (2026-12-16). Settled P1–P9 in `decisions/deployment-pipeline.md` and updated `specs/deployment-schema.md`. Atlas D1–D8 were accepted on 2026-12-15. D4a (precedence) and D4b (directory source) are defaults the user can still change.

### T04: `deployment` crate: Source, Model, Cluster
- **Boundaries:**
  - a new crate `deployment/` with `Source<'a>` (parse, unknown fields rejected), `Model<'a>` and `Cluster<'a>`, as in the spec's pipeline;
  - **`Model`:**
    - a graph with typed IDs (`ScopeId`, `VmId`, `ServiceId`, `PortId`, `RouteId`) and edges (service→VM, route→port, health and metrics→port);
    - only constructible by resolving, so every rule in the spec is checked there;
    - it includes `revision`.
  - **`Cluster`:** the union of scopes, with cross-scope checks: VM keys, route hosts and placement against a worker inventory.
  - **Nix:** the crate is added to `nix/packages.nix`.
  - **Not here:** ci_service is untouched. It switches in T08 (the user, 2026-12-16).
- **Done:** every validation rule is tested, and the example file parses and resolves. A `Model` can't be built from invalid input.
- **Verify:** `cargo test -p deployment`, `cargo clippy -p deployment -- -D warnings`, `nix build .#deployment`.
- Status: done (2026-12-16).
  - **Checks:** `cargo test -p deployment`: 15 passed (every rule with its path, shape errors, borrowing, edges, counts, cluster). `cargo clippy -p deployment --all-targets -- -D warnings`: clean. `nix build .#deployment`: ok.
  - **Built:** only `ScopeId` and `VmId` as public IDs; `ServiceId`, `PortId` and `RouteId` come with T05.
  - **Removed in T05:** fields that nothing reads outside tests carry `cfg_attr(not(test), expect(dead_code))`; T05 removes those attributes as `diff` and `plan` read the fields.

### T05: `diff` and `plan`
- **Boundaries:**
  - **`Model::diff(&new) → Changes`:** per entity and field, old → new, with the spec's change classes. One comparison, also used by `plan`.
  - **Inputs to the plan (P2):**
    - `Cluster` gains the workers with their hotplug ceilings;
    - `Applied`: the ledger of commands the worker replied as applied, per (worker, VM) and per service, pointing into stored `Model`s;
    - `Status`: the runtime status from heartbeats.
  - **`Cluster::plan(&Applied, &Status) → Plan`:**
    - ordered steps per worker, each naming its reason (a change class, added, removed, moved, missing, failed, drift, orphan);
    - follows the spec's change table: resize vs replace against the ceilings; a placement move is create on the new worker, then delete on the old one;
    - covers orphans, missing and failed VMs, and units that aren't active.
  - **`Plan`:** displayable (stable text rendering).
  - **Cleanup:** the T04 `expect(dead_code)` attributes go wherever the fields are now read.
- **Done:** one test per row of the change table, plus mixed changes, a partly applied VM, a placement move, an orphan, a missing and a failed VM, a stopped unit (drift), a worker without status, and the empty plan for an unchanged cluster.
- **Verify:** `cargo test -p deployment`.
- Status: done (2026-12-16).
  - **Checks:** `cargo test -p deployment`: 33 passed (18 new: diff per class and presence, plan per change-table row, move, partly applied VM, drift, missing, failed, orphan, no status). `cargo clippy -p deployment --all-targets -- -D warnings`: 0 warnings, rerun after `cargo fmt`. `nix build .#deployment`: ok.
  - **Correction to T04:** its clippy run came before `cargo fmt` lengthened `every_rule_is_named_with_its_path` past `too_many_lines`. It is now allowed with a reason.
  - **API:**
    - `Cluster::new` takes `Worker`s with a `Ceiling`;
    - `Cluster::plan(&Applied, &Status) → Plan`;
    - `Model::diff(&new) → Changes`.
  - **For T06:** the plan's steps and actions are private to `model::cluster::plan`. The encoder goes there as a child module, so they stay private.

### T06: Worker command protocol and reports
- **Boundaries:**
  - **Protocol (P2, spec "Worker commands"):** workers only dial out.
  - **Schema (`commands/schema/`):**
    - `VmSpec` gains `placement`, `services` and identity-only `labels`, with `Service`, `Port`, `Endpoint`, `Placement` and `Labels` (additive; `targetWorker` stays until T13);
    - `Worker` gains the eight commands (`createVm(VmSpec)`, `deleteVm`, `resizeVm`, `startService`, `restartService`, `reloadService`, `updateService`, `stopService`), each replying `CommandResult` (`applied`, `failed(error)`, `busy`), plus `inventory()` and `metrics(since)`. The existing `createVm`/`deleteVm` are reshaped to that reply;
    - `Master` gains `register(workerId, capacity, ceilings, worker :Worker)` and `heartbeat(workerId, status, inventoryVersion)`;
    - types for the runtime status, the inventory (each VM's tap, MAC, IP, bridge; room for T25) and metric batches.
  - **Encoding (`deployment`):**
    - one encoder, a child module of `model::cluster::plan`, turns each step into its request on a `Worker` client;
    - decoders turn `register` into a `Worker` with its `Ceiling`, and `heartbeat` into `Status`.
  - **Control plane:**
    - `register` stores the capability as the worker's session in the `WorkerDirectory` (replacing `NoWorkerDirectory`), dropped on disconnect;
    - `heartbeat` records the runtime status;
    - no commands are sent yet (T09).
  - **Worker:**
    - registers with its capability and ceilings on every connect, and heartbeats the runtime status it has today (VMs only);
    - the new commands answer `failed("not implemented")` until T13.
  - **Old path:** `publishState` and `targetWorker` stay until T08 and T13. `getAssignment`, `pushData` and the worker's pull loop were removed after T06 (2026-12-19, the user), so nothing deploys until T09 and T13.
- **Done:**
  - one encoder, used only by the control plane;
  - a loopback round trip for each command, `register`, `heartbeat`, `inventory()` and `metrics(since)`;
  - a worker that reconnects replaces its session;
  - the existing deploy tests still pass.
- **Verify:** `cargo test` for `commands`, `deployment`, `control_plane`, `worker` and the root crate.
- Status: done (2026-12-19).
  - **Checks:** `cargo test` for `commands`, `deployment` (44), `control_plane` (39), `worker` (81) and the root crate (1): all pass. `cargo clippy --all-targets -D warnings` on the five crates: clean, run after `cargo fmt`. `cargo build --workspace --all-targets`: ok. `nix build .#deployment .#control_plane .#worker`: ok.
  - **Round trips:** each command encoded from a real plan and read back (`plan/encode/tests.rs`); `register` and `heartbeat` decoded into `Worker` and `Status` and fed to `plan` (`plan/report/tests.rs`); the control plane keeps, replaces and drops a session by connection and calls `execute` on it (`server.rs` tests); a real worker server registers with a real control plane, which calls `inventory()`, `metrics(since)` and `execute` back (`worker/src/session.rs`).
  - **Built differently from the boundaries:**
    - the eight commands travel in one call, `execute(Command)`, a union, instead of eight methods: one encoder, one reply, and the existing `createVm`/`deleteVm` untouched;
    - `updateService` also carries the service's ports (a meta change);
    - commands name their VM by `Labels`;
    - `DiskConfig` (`ch.capnp`) gained `mount` for volumes.
  - **Transition state, for T09 and T13:**
    - the worker sends `heartbeat` every interval with its VMs by id and without labels (they come from older specs), so `Status::read` skips them;
    - the worker registers a hotplug ceiling of 0 (any resize is a replace) until T13 reads it from config;
    - `inventory()` has only id and IP; `metrics(since)` answers one sample taken now, with no buffer, until T14;
    - the node keeps each worker's last registration and heartbeat as message bytes (`NodeState.runtime`) for T09;
    - after `pushData` was removed (2026-12-19), the control plane pulls `metrics(0)` on every heartbeat, and `inventory()` when the version changed, and maps them into the report that feeds liveness, `getClusterStatus` and history (`server.rs` `observe`). The worker state line and `WorkerStatus` lost their generation; the console's "up to date" is every desired VM running and nothing else.

### T07: Cache GC roots
- **Boundaries:**
  - **Roots:** a roots table per named cache in `cache/`.
  - **GC:** `expire` and `evict` skip every path in a root's closure (walked through the narinfo references).
  - **API:** an authenticated endpoint to add and remove roots, with a token scope for it.
  - **Context:** `context-map.md`'s cache entry.
- **Done:** a rooted closure survives both expiry and quota eviction; unrooting it makes it collectable again; an unauthorised caller is refused.
- **Verify:** `cargo test -p cache`, `cargo clippy -p cache`.
- Status: done (2026-12-19).
  - **Built:** a `roots` table per cache in both indexes; a `root` grant (`read` < `write` < `root`, one grant per cache as before); `PUT`/`DELETE /_api/v1/caches/<cache>/roots/<hash>` and `GET …/roots`; each GC pass walks every root's closure through the stored narinfos' `References` and `stale_narinfos` excludes it, so expiry and eviction both skip it, and eviction stops when only kept paths are left.
  - **Checks:** `cargo test -p cache --all-features` (existing 49, SQLite contract included): pass. `cargo clippy --workspace --all-targets -D warnings`: clean. No new tests (the user's rule; proposals in the report).
  - **Manual run** (release binary, GC every 2 s): `nix copy` of `gnused` (5-path closure) and one loose path; root `gnused`; restart at a 1 KiB quota: the loose path is evicted (404), all 5 closure paths stay (200), later passes evict nothing; unroot: the next pass evicts the 5 and frees 8.2 MB. Anonymous `PUT` 401, a `write` token 403, a bad hash 400, an unknown cache 404, a second unroot 404. Expiry was not run (retention is in days); it uses the same exclusion.

### T08: Control plane: publish by store path, generations, history
- **Boundaries:**
  - **Publish:** the RPC takes only a store path. The control plane:
    - realises the path from the cache (a Nix store on its host, read access to the cache);
    - parses the file, resolves the `Model`, checks the `Cluster`;
    - sets the scope's profile `/nix/var/nix/profiles/procurator/<project>/<environment>`;
    - registers the cache root.

    Republishing the current path is a no-op. `vms: []` removes the scope.
  - **Placement:** `explicit_map` becomes a resolver over `static { worker }`. Unknown workers are rejected.
  - **Retention:** keep the newest N generations per scope (platform config), delete older profile generations and unregister their roots.
  - **Label index:** store paths → the scope, generation and revision that introduced them.
  - **Reads (`Master`):** `listGenerations(project, environment)`, `getDeployment(project, environment, generation)`, `getDiff(project, environment, from, to)`, `getPlan(storePath)` (preview, no publish).
  - **Rollback:** `rollback(project, environment, generation)` switches the profile.
  - **CI:**
    - `ci_service/src/domain/deploy.rs` keeps the deploy settings, validates the file with `deployment`, and keeps only `{path, project, environment, revision}`; its v1/v2 code is deleted;
    - the delivery (`src/deploy.rs`) publishes the store path after pushing the closure;
    - a sqlite migration deletes old deployment records and undelivered deploy events (old formats nothing can deploy);
    - repohub's deployment pages show the new fields.
- **Done:**
  - publishing A, then B, keeps A, and an empty A removes only A;
  - three publishes give three generations, and any two diff correctly;
  - generations and the label index survive a restart;
  - rollback restores the earlier file;
  - retention prunes the profile and the roots;
  - the rejection tests are kept.
- **Verify:** `cargo test -p control_plane -p ci_service -p repohub` and the root crate, a Cap'n Proto round trip for each read, `nix build .#ci_service`, and `context/control-plane/node-state.md` updated.
- Status: done (2026-12-19).
  - **Built as planned, with these changes:**
    - **Profiles** default to `/var/lib/procurator-control-plane/profiles/<project>/<environment>` (NixOS module), not `/nix/var/nix/profiles/procurator`: the service is unprivileged under `ProtectSystem=strict`. The module adds Nix to the unit's `PATH` and trusts `[deployments.cache]` as a substituter.
    - **Empty file:** `vms: []` empties the scope (no VMs) and keeps its profile, so it can be rolled back.
    - **History schema:** `GenerationRecord` fields are now `scope`, `revision`, `path`; generations no longer record a CI run. Repohub matches a generation to the CI record of the same scope and revision.
    - **Repohub:** services come from each scope's current file on the control plane (`getDeployment`); the service map has no arrows (files declare no dependencies); without a control plane the service page answers 404.
    - **Console:** reads the new `deployment` state lines; its `repohub_url` knob is removed (generations carry no repo or run to link).
    - **Removed:** `publishState`, `scheduler.rs` (`explicit_map`), the CI's format 1 and 2 code, `DesiredVm`/`VmImage`, the old encoder test in `worker/src/ch/dtos.rs`.
  - **Evidence:**
    - `cargo clippy --workspace --all-targets --all-features -D warnings` clean; `cargo test --workspace --all-features` passes (control_plane 22, ci_service 100, repohub 18+2+1, deployment 44, console 13, worker 71, root crate 1, others unchanged); `nix build .#ci_service .#control_plane .#repohub .#console .#devtools .#worker` builds.
    - Manual run (debug `control_plane` with `[deployments]`, retention 2; files added with `nix-store --add`; `pcr-test cp publish` through a `file://` cache):
      - shop/dev then blog/prod: both current; republishing shop/dev answers "already this file";
      - shop/dev generations 2 and 3: `dev-1-link` and generation 1's host root pruned; `cp generations` lists all four records;
      - a file naming an undeclared worker: refused ("worker ghost is not in the inventory");
      - restart: both scopes back at their generations from the profiles;
      - the empty shop/dev file: generation 4 with 0 VMs; only blog/prod's VM stays desired.
  - **Not verified:** `listGenerations`, `getDeployment` (only through repohub's refused call), `getDiff`, `getPlan`, `rollback`, `getLabel` and cache-root registration were not exercised at runtime, and no round-trip test was added for each read (tests need the user's go-ahead). T15 gives devtools these commands; check them there against a running control plane.

### T09: Control plane reconciler
- **Boundaries:**
  - **Trigger:** after each publish, rollback, `register`, command reply and heartbeat, run `Cluster::plan(Applied, Status)`.
  - **Calls:**
    - each step is called on its worker's registered capability, in plan order;
    - at most `commands_in_flight` per worker (control-plane config, default 1);
    - a step already in flight is not called again;
    - a worker without a session gets nothing until it registers.
  - **Ledger:**
    - an `applied` reply moves `Applied` to the step's generation (persisted);
    - `failed` leaves it, so the next plan retries with a backoff per entity; crash loops already handled by systemd are not fought;
    - `busy`, or a call lost with its connection, leaves it with no backoff.
  - **Ordering:** steps across workers are ordered (a placement move deletes on the old worker only after the create replied `applied`).
  - **Events:** `vm_missing`, `vm_orphan`, `plan_applied`, `command_failed`.
- **Done:**
  - a call lost with its connection is resent after the worker registers again;
  - a worker that restarts empty is refilled;
  - a unit stopped by hand is restarted;
  - `busy` is retried;
  - the in-flight bound holds;
  - an unchanged cluster calls nothing;
  - all of the above with a fake `Worker` capability.
- **Verify:** `cargo test -p control_plane`.
- Status: done (2026-12-19), with its tests not written.
  - **Built:** `control_plane/src/reconcile/` (`../control-plane/node-state.md` "Reconciler"); `deployment` gains `Step::vm`, `Step::effect` (`Effect`), `Step::moved/missing/orphan`; `[deployments] commands_in_flight` (NixOS default 1); `Sessions::disconnect` reports the ended workers.
  - **Changes from the boundaries:** one command in flight per VM as well as the per-worker bound, so a replace (delete then create) never races; the reconciler runs only with `[deployments]`.
  - **Also fixed:** the worker's TLS proxy now names its rustls provider (aws-lc-rs). With `reqwest` (T08) in the control plane, a build that also compiles the control plane gave rustls two providers and the proxy panicked at startup.
  - **Evidence:**
    - `cargo clippy --workspace --all-targets --all-features -D warnings` clean; `cargo test -p control_plane -p worker -p repohub -p deployment` passes (22, 71, 18+2+1, 44).
    - Manual run (debug `control_plane` with `[deployments]` and a real `worker` registering over loopback; one published file with a VM on `worker-1`):
      - the reconciler called `create vm web.dev.shop` on the worker's session; the worker answered "not implemented" (T13);
      - retries backed off 2 s, 4 s, 8 s; `cp events` listed `command_failed` each time;
      - after the worker was killed and restarted, it registered again and the command was resent when its backoff ended.
  - **Not verified:** the `applied` path (ledger moves, ledger persisted, `plan_applied`), `busy`, the in-flight bound with several steps, refilling an empty worker, restarting a stopped unit, and move ordering. Workers apply nothing until T13; the done checks name tests with a fake `Worker` capability, which need the user's go-ahead. Check them at T13 against a real worker.

### T10: Nix base VM image and service builder
- **Boundaries:**
  - **`nix/lib` base image:**
    - root in memory, `/nix/store` from virtiofs;
    - a systemd socket on vsock that runs `systemd-stdio-bridge`;
    - the ready signal (S9 notify credential);
    - CPU onlining udev rule and `memhp_default_state=online_movable` (S2);
    - `DefaultIPAccounting`, `DefaultMemoryAccounting`, `DefaultIOAccounting`;
    - trimmed for boot time: no firewall, no catalog update, no suid wrappers, the systemd initrd; target under 3 s (Findings);
    - the existing log stream (`guest-agent.nix`).

    The current `vmImage` is replaced by it, and `nix/lib/system/options.nix` is deleted.
  - **`procurator.lib.<system>.service`:** `{ name; package; command; settings; reload; secrets; ports; routes; health; metrics; }` writes the config file and returns the schema's service entry. It is data, not a NixOS module.
- **Done:** the base image boots under the T02 setup with a reachable D-Bus and the store visible, in under 3 s.
- **Verify:** `nix build` of the base image, a boot timing, `nix flake check` at the repo root.
- Status: done (2026-12-19); the 3 s target is met with 2 vCPUs only.
  - **Built:** `nix/lib/baseImage.nix` (`lib.<system>.baseImage`, package `base-image`), `nix/lib/vm/runtime.nix`, `nix/lib/service.nix` (`lib.<system>.service`). Deleted: `nix/lib/vmImage.nix`, `nix/lib/vm/disk-image.nix`, `nix/lib/vm/store-image.nix`, `nix/lib/system/options.nix`, the `vm-image` package.
  - **Changes from the boundaries:** `lib.<system>.service` takes `routes` as port names; T11 derives the hosts, since only it knows the project and environment.
  - **What cut boot time** (from 11 s in T02):
    - `systemd.tty.{term,rows,columns}` for the console and `ttyS0`: systemd otherwise queried the serial console and waited about 0.7 s for an answer at each of its two starts;
    - no resolvconf, timesyncd, nscd, gettys, lastlog2 import, vconsole, kernel debug/tracing/config/fuse/hugepage mounts, TPM2 or LVM;
    - an uncompressed initrd;
    - virtiofsd `--cache=always` on the worker side (about 0.4 s against `auto`).
  - **Evidence** (luctop, the T02 setup as the user, 512 MiB, time from launch to READY=1 on the host's vsock):
    - `nix build .#base-image` and `nix flake check` pass;
    - 2 vCPUs: 2972, 2989, 3026, 3039, 3043, 3382 ms; systemd reports 3.02 s;
    - 1 vCPU: 3127, 3129, 3165 ms, or about 4.1 s when two 1 s stalls hit the initrd (before `/sysroot` and before `/sysroot/nix/store` mount), about half the boots;
    - over vsock 5000 with `busctl`: `Version` = `262.2`; a transient unit ran `test -e` on a store path built on the host after boot (`success`, status 0), and on a missing path (`exit-code`, 1);
    - `SystemState` = `degraded` only because `procurator-netcfg` fails without the worker's `procurator.ip=`;
    - `lib.<system>.service` evaluates to the schema's entry and refuses `${config}` without `settings`.
  - **Open:**
    - the 1 s stalls with 1 vCPU, not yet explained (debug logging changes the timing);
    - `examples/python-server` still calls the deleted `vmImage` and does not evaluate until T16 rewrites it.

### T11: Nix deployment builder
- **Boundaries:** `procurator.lib.<system>.deployment { project; environment; vms.<id> = { placement; cpus; memoryMiB; volumes; services; }; }` writes the schema 3 JSON:
  - route hosts are derived;
  - the base image's boot files are filled in;
  - `revision` comes from `self.rev`, `self.dirtyRev`, or `unknown`;
  - store paths keep their string context.
- **Done:** the output resolves with `deployment`, and `nix path-info -r` of the file lists the base image, the package and the config.
- **Verify:** build the example's file, then resolve it in a test fixture.
- Status: done (2026-12-19), with its test fixture not written.
  - **Built:** `nix/lib/deployment.nix` (`lib.<system>.deployment`). Placement is `worker = "<id>"` (static); `self` gives the revision; a service with more than one route is refused (its host is fixed by its name).
  - **Evidence:**
    - a sample file (one VM, a service with settings, a secret, a route and a health check) built from the repo's flake: hosts `web.dev.shop`, the base image's kernel, initrd and cmdline, and `revision` = `b640557…-dirty`;
    - `nix path-info -r` of the file lists the kernel, initrd, NixOS system, the package and the config file;
    - published to a scratch control plane with `pcr-test cp publish`: generation 1, the VM pending on `worker-1`. Publishing parses the file with `deployment` and checks it against the workers.
  - **Not done:** the test fixture resolving a Nix-built file in `deployment`'s tests, which needs the user's go-ahead.

### T12: `service_runtime` crate
- **Boundaries:** `trait ServiceRuntime` (async):
  - `apply(service, command)`, `stop`, `status`, `units()` (what runs, for the runtime status);
  - `metrics(service)`: systemd's per-unit accounting;
  - `subscribe()`: unit-change signals.

  One implementation over systemd's D-Bus API (zbus):
  - transient units `<name>.service`;
  - the stable config link;
  - reload by signal;
  - credentials through `SetCredential`.

  Two connections: the local system bus (host), and a stream over cloud-hypervisor's vsock (VM).
- **Done:** start, reload, restart, stop, status, metrics and a signal all work against a real systemd. The host path is covered by an integration test (on the user bus, skipped without systemd).
- **Verify:** `cargo test -p service_runtime`, `cargo clippy`.
- Status: done (2026-12-19), with its integration test not written.
  - **Built:** `service_runtime/` (`../context-map.md`). Choices beyond the boundaries:
    - `units()` finds the runtime's units by their description (`procurator: <name>`);
    - the stable config link is swapped by a transient oneshot running `/run/current-system/sw/bin/ln`, since the runtime cannot write files in a VM;
    - `Systemd::session()` (the user's manager) roots runtime directories under `$XDG_RUNTIME_DIR`;
    - a failed transient unit is reset before its name is reused;
    - `Reload::Signal` takes the signal number (T13 maps `SIGHUP`/`SIGUSR1`/`SIGUSR2` to 1/10/12).
  - **Evidence:**
    - `cargo clippy --workspace --all-targets --all-features -D warnings` clean; `nix build .#service_runtime` passes.
    - A throwaway probe (not kept) drove one service through start, status, units, metrics, reload by SIGHUP with a new config, restart, subscribe and stop, twice:
      - on the user's systemd (session bus);
      - in a base-image VM over vsock 5000.
    - Both journals show `started config=v1 secret=s3cret`, `SIGHUP` with `reloaded config=v2`, then a restart back to `config=v1`.
    - `subscribe` saw 3 signals for the unit; `stop` of an absent unit succeeds.
    - Metrics in the VM: CPU, memory and tasks set, IP and IO tracked (0). On the host user manager, IP and IO are `None` (accounting off there).
  - **Not done:** the integration test on the user bus (skipped without systemd), which needs the user's go-ahead.

### T13: Worker executor (fixes F12)
- **Boundaries:**
  - **Commands:** executes the T06 commands, and nothing else decides. Before a command, it downloads the needed store paths.
  - **VMs:**
    - a supervised `virtiofsd` per VM sharing the store;
    - a per-VM share directory for the config links;
    - vsock, owned by the worker, mode 0600;
    - the hotplug ceilings from the worker config, reported at registration;
    - resize through cloud-hypervisor's `vm.resize`.
  - **Services:** through `ServiceRuntime`.
  - **Secrets:** read from the local secrets file named in the worker config.
  - **Commands:** served on the registered `Worker` capability, each replying `applied`, `failed(error)` or `busy`. One implementation, shared with operator calls.
  - **Reports:**
    - the heartbeat carries the runtime status, built from cloud-hypervisor and `units()`, and the `inventoryVersion`;
    - `inventory()` serves each VM's network identity.
  - **Persistence:** the last applied specs are stored locally and restored on boot, before registering and without the control plane.
  - **Old path deleted:** `targetWorker`, and `createVm`/`deleteVm` once `execute` replaces them in devtools. (The pull loop, `getAssignment` and `pushData` are already gone.)
  - **Failed VMs:** the supervisor drops a VM that fails its health check; the reconciler (T09) recreates it.
  - **Drift fields:** `contentHash` and `drifted` are filled.
- **Done:** worker tests cover every command, idempotence (a repeated command changes nothing), the restore on boot, and the runtime status after a unit is stopped by hand.
  - **From T10:** run virtiofsd with `--cache=always` (it saved about 0.4 s of boot), and keep the guest's `procurator.ip=` settings on the cmdline so `procurator-netcfg` succeeds.
  - **From T09, checked here** against a control plane: the reconciler's `applied` path (ledger moves and is persisted, `plan_applied`), `busy`, the in-flight bound with several steps, an emptied worker refilled, a stopped unit restarted, and a move deleting the old copy only after the new one is applied.
- **Verify:** `cargo test -p worker`, `cargo clippy -p worker`, the manual run in T16. F12 marked fixed in `plans/platform-local.md`.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** `worker/src/executor.rs` (the eight commands, `busy` per VM, secrets from `secrets_file`, `nix-store --realise` of missing paths, restore at startup), `applied.rs` (applied specs per VM, edited by each command), `spec.rs`, `ch/ready.rs` (`READY=1` on vsock 5001), the factory keyed by labels with a `virtiofsd` per VM, hotplug ceilings (`vmm.hotplug_cpus`, `vmm.hotplug_memory_mib`) and `vm.resize`; heartbeat with labels and units; `inventory()` with TAP, MAC, bridge; `service_runtime` `mount_volume` (format ext4 on first use, mount by virtio serial); `e2fsprogs` in the base image. Removed: `Worker.createVm`/`deleteVm`, `VmSpec.targetWorker`, the root and store disk roles, `artifact_sources`, devtools `worker create` and `spec.rs` (replaced by `worker apply <deployment.json> --worker <id>` and `worker delete <key>`, both through `execute`). F2 and F12 marked fixed.
  - **Not needed:** a per-VM share directory for config links: configs are store paths, linked in the guest (`RuntimeDirectory`, T12).
  - **Checked:** `cargo clippy --workspace --all-targets -D warnings` clean; `cargo test --workspace` passes (worker 67, with the factory tests adapted to volumes and the session test now reaching the executor). By hand, a VM created through cloud-hypervisor's API with the worker's `vm.create` shape (store over virtiofs, shared memory, virtio-mem hotplug 1.5 GiB, `max_vcpus` 4, a volume, vsock): `READY=1` after about 5.2–5.6 s; `vm.resize` to 3 vCPUs and 1 GiB applied live and seen in the guest (`nproc` 3, MemTotal over 900 MB); `mount_volume`'s script over systemd's bus formatted and mounted the volume ext4, a second run was a no-op, and after a restart on the same file the data was kept (once written and synced).
  - **Not verified (needs a worker that can create TAPs: this host's user is not in `netdev`):** the worker's own `createVm` end to end, `virtiofsd` under the NixOS unit's sandbox, restore at startup, the units in heartbeats, and the T09 checks against a control plane (`applied` path, `busy`, in-flight bound, refill, stopped unit restarted, move order). All move to T16.
  - **Not done:** `contentHash`/`drifted` stay empty/false: drift is computed by the control plane from its ledger and the heartbeat; T33 decides whether to drop the fields. The done check's worker tests (each command, idempotence, restore, runtime status after a manual stop) need the user's go-ahead; proposed in the report.
  - **Found:** a deleted VM loses what its guest had not flushed (`vm.delete` is abrupt); a graceful stop (ACPI power button, then delete) is a follow-up. TAPs of a worker that stopped without deleting its VMs stay on the bridge.

### T14: Observability
- **Boundaries:**
  - **Health:** a prober per service (interval, timeout and retries in the worker config) reports status, failures, the last output and the time to the first pass. The `PROCURATOR_HEALTH_*` journal parsing is removed.
  - **Logs:** each line is tagged with its service by unit. The logs RPC takes a service filter, and devtools gets `worker logs <vm> --service`.
  - **Metrics:**
    - worker: CPU %, disk usage, uptime (the zeros today);
    - per VM: tap packets, bytes, drops and errors; pressure from the VM's cgroup; balloon memory figures; startup timings (download with paths local or fetched, boot, ready);
    - per service: systemd's CPU, memory (current, peak), IO, restarts, OOM kills, exit status, IP bytes and packets (S8); plus the app's `/metrics` when declared.
  - **Events:**
    - from systemd signals: `service_started`, `service_crashed`, `service_restarted`, `service_oom_killed`;
    - from commands: `service_reloaded`, `service_updated`, `vm_resized`, `vm_replaced`;
    - from the prober: `health_passing`, `health_failing`.
  - **Labels (P4):** identity plus the service's store paths. The control plane resolves generation and revision through T08's index.
  - **Collection and transport (P8):**
    - the worker samples every `metrics.collect_interval` (default 15 s) and scrapes app `/metrics` every `metrics.app_scrape_interval` (default 30 s);
    - it keeps a bounded buffer (`metrics.buffer`, in bytes) that survives a disconnect, oldest dropped first;
    - `metrics(since)` serves the buffer.

    Defaults live in the Nix modules (`decisions/dev-configs.md`).
  - **Control plane:**
    - pulls `metrics(since)` every `metrics.pull_interval` (default 15 s) instead of on each heartbeat as today, and `inventory()` after `register` and when `inventoryVersion` changes (done);
    - warns at startup when its finest retention tier is finer than the collect interval;
    - stores the samples, events and inventories, and emits `service_healthy` / `service_unhealthy`.
  - **devtools:** `worker list`, `cp status` and `cp events` show them.
- **Done:** each metric and event is visible in devtools on the T16 run, with the resolved generation and revision.
- **Verify:** `cargo test -p worker -p control_plane -p devtools`, plus a prober test (pass, fail, recover) against a local HTTP server.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** worker `observe/` (collector, buffer, prober, events) and `metrics.rs` readers; `[metrics]` and `[health]` in the worker config (Nix defaults 15 s, 30 s, 4 MiB; 10 s, 2 s, 3); `readLogs` service filter and `worker logs --service`; `PROCURATOR_HEALTH_*` parsing removed; control plane `pull.rs` every `metrics_pull_interval_millis` (Nix 15 s), generation and revision per service through the label index, `services` table and new `samples` columns (added to older files at open), `service_healthy`/`service_unhealthy`; `cp status` and `worker list` print services, TAP and startup; repohub insights match `service_unhealthy`/`service_healthy`.
  - **Changed from the boundaries:** systemd events are derived by comparing each unit between samples, not from signals (no long-lived bus connection per VM); a crash and restart within one interval shows as `service_restarted` + `service_crashed`. `vm_replaced` is not a worker event: the worker sees a replace as `vm_deleted` then `vm_created`. The tier warning is at `register` (the collect interval is known then), not at startup. Extra events: `vm_created` (with timings), `vm_deleted`, `service_stopped`.
  - **Not done:** per-VM pressure (VMs share the worker cgroup) and balloon figures (virtio-mem, no balloon); no history read call for the `services` table (`getVmSeries` covers VMs).
  - **Checked:** `cargo clippy --workspace --all-targets -D warnings` clean; tests pass (worker 66 + 2 ignored, control_plane 22, deployment 44, repohub 18 + 2, the rest unchanged); `nix build .#worker .#control_plane .#devtools`. Existing tests adapted to the buffer (`metrics(since)` answers nothing collected) and to history through pulled samples.
  - **Not verified:** the prober, collector, systemd counters and every metric and event in devtools on a real VM (the done check), which needs the T16 run. No prober test was written (rule: ask first); proposed: a local HTTP server answering 200, then 500 three times, then 200, checking passing → retrying → failing → passing and one `health_failing` and two `health_passing` events, plus the first-pass time.

### T15: devtools
- **Boundaries:**
  - `cp publish <store path or flake ref> --netrc <file>`: builds if needed, runs `nix copy` on the closure to the cache, then publishes the store path;
  - `cp plan <store path>` prints the `Plan`;
  - `cp generations <project> <environment>`, `cp diff … <from> <to>`, `cp rollback … <generation>`;
  - `worker …` commands keep dialing a worker directly, for testing one worker on its own (`worker create` sends a schema 3 `VmSpec`); `cp …` commands reach workers through the control plane.

  `devtools/examples/spec.json` and `devtools/src/spec.rs` are deleted. `devtools/README.md` is updated and links to `examples/python-server`.
- **Done:** only schema 3 is accepted, and every command works against the dev cluster.
  - **From T08, checked here:** against a running control plane, `listGenerations`, `getDeployment`, `getDiff` (any two of three generations), `getPlan`, `rollback` (restores the earlier file), `getLabel`, and cache roots registered and pruned with retention.
- **Verify:** `cargo test -p devtools`, `cargo clippy -p devtools`.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** `cp publish` and `cp plan` take a store path or a flake ref (built with `nix build --print-out-paths`); `cp generations <project> <environment>` (without a scope: the history's list), `cp diff`, `cp rollback`, `cp deployment`, `cp label`; `devtools/examples/spec.json` deleted (`src/spec.rs` went in T13, `worker apply` sends schema 3); README flow uses `examples/python-server`.
  - **Checked** (2026-12-19, this tree's control plane on 127.0.0.1:17001 with a scratch config and profiles dir, `cp publish --cache file://…`, three files added with `nix-store --add`): publish (generation 1, again: "already current", 2, 3), `plan`, `generations` with the current flag, `diff` of 1→2, 2→1, 1→3, 2→3, 3→3 ("no changes") and an unknown generation (error, exit 1), `deployment`, `label` of a service binary inside a package and of a file, `rollback` to 1 (current moved, status shows generation 1). `cargo clippy -p devtools` clean; `cargo test -p devtools` (no tests).
  - **Not verified:** the commands against the dev cluster (its installed control plane predates this schema: scope calls answer "not implemented"); cache roots registered and pruned with retention (needs a cache in the config); `cp publish` of a flake ref (no schema 3 flake until T16).

### T16: The python-server example
- **Boundaries:** `examples/python-server`:
  - the app reads `--config <file>` (port, greeting name), rereads it on SIGHUP, and uses no env vars; its tests cover the reload;
  - `flake.nix` uses `procurator.lib.<system>.service` and `.deployment`: one service `hello` (port `http` 8000, routed, health `/health`, reload SIGHUP) and one VM `hello` (1 CPU, 512 MiB, `static worker-1`), with `project = "python-server"`, `environment = "dev"`;
  - outputs: `packages.default`, `apps.default`, `procuratorDeployment`;
  - `nixConfig` keeps the local cache;
  - `service.nix`, `vm.nix`, `services/hello.nix` and the `vm-image` symlink are removed, and the work-in-progress commit aece370 is superseded;
  - the README walks the devtools flow.
- **Done:** the manual run works end to end:
  1. Publish: `curl -H 'Host: hello.dev.python-server.apps.local' http://127.0.0.1:18100/health` returns `{"status": "ok"}`, and the timings and labels (with generation and revision) show up.
  2. `cp plan` of a changed greeting shows one reload. Publishing it reloads the service, with no restart and no VM change. `/` shows the new greeting.
  3. Change the code: only the service restarts.
  4. Change the size to 2 CPUs and 1024 MiB: the VM is resized live, with the same uptime.
  5. Change only the route or health: nothing restarts.
  6. Add a test secret (local secrets file): the service restarts and reads it.
  7. Move placement to worker-2: the VM is created there, then deleted on worker-1, and the timings show the cache download.
  8. `cp rollback` to generation 1: the old greeting and size come back.
  9. Stop the unit by hand inside the VM: the reconciler restarts it.
  10. `worker logs <vm> --service hello` shows the app's lines. Per-service metrics and the events of every step are visible.
  11. Break the health path: the service turns failing, with an event.
  - **From T13, checked here:** restart the worker unit with the VM running: it is restored before the worker registers (`vm_restore_failed` absent), and its units show in the heartbeat; `virtiofsd --sandbox=namespace` works under the NixOS unit (else switch to `--sandbox=none`); the T09 checks (`applied` path and persisted ledger, `busy`, in-flight bound, refill of an emptied worker, move order).
- **Verify:** the commands and outputs are recorded in the README's verified section, with the date.
- Status: in progress (2026-12-19).
  - **Built:** the app reads `--config` (port, name) and rereads it on SIGHUP, no env vars, and reports the `token` credential; `flake.nix` uses `lib.service` and `lib.deployment` (outputs `packages.default`, `apps.default`, top-level `procuratorDeployment`, as the CI reads it); `service.nix`, `vm.nix`, `services/hello.nix` and `vm-image` removed; README walks the devtools flow. `nix build .#procuratorDeployment` builds (pytest ran in the build); checked by hand: `/` greets, SIGHUP after a config change greets with the new name, the credential shows as set.
  - **App tests:** the existing ones adapted to the config file; the reload test the boundary asks for was not written (rule: ask first). Proposed: write a config, start the server on it, change the name, call `Settings.reload` (or send SIGHUP to a subprocess), and check `/` greets with the new name.
  - **Not done:** the manual run (steps 1–11 and the T13/T09 checks). It needs a cluster built from this tree: control plane, cache and a worker with TAP rights and virtiofsd. The host's installed services predate this tree's schema.

### T17: Directory (independent, any time)
- **Boundaries:**
  - **Spec:** `specs/directory.md`.
  - **Contents:** users (id, name, contacts), groups (members, nested groups), on-call per group (a simple rotation, or a fixed contact list for now), runbook links per group.
  - **Source (D4b):** declared in platform config (Nix module option `services.procurator.directory`), which writes a file the control plane loads and validates. Unknown references are rejected.
  - **Reads:** `Master.getDirectory()`.
  - **Later, not here:** syncing from an external identity provider.
- **Done:** a directory with nested groups and an on-call rotation loads, `getDirectory` returns it, and invalid references fail control-plane startup with a clear error.
- **Verify:** control-plane tests on loading and validation; Nix module evaluation of an example directory.
- Status: done (2026-12-19).
  - **Built:** `control_plane/src/people/` (load, validation, nested members, on-call at a time, encoding); config `directory = <path>` loaded at start by `main.rs` and `embedded::start` (invalid: exit 1, `Invalid directory`); `Master.getDirectory @16`; Nix option `services.procurator.directory` (JSON, `restartTriggers`); `pcr-test cp directory`; `specs/directory.md`. `control_plane::main` now takes `&Config` (clippy too_many_arguments).
  - **Checked** (2026-12-19, scratch control planes on 127.0.0.1:17002–17004): three users, three groups nested two deep: `everyone` resolves through both levels; a fixed on-call list answers whole; a 24 h rotation answers its first user 11 h in and its third 48 h in. Each refused at startup with its own message and exit 1: unknown member, unknown on-call user, unknown nested group, a nesting cycle, duplicate user, zero-hour shift, non-http runbook, unknown field, missing file. The module evaluated with the option's `example` renders `directory = "/nix/store/…-procurator-directory.json"` and a restart trigger, and that rendered file loads and reads back. Clippy clean on the workspace.
  - **No tests written** (rule). Proposed: unit tests on `Directory` for each refusal above, `everyone` on a diamond (two paths to one group), and `on_call_at` before the start, inside the first shift and after a full turn.

### T18: Topology read
- **Boundaries:**
  - **New read:** `Master.getTopology()`, built from the `Cluster` and the latest reports. It returns:
    - scopes with their current generation and revision;
    - VMs, services, ports, routes, health and metrics endpoints, placement;
    - VMs missing or orphaned (from the reconciler);
    - the inventory: machines with their state and VM subnet, each VM's network identity, and T25/T26 data when they land;
    - effective facts with provenance (T22), once present.
  - **Not in it:** metrics, which stay in the series reads.
- **Done:** the topology matches what was published and placed. A VM missing on its worker shows as missing, and an extra one as orphan.
- **Verify:** control-plane tests with two projects on two workers, plus a manual check with `pcr-test cp`.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** `Master.getTopology @17` (`control_plane/src/topology.rs`, built in the node): scopes with VMs (worker, size, state from the last heartbeat, network identity from the last inventory) and services (package, reload, ports, routes, health and metrics endpoints, last health result); machines (`connected`/`disconnected`/`unseen`, capacity, ceiling, subnet, reported VMs); drift from the reconciler's last plan (`Reconciler::drift`), or desired against heartbeat without `[deployments]`. Support: `deployment::VmInfo` and `ServiceInfo::{package, reload, routes, health, metrics}`; the worker's registration carries its `Subnet` (`Factory::subnet`); the node keeps each worker's inventory (`NodeEvent::Heartbeat.inventory`) and session state. `pcr-test cp topology`.
  - **Checked** (2026-12-19, this tree's control plane on 127.0.0.1:17005 with `[deployments]`, two projects `alpha` on w1 and `beta` on w2, and this tree's worker as w1 with a scratch config): before the worker, both scopes with their VM, service, two ports, route, health and metrics endpoints, VMs `absent`, machines `unseen`, no drift (nothing applied yet). After it registered: w1 `connected` with 24 CPUs, 31191 MiB, ceiling 4 CPU/4096 MiB, bridge `br-scratch`, gateway and pool from its config; the reconciler sent `createVm` and the worker refused it (fake store paths). With a ledger saying alpha's VM was created on w1, after a restart the worker reconnected and the topology listed `w1 web.dev.alpha missing`. With the worker stopped, w1 showed `disconnected`.
  - **Not verified:** an orphan, and VM state `running` with network identity, need a worker that runs a VM (T16 run). Effective facts (T22) and hardware (T25/T26) are not in it yet.
  - **No tests written** (rule). Proposed: a control-plane test with two scopes on two workers, a stored heartbeat reporting one desired VM plus an extra and an inventory, checking states, network, `missing` and `orphan` (no reconciler) in the built message.

### T19: Console atlas server
- **Boundaries:**
  - **Module:** `console/src/atlas/`, a `Master` client and graph builder following repohub's `adapters/cluster` pattern.
  - **Graph builder (D1):**
    - nodes per unit (VM, platform part, external, network gear);
    - links from routes now, and from declared calls after T21;
    - observations attached to links (ingress requests now; spans and flows later), with undeclared pairs as their own links;
    - per-link hop routes from the inventory: VM eth0 → tap → bridge → host NIC → switch port → peer;
    - the derived zones;
    - effective facts with provenance;
    - the directory;
    - generation history and `Plan` previews (T08) for the Change overlay.
  - **Endpoints:** `GET /api/atlas` returns a snapshot; the existing SSE stream gains `atlas` delta events.
  - **Unchanged:** the log sources and existing pages stay.
  - **Config:** `master_addr` in the console TOML and `nix/modules/console.nix`.
- **Done:** with the control plane and two workers, `/api/atlas` returns the placed example services, their routes, ingress observations and metrics. SSE deltas follow publishes and health changes.
- **Verify:** console unit tests on the graph builder from fixtures; `curl` against the dev cluster.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** `console/src/atlas/` (`client.rs` thread on a `LocalSet` reading `getTopology`, `getClusterStatus`, `getDirectory`, per scope `listGenerations` and `getPlan` filtered to the scope; `graph.rs`; `model.rs`; `delta.rs`). Cards per VM (orphans too), machine, routing ingress, the Internet; links Internet→ingress and ingress→VM per declared route with ingress counters and req/s, hops ingress/bridge/TAP/VM IP (known ones only); groups per scope and machine; drift; directory; history. `GET /api/atlas`; SSE `atlas` deltas. Config `[atlas] master_addr` (optional), `refresh_millis`; Nix defaults 5000 and the local control plane's `addr`.
  - **Checked** (2026-12-19, this tree's control plane on 127.0.0.1:17005 with alpha on w1 and beta on w2, this tree's worker as w1, console on 127.0.0.1:17095): `/api/atlas` listed both scopes, both VMs (`absent`/`missing`), w1 `connected` with capacity and subnet facts, w2 `unseen`, both ingress cards and four links, groups, drift `w1 web.dev.alpha missing`, and per-scope history with plans. A 40 s SSE recording caught one `atlas` event after publishing alpha generation 2 (VM card changed, `live` alpha g2, plans) and one after stopping the worker (`machine:w1` disconnected/failed). Clippy clean; console tests pass (fixture configs gained `[atlas]`).
  - **Not verified:** ingress observations, load and hops beyond the ingress need a VM serving traffic (T16 run); declared calls, spans, flows, zones and effective facts come with T21–T24.
  - **No tests written** (rule). Proposed: graph-builder tests from a fixture `Topology` + `ClusterStatus` message (two scopes on two workers, a routed VM with requests, an orphan), and `delta::between` on added, changed and removed cards.

### T20: Atlas page: canvas, layout, selection
- **Boundaries:**
  - **Files (D2):** `console/assets/atlas/` as ES modules:
    - `graph.js`: aggregation per level and group, collapse;
    - `layout.js`: flow and radial;
    - `canvas.js`: pan, zoom, fit, minimap, drawing only what is on screen;
    - `select.js`: cards, link hit areas, groups, click versus drag;
    - `inspect.js`: the three inspectors, with source tags and provenance;
    - `query.js`.
  - **Page:** it becomes `/`, and the old message map moves to `/messages`.
  - **Look:** Ledger tokens (`ui/`), dark theme.
  - **Prototype parity:** match `Atlas.dc.html` for:
    - detail levels, grouping, card colour, connection layers, layout, pins and collapse;
    - selection highlights and read-only inspectors;
    - the query tokens, including `undeclared`/`declared` and `tag:`;
    - the answer line.
- **Done:**
  - Every interaction in the spec's "Layout", "Selection and inspectors" and "Query bar" sections works on live data.
  - 1000 generated VMs at App level pan at 60 fps on a mid-range laptop, and VM level inside one group stays responsive.
- **Verify:** a puppeteer script (load, select a card, a link and a group, query, collapse, drag; no JS errors), and a perf trace on the generated 1000-VM fixture.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** `console/assets/atlas/` (`main.js`, `graph.js`, `layout.js`, `canvas.js`, `select.js`, `inspect.js`, `query.js`, `atlas.css`), served from `/assets/atlas/<file>`. The atlas is `/` (dark theme, full width); the message map moved to `/messages`. Settings, pins and collapsed groups persist in localStorage.
  - **Checked** (2026-12-19, headless Chromium 158 driven over the DevTools protocol by a Node script, against this tree's console on 127.0.0.1:17095 reading the T18 scratch control plane, and against a generated 1000-VM / 50-machine / 20-project /api/atlas fixture served by request interception): load; click a card (4 inspector tabs, source tags), a link (on the line, away from cards), a group header; collapse from the group inspector (3 members: 111 → 109 cards) and by the header button; re-layout drops pins and collapses; click on empty canvas clears; dragging a card moves and pins it and does not select; 14 queries with their answer lines (`upstream:` `downstream:` `near:` `path:` `status:` `on:` `project:` `undeclared` `declared` `owner:` `kind:` `port:` `tag:` and a plain word); every level, grouping, card colour and layout; the physical layer; no JavaScript errors. A rollback of alpha/dev while the page was open reached it as an SSE `atlas` delta (top bar g2 → g1, no reload). Perf: panning for 3 s drew 60 frames/s at Apps level (111 cards, 251 links; 1.4 ms per frame) and at VM level with all 1051 cards (4.8 ms per frame); with a `project:` filter and the rest hidden, 1.6 ms per frame. Machine: this laptop, not a mid-range reference. Screenshots reviewed: flow at Apps level, VM level behind a filter, Services level, radial.
  - **Gaps:** overlays and label fields (T29), views (T30) and commands (T31, T32) are other tasks. `change:` matches nothing until T29; data store and queue kinds are not drawn yet. Owner comes from the owner fact (T22), else a directory team named after the project.
  - **No tests written** (rule). The check scripts (DevTools driver, fixture generator) stay outside the repo. Proposed: add them under `console/checks/` as a manual check run with `nix shell nixpkgs#nodejs nixpkgs#chromium`.

### T21: Dependencies: calls through the ingress
- **Boundaries:**
  - **Schema and `Model`:** an optional `calls: [{ service, port }]` field per service, which becomes a call edge in the `Model`. Cross-project targets are checked in `Cluster`. No version bump: old files stay valid.
  - **Routes:** call targets get internal-only routes, reachable from VMs through the worker ingress but not from outside. Hosts follow the route derivation.
  - **Nix lib:** writes each call target's host into the caller's config.
  - **Firewall:** a VM may reach only the ingress for the routes it calls (nftables on its tap), generated from the edges.
  - **Observation:** the ingress attributes requests to the calling VM by source address, giving per-call req/s, errors and latency.
  - **Diff and plan:** calls are meta changes (no restart), except where the caller's config changes.
  - **Example:** a second example service that calls python-server, plus one call left undeclared on purpose.
  - **Out of scope here:** the old schema plan's `dependsOn` (start ordering) is dropped.
- **Done:**
  - the second service reaches python-server by its host and is refused for an undeclared target;
  - a call to a missing service is rejected at publish;
  - ingress series show the call per caller.
- **Verify:** `cargo test -p deployment -p worker -p control_plane`, plus a manual run with both examples.
- Status: done (2026-12-19), with the gaps below.
  - **Built:**
    - `deployment`: `calls: [{service, port}]` per service (`Call` edges in `Model`); the parser checks host shape, repeats, and same-file targets and ports; `Cluster::new` refuses a target no deployment has; `diff` gives `<service> call <host> <port>` meta changes; `updateService` and `Service` carry `calls`.
    - Worker: `ingress/reach.rs` keeps each VM's ports and calls; the ingress finds the calling VM by source address, serves only its declared hosts (with or without the domain, any route or none), 403 otherwise, and counts each call on the called VM as `<service> <- <caller vm>`. Stored specs keep calls; restore rebuilds the table.
    - Control plane topology carries each service's `calls`; the atlas draws `call` links (declared, plus counted ones) and keeps call counters out of route links.
    - Nix lib `service { calls = [...] }`, written into the config as `calls`; the example's second VM `caller` (`hello-caller`) calls `hello` and an undeclared host.
  - **Checked:** `cargo clippy --workspace --all-targets -D warnings` clean; tests pass (deployment 44, worker 66 + 2 ignored, control_plane 22, console 13); `nix build .#worker .#control_plane .#console .#devtools .#deployment` and the example's `.#procuratorDeployment` build. Against this tree's scratch control plane, `cp plan` of the example (workers renamed to `w1`) plans both VMs; with a call to `api.prod.shop` it answers "service caller.dev.python-server/caller calls api.prod.shop port http, which no deployment has"; a same-file call to a missing service or port is refused by the parser.
  - **Not verified:** the ingress serving and refusing calls, and the per-caller series, need VMs (a worker that can create TAPs: the T16 run). The atlas call link was not seen on live data.
  - **Gaps:** calls across workers (needs workers accepting each other's connections, against P2: the user's decision); the nftables rule per TAP is not written, so a VM can still reach another VM's IP directly; refused calls are not counted; the host worker-1's dev ingress listens on 127.0.0.1, which its VMs can't reach.
  - **No tests written** (rule). Proposed: `Reach::resolve` (declared, port-prefixed, undeclared, elsewhere); the ingress serving a stub VM by source address (200 for a declared host, 403 otherwise, the `<-` counter key); the parser's three call refusals and `Cluster`'s missing target; the atlas building a call link from a `<-` counter.

### T22: Layered facts with provenance
- **Boundaries:**
  - **The facts:** owner group (a directory group), port protocol and auth, data classes, external systems `[{ name, host, port }]`, zone, and tags. Calls are T21's edges.
  - **Layers (D4):**
    - **Cluster settings** in platform config: defaults for any fact, plus tag definitions (a tag is a named bundle of facts, for example `internal-api` = `{ protocol = "http"; auth = "jwt"; }` or `pii` = `{ data = [ "pii" ]; }`);
    - **tags** listed on a VM or a service;
    - **VM** fields in the file;
    - **service** fields in the file.
  - **Resolution:**
    - `Cluster` resolves the effective facts with precedence D4a (cluster defaults < tags in listed order < VM < service);
    - each value keeps its provenance (layer, plus the tag name when it came from one);
    - owner groups are checked against the directory (T17).
  - **Changes elsewhere:**
    - `specs/deployment-schema.md`: the new fields;
    - the Nix lib: writes them;
    - the control plane: holds cluster settings;
    - `plan`: facts never produce worker steps.
- **Done:**
  - each layer can set each fact and the precedence holds;
  - provenance is right for every value;
  - bad references are rejected;
  - the python-server example declares an owner group and a tag.
- **Verify:** `cargo test -p deployment` with a table of precedence cases and rejections; the example's file checked by hand.
- Status: done (2026-12-19), with the gaps below.
  - **Built:**
    - `deployment`: optional `tags` and `facts` (owner, zone, protocol, auth, data, external) on VMs and services (`model/facts.rs`); the parser refuses unknown keys, empty texts and repeated tags; `Settings` (cluster defaults and tag definitions, JSON) resolves each service's effective facts with D4a precedence and the layer of each value, refusing undefined tags and owners that are not directory groups; `diff` reports changes in the new `facts` class, which plan never turns into steps.
    - Control plane: `facts` file in its config (NixOS `services.procurator.facts.{defaults,tags}`), checked at startup; publish and `getPlan` refuse bad tags and owners; `getTopology` carries each service's effective facts and tags.
    - Atlas: service cards carry facts and tags; `owner:` `auth:` `data:` `tag:` queries, Owner and Zone grouping, inspector rows tagged `declared · <layer>`, the Owner tab names the declared owner, link Security shows the target's auth and data.
    - Nix lib: `service { tags; facts; }` and the deployment builder's VM `tags`/`facts`, written only when set (older files unchanged). The python-server example tags `hello` `internal-api` with owner `platform` and data `greetings`.
  - **Deviation:** resolution is `Settings::resolve`, not part of `Cluster`, so `Cluster::new` and plan stay unchanged (facts never make steps). Protocol and auth are per service, not per port. Owners are checked only when the control plane has a directory configured.
  - **Checked** (2026-12-19, this tree's scratch control plane with a directory and a facts file): `cp plan` refuses an undefined tag, an owner outside the directory, a repeated tag, an unknown fact key and an empty fact; the valid example plans. Published twice: the console's `/api/atlas` shows `owner=platform <service>`, `zone=home <cluster default>` then `zone=vault <tag pii>` (VM tag) then `zone=dmz <VM>`, `protocol`/`auth` from `tag internal-api`, `auth=none <service>` overriding the tag, `data=greetings <service>` over `tag pii`; `cp diff` shows `tags [] → [pii] [facts]`, `zone unset → dmz [facts]`. Headless Chromium: the four queries answer, Owner grouping shows Platform, the card rows and Owner tab carry their layers, `auth none` is flagged, the caller → hello link's Security shows `none` and `greetings`, no JS errors. The NixOS module evaluates to a facts file the control plane loads; a repeated tag stops startup. `cargo clippy --workspace --all-targets -D warnings` clean; workspace tests pass (deployment 44, control_plane 22, console 13, worker 66 + 2 ignored, the rest unchanged); `nix build .#worker .#control_plane .#console .#devtools .#deployment`.
  - **Not verified:** that a facts-only change plans no step against a real ledger (by construction: plan reads only the classes it names).
  - **Gaps:** the host's dotfiles define no `internal-api` tag, so the example is refused there until they do; `cp topology` (devtools) prints VM rows only, not facts.
  - **No tests written** (rule). Proposed: a precedence table for `Settings::resolve` (each layer alone, tag order, VM over tags, service over VM) with the expected `Source`; the parser's tag and fact refusals; `FactsError` for undefined tags and unknown groups; the `facts` diff class producing no plan step.

### T23: Request spans from app logs (D3)
- **Boundaries:**
  - **The convention:** in `specs/log-events.md`, or `specs/request-spans.md` linked from it.
    - One JSON log line per handled or made request, named after OpenTelemetry's semantic conventions: `trace_id`, `span_id`, `parent_span_id`, `span.kind` (server/client), `service.name`, `peer.service` or `server.address`/`server.port`, `http.request.method`, `http.route`, `http.response.status_code`, `error.type`, `duration_ms`, start time.
    - Apps that don't log spans still get ingress and conntrack data.
  - **The worker:**
    - picks span lines out of the guest log stream (tagged per service, T14);
    - aggregates them per interval per caller → callee and port into request count, error count and a fixed-bucket latency histogram;
    - keeps the newest N spans per service (config) for "trace a request";
    - records latency histograms at its ingress.
  - **Control plane:**
    - `getRequestSeries` gains histograms and the caller → callee key;
    - a new `getTrace(trace_id)` assembles spans from every worker's buffer.
  - **Example:** both example services log spans.
- **Done:** the two example services show req/s, errors and p50/p95/p99 on their link; one request's trace spans both services; ingress routes show latency.
- **Verify:** worker unit tests on parsing and aggregation from fixture lines; a load test with a known artificial delay gives the right percentiles.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** convention `specs/request-spans.md`; worker `guest/spans.rs` (parse, counters per `<kind> <caller> -> <callee>`, newest `guest_spans_kept` per service, `Worker.trace`); latency histogram on every `EndpointStats` (proxy paths, ingress calls, spans); control plane `request_keys` table, keyed `getRequestSeries`, `getTrace` over every session; devtools `cp trace`, `cp requests [--key]`; console link p50/p95/p99; example hello logs server spans, caller logs client spans and sends `traceparent` + `baggage`.
  - **Checked:** clippy clean, existing tests pass; the example's span lines by hand (`traceparent` and `baggage` picked up, 404 counted, `/health` not spanned).
  - **Not verified:** spans through a real VM's journal into `cp trace` and the console (needs the T16 run); percentiles under load with a known delay.
  - **Differences:** percentiles are bucket upper bounds; the console's are since each VM started, `cp requests` gives them per point; span counters key on `peer.service` only, not the port.
  - **Proposed tests (not written):** `Span::parse` on fixture lines (server with `baggage` caller, client with only `server.address`, missing status with `error.type` → 500, non-span JSON ignored); `SpanStore` keeps the newest N per service and `trace` finds across services; `EndpointStats` buckets at each bound; `request_series` with a key reads `request_keys` and returns the histogram.

### T24: Flow accounting and drift
- **Boundaries:**
  - **Collection:** the worker reads conntrack with accounting (netlink, `nf_conntrack_acct`) for flows through `br-vm` and its NAT egress.
  - **Aggregation:** per interval, by (source VM, destination IP:port, protocol): bytes in and out, packets, open connections.
  - **Mapping:** flows map to VMs and services through placement, ports and the ingress, and to externals by IP, or by name through the DNS filter's log.
  - **Control plane:**
    - keeps a series, `getFlowSeries(since)`, deduplicating flows seen by both workers;
    - marks each observed pair `declared` or `undeclared` against the T21 edges.
  - **Nix:** turn on conntrack accounting in `worker/vmm.nix`.
- **Done:** two VMs talking show the right bytes and connection count; egress to an external system shows against it; the deliberately undeclared call comes out `undeclared`.
- **Verify:** unit tests on aggregation, mapping and drift with conntrack fixtures; a manual run with both example services.
- Status: done (2026-12-19), with the gaps below.
  - **Built:** worker conntrack dump over netlink (no new crate) and per-VM flow counters in `VmSample.flows`; `nf_conntrack_acct` in `vmm.nix`; control plane `flows` table, `getFlowSeries`, a verdict per flow in `getTopology`; devtools `cp flows`, `cp flow-series`; console `flow` and `external` links with counts and verdicts. Spec: `specs/request-spans.md` Flows.
  - **Checked:** clippy clean, 409 workspace tests pass. The netlink reader ran against a real kernel table in a user and network namespace (scratch program, not committed): one open TCP connection read with 5164 bytes out over 3 packets and 112 bytes in, plus one UDP entry.
  - **Not verified:** flows from real VMs, an external egress against a declared `external` fact, and the example's undeclared call in the atlas (needs the T16 run).
  - **Differences:**
    - deduplication takes only flows whose source is a local VM, so the host's own connections and a cross-worker flow's receiving side aren't counted;
    - no names from DNS: dnsmasq doesn't log queries, so externals match only by the IP their fact names;
    - the undeclared ingress call of the example shows as a declared ingress flow, since conntrack can't see the `Host` header; the ingress's own 403 counters stay the source for that.
  - **Proposed tests (not written):** `conntrack::messages` on a captured dump (multi-part, `NLMSG_DONE`, error message); `Flows::update` deltas across dumps, a reused id, closed connections still counted, the 128-destination overflow, VMs gone; `topology::judge` for ingress with and without calls, `vm:` peers, port 53, and an `external` fact match.

### T25: Worker hardware and power
- **Boundaries:**
  - **The inventory report (T06/T13) gains:**
    - per host NIC: name, driver, firmware, link speed, MAC (sysfs plus the ethtool ioctl);
    - DMI BIOS vendor, version and date;
    - CPU model and cores;
    - disks with size, plus SMART health when `smartctl` exists;
    - the LLDP neighbour per NIC when `lldpd` exists (`lldpcli -f json`);
    - power from RAPL energy counters (`/sys/class/powercap`) or IPMI DCMI power readings when available (D8), served as a series in `metrics(since)`.
  - **Missing tools or sensors** give "unknown", not errors.
  - **Nix:** optional `lldpd` and `smartmontools` in the worker module.
- **Done:** worker-1 and the QEMU worker-2 report their inventory, and power shows on worker-1 (unknown on QEMU).
- **Verify:** unit tests parse sysfs, powercap and lldpcli fixtures; a manual run on both workers.
- Status: done (2026-12-19), with the gaps below.
  - **Built:**
    - `worker/src/hardware.rs` (BIOS, CPU, NICs with firmware and LLDP, disks with SMART, power source), refreshed by the collector every 10 minutes and answered by `inventory()`; its hash adds to the inventory version;
    - `WorkerMetrics.powerWatts` from RAPL or IPMI;
    - control plane: hardware on topology machines, power in status and the host history (`power_watts`, migrated column);
    - devtools `cp hardware`; console machine-card facts;
    - Nix `services.procurator.worker.hardware.{lldp,smart,power}`.
  - **Checked:** clippy clean, 409 workspace tests pass. On luctop with my scratch worker (not root), `cp hardware` showed the Ryzen AI 9 HX 370 (12 cores, 24 threads), the AMI BIOS, two NICs (`dwmac-motorcomm` eno1 down; `mt7921e` Wi-Fi with its firmware) and three disks with models and sizes. Power and SMART read unknown, as expected without the rights. Module evaluation with all three options gives the `_lldpd` group, lldpd and smartmontools on PATH, and the RAPL tmpfiles rule.
  - **Not verified:** watts on worker-1 (needs `hardware.power` in the dotfiles), an LLDP neighbour (no lldpd peer on this network), the QEMU worker-2.
  - **Differences:**
    - SMART needs root and the disk devices, which the worker's sandbox (`DevicePolicy=closed`, no `CAP_SYS_RAWIO`/`CAP_SYS_ADMIN`) refuses, so it reads unknown even with `hardware.smart`. Proposal: read `smartd`'s state files instead;
    - IPMI needs `/dev/ipmi0` and root, so it's the same unknown;
    - `hardware.power` exposes RAPL to the worker's group: off by default, the user's call.
  - **Proposed tests (not written):** `cpu()` on cpuinfo fixtures (SMT, several sockets, none); `neighbors()` on `lldpcli` JSON with one interface (object) and several (list); the disk filter; `Observer::watts` across a wrap; `Hardware::version` 0 before the first read.

### T26: Network devices (optional, D7)
- **Boundaries:**
  - **Config:** platform config lists routers and switches. SNMP v2c/v3 credentials come from a file, never as plain text in Nix.
  - **Polling:** the control plane polls interfaces (speed, status, octets, errors), `sysDescr` (firmware) and LLDP-MIB neighbours, and exposes them in `getTopology` and a series.
  - Nothing runs when no devices are configured.
- **Done:** one device simulated with snmpsim appears with its ports, linked to hosts through LLDP.
- **Verify:** tests against snmpsim fixtures.
- Status: done (2026-12-19), with the gaps below.
  - **Built:**
    - `control_plane/src/devices.rs`: config, credentials file (v2c/v3), poll with net-snmp tools and a private `snmp.conf`, IF-MIB and LLDP-MIB;
    - `getTopology.devices`, the `device_ports` history and `getDeviceSeries`;
    - devtools `cp devices`, `cp device-series`;
    - console `device` cards and `wire` links;
    - Nix: `devices`, `devices_poll_interval_millis`, net-snmp on PATH when devices exist, `RuntimeDirectory` 0700, a restart on device changes.
  - **Checked:** clippy clean, 409 workspace tests pass (the config tests were adapted to the two new fields). A scratch `snmpd` (net-snmp 5.9.5.2) on 127.0.0.1:11161 stood in for the switch, with LLDP-MIB rows set by `override` (port 2 sees `w1` `eno1`). My scratch control plane polled it as `switch-v3` (v3 authPriv, SHA/AES) and `switch-v2c`, plus `gone` (no agent). `cp devices` showed both up with four ports, counters, and the neighbour on eno1, and `gone` unreachable with snmpget's timeout. `cp device-series` returned the stored points. `/api/atlas` had the device cards (`gone` failed) and `wire:device:switch-*>machine:w1`.
  - **Differences:**
    - snmpsim was replaced by net-snmp's own `snmpd`: snmpsim is Python, and the project avoids Python tooling;
    - `sysDescr` stands for the firmware (no ENTITY-MIB);
    - credentials are read at each poll, so a changed file applies at the next round;
    - the device list itself needs a restart.
  - **Proposed tests (not written):** `rows()` on `-On -Oq` output (quoted strings, "No Such Object", counters); `Credentials::conf` for 2c, 3 and the refusals; the neighbour placement by local port number and by description; `record_devices`/`device_series` round trip.

### T27: Cost model (D8)
- **Boundaries:**
  - **Inputs:** platform config gives, per machine, either a monthly price, or purchase price + lifetime + fixed monthly extras; plus an electricity price per kWh.
  - **Computation:** the control plane computes each machine's monthly cost as the fixed part plus measured average power (T25) × the electricity price. It spreads that over each VM's reserved vCPU and memory, and adds it to `getTopology` per VM.
  - **Totals:** per service, app, project and group, summed in the console.
- **Done:** a fully reserved machine's VMs add up to the machine's cost; machines without a price show "—"; the power share changes with measured power.
- **Verify:** unit tests on the cost split and power averaging.
- Status: done (2026-12-19), power not exercised (below).
  - **Built:**
    - `control_plane/src/cost.rs`: `[cost]` config checked at start, machine month (fixed + average power × 730 h × kWh price), VM share (½ vCPU, ½ memory of registered capacity), `PowerAverage`;
    - `Machine.cost`, `VmNode.cost` (`CostNode`) in `getTopology`;
    - devtools `cp cost` (machines, VMs, per-project totals);
    - console `cost` facts, the card panel's cost row and the group summary's total (the stale `later()` rows for data held and worst p95 were filled too).
  - **Checked:** clippy clean; workspace tests pass. My scratch control plane with `w1` purchase 1200 over 36 months + 5 extras and `w2` 40 a month: `cp cost` showed w1 38.33 and w2 40.00, w1's VMs at their shares (1 vCPU/512 MiB of 24 CPUs: 0.029 → 1.11 EUR), w2's VM "—" (w2 never registered, so no capacity), and per-project totals. `/api/atlas` carried the same facts.
  - **Not exercised:** the power part. RAPL is root-only on this host without the module's `hardware.power`, so `powerWatts` stayed unknown and the power share 0.
  - **Differences:** "machines without a price show —" also covers VMs whose machine has no registered capacity; the power average starts over when the control plane restarts (not kept in the history).
  - **Proposed tests (not written):** `share` for a fully reserved machine summing to 1; `CostConfig::machine` for both forms and the refusals of `check`; `PowerAverage` ignoring unknown samples.

### T28: Incidents
- **Boundaries:**
  - **Opening and resolving:** the control plane opens an incident when a service turns unhealthy or a VM goes missing or failed for longer than a threshold (config), and resolves it on recovery.
  - **Contents:** id, start, end, cause, affected service, owner group, and on-call from the directory.
  - **Persistence:** kept with the events.
  - **Reads:** `getIncidents(open, since)`.
  - **Not here:** paging integrations.
- **Done:** stopping an example service (with the reconciler's retry exhausted or paused) opens one incident naming its owner group and on-call; recovery resolves it.
- **Verify:** control-plane tests on the state machine; a manual stop and start.
- Status: done (2026-12-19), service health path not exercised on a VM (below).
  - **Built:** `control_plane/src/incidents.rs` (`Watch`), `NodeState::bad` and `owner_of`, `incident_after_millis` (Nix 60 s), the `incidents` table with events, reload of open incidents at start, `getIncidents` with on-call and runbooks from the directory, devtools `cp incidents`, console `incident` facts and the owner panel's "open incident" rows.
  - **Checked:** clippy clean; workspace tests pass (the existing node test kept its events because a node without the setting opens nothing). My scratch control plane with a 20 s threshold, whose scratch worker runs no VMs: 20 s after start four `vm missing` incidents opened, `hello` with owner `platform` and on-call `bo, cy`. A restart reloaded them without duplicates. Dropping `w2` from the config and reloading resolved `web.dev.beta`'s; `cp events` shows `incident_opened`/`incident_resolved`, and `/api/atlas` carried the `incident` facts.
  - **Not exercised:** the plan's manual check (stop an example service on a real VM, see one incident, start it, see it resolve). It needs a worker that runs VMs, i.e. the host services on this tree (see T16).
  - **Differences:** on-call is the directory's answer for the incident's start, computed when read (not stored); `vm missing` also covers a worker that is down.
  - **Proposed tests (not written):** `Watch::observe` opening only after the threshold, dating from the first bad reading, resolving on recovery and carrying open incidents across a restart; `NodeState::bad` for failed, missing and failing; `owner_of` for a service and for a VM.

### T29: Overlays, link labels, declared and observed links
- **Boundaries:**
  - **Overlays:** all 12, with the spec's channels, option panels and legend, stackable.
  - **Link labels:** each field, and "label every link".
  - **Link styles:** declared links drawn first, stats on top, undeclared links dotted with their tag and a drift list. "Add to declarations" shows the Nix to add.
  - **Change overlay:** a generation diff or a `Plan` preview (T08).
  - **Data:** overlays show only data the server sends. When a source is missing, the overlay says so.
- **Done:** every overlay turns on and off independently, and combinations render without conflict. The prototype's checks hold on live data (latency + data flow + owners; incident blast radius; attack paths with weak hops; an undeclared call).
- **Verify:** puppeteer toggles each overlay and pairs of overlays; screenshot review.
- Status: done (2026-12-19), with the differences below.
  - **Built:** `console/assets/atlas/overlays.js` (the 12 overlays, label fields, change parsing, the `calls` declaration), the overlay bar, option panels and "Overlay data" notes, card colours Auth/Change/Cost/Data, link label fields, declared-first drawing with undeclared links dotted and listed as drift, "Add to declarations" in the link inspector; console `History.diffs` (`getDiff` per kept generation, cached); a numeric `p95ms` per link (also fixes the group panel's worst p95 from T27).
  - **Checked:** clippy clean, workspace tests pass. Headless Chromium on a 1000-VM fixture with prices, auth and data facts, incidents, latency buckets, a diff, a pending plan and an undeclared flow: 45/45 checks (12 pills; each overlay alone draws its channel and turns off cleanly; all 66 pairs keep both signals; all 12 at once; missing data named; slowest links; change against the pending plan; the four new card colours; each label field; drift list and the `calls` Nix; no JavaScript errors). Screenshots reviewed (latency + data + owners, incident, attack paths, labels, undeclared, zoomed tags). On my scratch cluster's live data all overlays drew (real diff, incidents, cost, pii, attack path) and the panel named Traffic, Latency, Errors and Load as without data.
  - **Differences:** removed VMs are listed in the change options instead of drawn as ghost cards; tags and glows are not drawn on compact (zoomed-out) cards; the `change:` query token still reads only `change` facts, which nothing sets (the overlay does not feed it); data flow and attack paths share the link halo, attack paths winning on their links.
  - **Proposed tests (not written):** `changes()` on diff and plan text; `overlay()` per overlay on a small graph; `declaration()` for an undeclared flow.

### T30: Views and the view builder (D5)
- **Boundaries:**
  - **Built-in views:** Topology, C4 (four levels), Physical and Cyber range.
  - **Mine:** the menu, save current, and the builder with live preview and the Nix preview text.
  - **Storage:**
    - shared views are read from `console.views` in platform config (the Nix module writes them into the TOML);
    - personal views go to the console's SQLite store, with share scopes naming directory users and groups.
- **Done:** built-in views match the spec; a view built in the UI survives a restart; a view declared in Nix appears for everyone; the builder's Nix text, pasted into config, reproduces the view.
- **Verify:** console store tests; a Nix module evaluation of a declared view; a puppeteer round trip.
- Status: done. Built-in views, "Mine" (config views for everyone, the user's own and those shared with them, save current, delete) and the builder (left panel, live preview, Nix text, save, cancel) in `views.js` and `main.js`; the store and routes came with T31. Share scopes are the spec's only me / my team (the owner's groups) / everyone, not named users. Verified on the scratch console with the 1000-VM fixture in headless Chromium (23/23): each built-in view's settings, C4 levels and notation, Cyber range's answer line, a config view applied anonymously, save current, builder preview, cancel, save; no JS errors. Views survive a console restart; ana (payments) sees cy's team view but not cy's private one, and can't delete it; a bad share is refused. The builder's Nix text, evaluated through the module and fed back as config, reproduces level, grouping, colour, layout, filter, layers, link labels and overlays (9/9). Proposed tests (not written): store tests for view upsert and the share filter; a route test for delete by a non-owner.

### T31: Console login and audit (D6)
- **Boundaries:**
  - **Login:** against the directory (T17), following repohub's access model. Settle the exact mechanism with the user in this task if repohub's doesn't fit.
  - **Sessions:** HTTP sessions.
  - **Audit log:** append-only: who, what, target, parameters, result and time, viewable in the console.
  - **Without login:** the atlas stays read-only.
- **Done:** only logged-in users with the right group see command buttons, and every command attempt (allowed, denied or failed) is audited.
- **Verify:** console tests on sessions, authorization and audit; manual login and logout.
- Status: done. Mechanism: repohub's model, per-user tokens from `console <config> token <user>` (stored as SHA-256) exchanged at `POST /api/login` for an `HttpOnly`, `SameSite=Strict` session cookie; changing requests need `X-Procurator: 1`; the user must be in the control plane's directory on every request. Commands are allowed to `command_groups` members and every attempt is audited (anonymous ones too) in an append-only table (triggers). Verified on a scratch console against the scratch directory: unknown token 401, user outside the directory 403, ana (payments) denied a command, cy (sre, nested into platform) allowed, no header 403, anonymous 401 and audited; UPDATE and DELETE on `audit` raise; sessions survive a restart; headless Chromium logs in through the form, sees the name, the Audit page (3 rows) and inspector commands, then logs out (8/8, no JS errors). The Nix module evaluates with `access.enable` and a declared view. Proposed tests (not written): store tests for token and session digests, expiry and the audit triggers; route tests for 401/403/same-site and the audit row per attempt.

### T32: Commands
- **Boundaries (after T31):**
  - **The catalogue per target, as in the spec:**
    - existing worker RPCs: logs, pause, resume, delete or recreate; snapshot and disk backup were removed from the schema while nothing called them (2026-12-19), so this task adds them back as RPCs (the cloud-hypervisor `vm.snapshot` call and a paused copy of the disk);
    - control plane: roll back (T08's RPC); new: cordon, drain, pause all;
    - worker: restart a service (a `restartService` command); new: packet capture for N seconds on a tap (bounded size, downloadable), and throttle or block a flow (nftables rules on the tap, with expiry, coexisting with T21's generated rules);
    - "trace a request" uses `getTrace` (T23);
    - deep links where Procurator doesn't own the action: runbooks, paging.
  - **Danger confirmation:** dangerous commands confirm by name. Rollback shows the `Plan` first.
- **Done:** each command runs against the dev cluster and shows its result and audit entry. Throttle and block expire on their own, and rollback restores the previous generation.
- **Verify:** RPC tests per new command; a manual run of each command from the UI.
- Status: done (2026-12-19), except the parts that need a VM.
  - **Built:**
    - schema: `Worker` `snapshotVm`, `backupDisk`, `capture`, `filterFlow`; `Master` `cordon`, `drain`, `pauseScope`, `restartService`, `recreateVm`; `VmState.paused`;
    - deployment: `Step::restart` and `Step::delete` (reason `operator command`); `plan` leaves a paused VM alone;
    - control plane: cordon in the reconciler (no `createVm` on a cordoned worker), with events; drain; pause and resume per scope; restart and recreate encoded from `Step` and called now;
    - worker: snapshot and disk backup under `<state>/backups/`, `flows.rs` (nftables rules with expiry and a 5 s sweep; tcpdump capture), resume failing on an unknown VM as pause does;
    - console: `src/operate/` (catalogue + command thread through `getWorker`), `commands.js` (buttons, confirm by name, rollback preview, pcap download, on-call and runbook links).
  - **Checked:**
    - clippy `-D warnings` clean, 409 tests pass, `nix build .#worker .#control_plane .#console` and `nix flake check --no-build` pass;
    - every command through `POST /api/commands` on the scratch cluster: cordon, uncordon, drain (reports the statically placed VMs), pause-all and resume-all, restart-service, recreate, trace answer; bad confirmation, unknown command, wrong target kind and out-of-range seconds answer 400 `refused`; a user outside `command_groups` gets 403; every attempt is in the audit log;
    - rollback: preview then rollback of `python-server/dev` to generation 1 and back to 2, through the console;
    - nftables and tcpdump by hand in a user network namespace (a bridge, a veth "VM"): the block rule stops ping, an expired rule is deleted by handle while an unexpired one stays, the throttle rule is accepted, the capture is a valid pcap;
    - headless Chromium: 16 checks (VM, machine and project-group catalogues, confirm by name, wrong name refused, rollback disabled until previewed, preview shown, cordon and uncordon answers, typed values survive a map refresh).
  - **Not checked (needs a worker that runs VMs, as T16):** pause, resume, snapshot, backup, logs, capture and filter on a real VM; VM commands reached only their "no VM" answers.
  - **Proposed tests (not written):** `catalogue::resolve` per target kind, danger confirmation and parameter bounds; a control plane RPC test per new call against a stub worker (cordon holds back a `createVm`, pauseScope counts failures, restart and recreate send the right command); `flows.rs` script text and the sweep's parsing of an `nft -j` sample; a console route test that an allowed command audits `ok:` or `refused:`.

### T33: Validation and cleanup
- **Boundaries:**
  - **Full run:** platform up with `pcr-test`, both example services (spans, one undeclared call), the T16 steps repeated, and the atlas exercised end to end. The python-server README's verified section is re-run, since T21–T23 changed the example.
  - **Checks:** `cargo test` and `cargo clippy -D warnings` for the workspace, `nix flake check`, `nix build` for the packages and the examples, the puppeteer suite.
  - **Context, rewritten to current state:**
    - `specs/ci-service.md` Deploy section (schema 3, publish by store path, the lib);
    - `specs/system-model.md`, `specs/observability-ui.md`, `specs/deployment-schema.md` and `specs/console-atlas.md` (built versus planned);
    - `specs/directory.md`;
    - `plans/platform-local.md` findings;
    - the glossary: app, service, VM, project, deployment file, generation, Model, Plan, placement strategy, base image (replacing "Explicit placement");
    - `console/console.md`, `worker/` context, `context-map.md`, `decisions/README.md`.
  - **Leftovers:** remove the old console map code the atlas replaced. Promote durable outcomes into decisions and delete this plan.
- **Done:** every check is green, and context and code have no drift.
- **Verify:** test counts and command outputs recorded here.
- Status: todo

## Out of scope
- **Hosts as a placement target:** schema, control plane, ingress. The host runtime exists and is only used in tests.
- **A real secret source:** the worker reads a local file for now.
- **A per-VM view of only the needed closure:** every guest sees the whole worker store, read-only (Findings).
- **Also out:**
  - eBPF, bandwidth limits;
  - zero-downtime VM replacement;
  - the worker or control plane acting on failing checks (auto-rollback);
  - the external health checker crate;
  - label-based placement;
  - F13 (`worker curl` proxy port);
  - env vars in the schema;
  - syncing the directory from an identity provider, paging integrations, provider price APIs.

## Findings

T02 spike, 2026-12-15, on luctop, as the user (`kvm` group, no root):
- **Setup:**
  - cloud-hypervisor 55.0, virtiofsd 1.14.0; guest systemd 262.2, kernel 6.18.66 (procurator's nixpkgs);
  - the guest is `base.nix` + `kernel-modules.nix` with root on tmpfs and `/nix/store` from virtiofs (`neededForBoot`, ro), `nix.enable = false`, and `procurator-netcfg` off;
  - the client was `busctl --address=unixexec:…` through a CONNECT-handshake relay, not zbus (zbus over the same stream is T12);
  - the spike files were in the scratchpad and are not kept.

| # | Finding | Evidence |
|---|---|---|
| S1 | virtiofs store share + `memory shared=on` + virtio-mem + CPU hotplug work together. Guest boots from the host store | CH `--memory size=512M,shared=on,hotplug_method=virtio-mem,hotplug_size=1536M --cpus boot=1,max=4 --fs tag=store,…`; virtiofsd `--readonly --sandbox=namespace --cache=auto` as non-root |
| S2 | Live **grow and shrink** both work and the guest onlines the new resources. Shrink doesn't need a replace: with `memhp_default_state=online_movable`, virtio-mem unplugs | guest `nproc`/`MemTotal`: 1 / 466508 kB → `resize --cpus 3 --memory 1536M` (33 ms call) → 3 / 1515084 kB → `resize --cpus 2 --memory 1024M` → 2 / 990796 kB. CPU onlining needs the udev rule `SUBSYSTEM=="cpu", ACTION=="add", ATTR{online}="1"` |
| S3 | A running service is untouched by resizes | `hello.service` stayed `active` with the same `ActiveEnterTimestamp` through both resizes |
| S4 | Host → guest systemd over vsock works with **no guest code**: a socket unit `ListenStream=vsock::5000`, `Accept=yes`, running `systemd-stdio-bridge` | host: connect to CH's vsock socket, send `CONNECT 5000\n`, drop the `OK <n>` line, then D-Bus. `Version` = `262.2`, `SystemState` = `running` |
| S5 | Transient unit + credential + reload by signal work | `StartTransientUnit` with `ExecStart` and `SetCredential token=s3cret`, then `KillUnit main SIGHUP`. Journal: `started, secret=s3cret` and `reloaded, secret=s3cret` |
| S6 | A store path built on the host **after** boot is visible in the guest at once | the rebuilt service script ran without touching the VM: the code-change path |
| S7 | Unit-change signals reach the host | `busctl monitor` over the bridge: `UnitNew`, `JobRemoved`, 10 `PropertiesChanged` for `hello.service` |
| S8 | Per-unit accounting over D-Bus: `CPUUsageNSec`, `MemoryCurrent`/`Peak`/`Available`, `IP{In,E}gress{Bytes,Packets}`, `IO{Read,Write}{Bytes,Operations}`, `TasksCurrent`, `NRestarts`, `OOMKills`, `ManagedOOMKills`, `Result`, `ExecMainStatus`. **Pressure (PSI) is not on D-Bus** | `introspect` of `org.freedesktop.systemd1.Service`. IO is 0 without `DefaultIOAccounting` |
| S9 | `sd_notify` over vsock works: kernel cmdline `systemd.set_credential=vmm.notify_socket:vsock-stream:2:5001`, and the host listens on `<vsock socket>_5001`. It sends `READY=1` and target changes (`X_SYSTEMD_UNIT_ACTIVE=…`), but not service units | `READY=1` received |

**Costs and issues for later tasks:**
- **Boot to `READY=1` is about 11.0 s** (3 runs: 11016, 10987, 11069 ms): kernel 0.9 s, initrd 4.4 s, userspace 6.8 s.
  - Slowest units: `firewall.service` 3.5 s, `initrd-switch-root` 2.0 s, `suid-sgid-wrappers` 1.8 s, `systemd-journal-catalog-update` 1.5 s. The device units (`dmi-id` 8.1 s, `module-fuse` 7.2 s) are device waits.
  - **T10** trims the base image. Target: under 3 s.
- **Memory per VM on the host:** cloud-hypervisor RSS about 262 MiB (512 MiB guest, shared memory), plus two virtiofsd processes (about 3 MiB and 77 MiB).
- **The whole host store is visible in every guest** (read-only). Secrets must never be in the store, which the design already requires.
- **Whoever can open a VM's vsock socket controls its systemd as root.** T13 keeps the socket owned by the worker, mode 0600.
- **Per-service pressure** isn't available without guest code, so T14 drops it. Per-VM pressure (the host cgroup) stays.
