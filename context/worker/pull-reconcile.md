# Worker Pull + Reconcile

Worker-side pull loop against the control-plane `Master` surface.
Implemented slices: poll + reconcile (`worker/src/pull.rs`, plan T05) and
heartbeat reporting (`worker/src/heartbeat.rs`, plan T06); config in
`worker/src/config.rs`, task wiring in `worker/src/lib.rs`.
Cross-crate proof in `worker/src/e2e.rs` (plan T07): real control plane +
real pull pieces over loopback RPC with fake execution — publish →
poll/create → heartbeat → converged status → removal → converged again.

## Loop (`run_poll_loop` + `poll_loop`)

- Dials `master_addr`, polls `getAssignment(workerId, lastSeenGeneration)`.
- Tracks last applied generation; same-generation polls are silent no-ops.
- Transport loss returns a reconnect signal (redial with backoff); server
  rejections and reconcile failures back off in place (capped exponential,
  30 s ceiling) without killing the worker.
- Runs on the crate `LocalSet` next to the RPC server; capability clients
  are thread-local, so the client trait carries no `Send`/`Sync`.

## Reconciler rules (`Reconciler::reconcile`)

- Diffs desired keys against `Registry<Reader>`; creates missing, deletes
  extras (sorted), never touches up-to-date VMs (no spurious restarts).
- Creates decode spec bytes iteration-locally, build via
  `Factory::create_vm`, then re-key the factory-minted id to the desired key
  (`CreateCommand::into_parts`); emits `Command::Create/Delete` on the
  existing supervisor channel.
- Outcome reports created/deleted ids in command order.

## Identity (plan T09)

Each desired `VmSpec` carries an `id` used as the reconcile key; blank ids
are skipped with a warning (fail-safe: never manage what cannot be
identified). Response specs are branded `any_pointer` by generated code;
bytes keep their wire brand and are reinterpreted as the backend struct at
materialize time (identical struct layout, same deployment backend). The
[`Reconciler`] itself stays key-opaque. (Pre-T09 index-derived keys are
gone.)

## Config (`worker/src/config.rs`)

- `worker_id: String` — required, blank rejected at startup (fail-fast).
- `master_addr: SocketAddr` — required.
- `poll_interval_millis` — default 2000; `heartbeat_interval_millis` —
  default 5000. The Nix config builder (rebuilt in `plans/platform-local.md` T04) emits every key.

## Heartbeat (`heartbeat.rs`, T06)

- `build_report`: registry → `{worker_id, observed_generation, running[],
  healthy}`; per-VM status `running`/`failed` via `health()`, worker health
  is the conjunction, ids sorted for stable payloads.
- Mapping mirrors `listVms`/`read` exactly: `contentHash ""`, uptimes `0`,
  zeroed metrics/resources (all untracked, like `read()`).
- Observed generation comes from the shared `AppliedGeneration` cell the
  poll loop writes (0 until the first poll lands — liveness first).
- Own redialing connection (`run_heartbeat_loop`); `Rejected` backs off in
  place, `Transport` returns for redial, dial failures back off. Errors never
  escape — a missed control plane cannot crash the poller.
- `PushClient` trait (mocked in tests) with the real impl on
  `RpcPullClient`; thread-local like the poll client.

## VM creation (`worker/src/ch/factory.rs`, `create_vm`)

These are the steps in order. The 2026-11-30 bring-up through a QEMU worker hit each of these points:

1. **Startup:** the worker creates `state_dir` (`worker/src/lib.rs`), because SQLite doesn't create the database's directory. Before, a manual run crashed with `unable to open database file`.
2. **VM directory:** `<runtime_dir>/<vm_id>/` is guarded by `VmDirCleanup`, an RAII guard that removes it on any failure until `vm.create` succeeds.
   - **Why:** each attempt copies the root disk (about 1.3 GB). Retries of a failing creation, every poll, used to fill the disk.
3. **Artifacts** (`LocalArtifactResolver`):
   - **Missing paths:** a `/nix/store` path that's missing is substituted with `nix-store --realise <store path>`, from the host's substituters (for the QEMU dev workers: the monolith's cache, then cache.nixos.org). Covers the disk image, kernel and initrd. `verify` returns the substitution's result; before, it returned "missing" even after a successful fetch.
   - **The disk copy:** the root disk is copied into the VM directory, then set to mode `0600`. The copy keeps the store's `0444`, and cloud-hypervisor runs as the worker user, not root, so a read-only copy fails at boot with `Permission denied`.
   - **Disks by role (format 2, 2026-12-01):** `DiskConfig.role` in `ch.capnp`.
     - `root` (or empty, format 1): copied as above.
     - `store`: the release's store image, attached in place from `/nix/store`, read-only, substituted if missing.
     - `volume`: `<state_dir>/volumes/<vm key>/<serial>.img`, sparse, created once at `sizeMiB` and kept across VM restarts; attached with virtio `serial`, which the guest mounts by.
     - The VM key (`VmSpec.id`) and serial must be plain names, since they become paths. `ch/dtos.rs` `read_disk` checks the spec; `ch/factory.rs` `prepare_artifacts` prepares the disks.
4. **Network:** tap, attached to the bridge, plus an IP lease from the pool.
5. **API calls:** spawn cloud-hypervisor, then `vm.create`, then boot through the supervisor.
   - **Disk `image_type`** is sent as `Raw`, the variant name the API takes (`RAW_IMAGE` in `ch/dtos.rs`). The control plane encodes `Raw` (`control_plane/src/embedded.rs` `DISK_TYPE`), and the worker maps `""` and `"raw"` to `Raw`.
   - **Why:** cloud-hypervisor's API rejects `"raw"` (`unknown variant raw`). The `--disk image_type=raw` CLI flag is a different parser and is fine.

The NixOS module (`nix/modules/worker/default.nix`) puts `nix` on the unit's `path` and the user in `kvm` and `netdev` (declared by `vmm.nix`). State and runtime dirs are under its `StateDirectory`, `/var/lib/procurator-worker`.

## Tests

- Shared fakes in `worker/src/test_support.rs` (fake backend with
  content-ignoring spec conversion, temp sqlite databases).
- Mock-`PullClient` script tests (create/delete/no-op/backoff/transport),
  plus a loopback stub-`Master` test proving the real `RpcPullClient`
  path including the index-key bridge.
- Mock-`PushClient` script tests (retry/backoff/transport) plus a loopback
  stub-`Master` test capturing `pushData` wire shape (ids, statuses,
  generation) and the rejection mapping.

## See also

- [../control-plane/node-state.md](../control-plane/node-state.md) — control-plane assignment semantics
- [public-proxy.md](./public-proxy.md) — worker public proxy
- [../context-map.md](../context-map.md) — navigation

## Failed VMs (2026-12-01)

- **Health:** `ch/handle.rs` `health` reads `/proc/<pid>/stat` of the VM's cloud-hypervisor. A process that is gone or a zombie means the VM failed.
- **The supervisor** (`vmm/supervisor.rs` `check_health`, every health tick) handles each failed VM:
  - it logs change `vm_failed` with the reason;
  - it deletes the VM (cleanup, change `vm_deleted`);
  - it calls `AppliedGeneration::forget()`.
- **Why forget:** same-generation polls skip the reconciler. With the generation forgotten, the next poll gets the whole assignment and recreates what is gone. The volumes keep the data.

## Heartbeat metrics (2026-12-01)

- **Per VM** in `pushData`: `RunningVm.ip`, `uptime`, and in `VmMetrics` the cumulative `cpuMs`, `memoryUsage` (RSS), network rx/tx, and disk read/write bytes.
- **Per host** in `WorkerMetrics`: `memTotal`, `memAvailable`, `load1`, `cpus`.
- **Source:** `heartbeat.rs` `build_report`, from `Handle::stats`, `Handle::ip` and `metrics::host`; serialized in `pull.rs`.
- **Reader:** the control plane's metrics module keeps rollups and derives rates (`control_plane/src/metrics/`).

## Guest channel: logs and health checks

- **Guest side** (`nix/lib/vm/guest-agent.nix`, in every Procurator VM image; `procurator.vm.guestAgent.{enable,port}`): `journalctl --output=json --follow` piped to `socat VSOCK-CONNECT:2:1024`, cursor in `/run` so reconnects resume.
- **Health checks** (the guest side was in `nix/lib/system/vm.nix`, deleted 2026-12-04; `plans/platform-local.md` T12 brings it back): each service with a `healthcheck` gets `pcr-health-<svc>` (oneshot + timer every `interval_secs`, `timeout_secs`, `retries`; Compose test forms `CMD`, `CMD-SHELL`, string, `NONE`). Each run logs `PROCURATOR_HEALTH_{SERVICE,STATUS,FAILURES,OUTPUT}` with `logger --journald`. Status: `passing`, `retrying` (fewer than `retries` consecutive failures), `failing`.
- **Worker side** (`worker/src/guest/`): CH gets a vsock device (`cid 3`, `<vm_dir>/vsock.sock`, `dtos.rs`); `GuestChannel` listens on `<vm_dir>/vsock.sock_1024` and keeps, per VM, the newest `guest_log_bytes` of journal (default 1 MiB; NixOS `guestLogBytes`) plus the last health result per service. Owned by `ch::Handle`; aborted with it.
- **Out of the worker:**
  - heartbeats: `RunningVm.health` (per service) and `RunningVm.requests` (proxy counters per path);
  - `Worker.readLogs(id, after, limit)` → entries with a seq, `next`, `dropped` (a seq from before a worker restart reads from the oldest kept).
- **Proxy counters** (`guest/requests.rs`): the JWT proxy counts each forwarded request per VM and path (query dropped, 64 paths then `other`): requests, 4xx, 5xx/upstream failures, latency sum and max. App traffic does not pass through this proxy yet (no app ingress).

## Registration and schema 3 calls (plan `deploy-and-atlas.md` T06)

Decision: `../decisions/deployment-pipeline.md` P2. Code: `worker/src/session.rs`, `worker/src/server.rs`.
- **Register:** each heartbeat connection starts with `register`, which hands over the worker's own `Worker` server as a capability, plus the host's capacity. The hotplug ceiling is 0 until T13 reads it from config. A refusal is logged and the heartbeats go on.
- **Heartbeat:** after each `pushData`, the worker sends `heartbeat` with its VMs by id and state. They have no labels, since they come from older specs. `inventoryVersion` is an order-independent hash of the VMs' ids and IPs.
- **Served on the capability:**
  - `execute` answers `failed` until T13;
  - `inventory()` lists each VM's id and IP (tap, MAC and bridge come with T13);
  - `metrics(since)` answers an empty batch until T14.
- **Deleted in T13:** the pull loop, `pushData` and `getAssignment`.
