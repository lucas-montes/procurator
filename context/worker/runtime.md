# Worker runtime

What a worker runs and how it talks to the control plane. Code:
`worker/src/lib.rs` (task wiring), `heartbeat.rs`, `session.rs`,
`server.rs`, `vmm/supervisor.rs`, `ch/`, `guest/`; config in
`worker/src/config.rs`. Decision: `../decisions/deployment-pipeline.md` P2, P8.

## Tasks (`lib.rs` `run`)

RPC server (`server.rs`), TLS proxy, ingress, VM supervisor, heartbeat loop
and state lines, on one Tokio runtime; RPC and heartbeat run on a
`LocalSet` (capability clients are thread-local).

## Connection to the control plane (`heartbeat.rs`, `session.rs`)

- **Workers only dial out.** `run_heartbeat_loop` dials `master_addr`
  (`session::connect`), calls `register`, then `heartbeat` every
  `heartbeat_interval_millis` until the connection breaks; it redials with
  capped exponential backoff (30 s). A refusal (`Rejected`) backs off in
  place; errors never escape the loop.
- **`register`:** the worker's id, host capacity (CPUs, memory MiB), the
  hotplug ceiling (0 until T13 reads it from config), and the worker's own
  `Worker` server as a capability. A refusal is logged and heartbeats go on.
- **`heartbeat`:** each VM by id and state (`running`/`failed` from
  `Handle::health`), sorted by id, without labels or units (they come with
  schema 3 specs, T13), and `inventoryVersion`: an order-independent hash of
  the VMs' ids and IPs (`session::inventory_version`).
- **Served back on the capability** (`server.rs`), over the same connection:
  - `metrics(since)`: one sample taken now (no buffer until T14; `seq` and
    `next` are `since + 1`): host memory, load and CPUs; per VM `uptime`,
    cumulative `cpuMs`, RSS, network rx/tx, disk read/write bytes, each
    service's last health result, and the proxy's counters per path;
  - `inventory()`: each VM's id and IP, with the same version (tap, MAC and
    bridge come with T13);
  - `execute(Command)`: answers `failed` until T13.
- **No desired state reaches the worker** until T09 (the reconciler calls
  `execute`) and T13 (the worker runs it). VMs come from `pcr-test worker
  create` on the worker's own RPC listener.

## Config (`worker/src/config.rs`)

- `worker_id: String` — required, blank rejected at startup (fail-fast).
- `master_addr: SocketAddr` — required.
- `heartbeat_interval_millis` — default 5000. The Nix config builder
  (`nix/modules/worker/config.nix`) emits every key.

## VM creation (`worker/src/ch/factory.rs`, `create_vm`)

These are the steps in order. The 2026-11-30 bring-up through a QEMU worker hit each of these points:

1. **Startup:** the worker creates `state_dir` (`worker/src/lib.rs`), because SQLite doesn't create the database's directory. Before, a manual run crashed with `unable to open database file`.
2. **VM directory:** `<runtime_dir>/<vm_id>/` is guarded by `VmDirCleanup`, an RAII guard that removes it on any failure until `vm.create` succeeds.
   - **Why:** each attempt copies the root disk (about 1.3 GB). Retries of a failing creation used to fill the disk.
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

## Failed VMs

- **Health:** `ch/handle.rs` `health` reads `/proc/<pid>/stat` of the VM's cloud-hypervisor. A process that is gone or a zombie means the VM failed.
- **The supervisor** (`vmm/supervisor.rs` `check_health`, every health tick) logs change `vm_failed` with the reason and deletes the VM (cleanup, change `vm_deleted`). The volumes keep the data.
- **Recreating it** is the control plane's job once its reconciler runs (T09); until then a failed VM stays gone.

## Guest channel: logs and health checks

- **Guest side** (`nix/lib/vm/guest-agent.nix`, in every Procurator VM image; `procurator.vm.guestAgent.{enable,port}`): `journalctl --output=json --follow` piped to `socat VSOCK-CONNECT:2:1024`, cursor in `/run` so reconnects resume.
- **Health checks** (the guest side was in `nix/lib/system/vm.nix`, deleted 2026-12-04; `plans/platform-local.md` T12 brings it back): each service with a `healthcheck` gets `pcr-health-<svc>` (oneshot + timer every `interval_secs`, `timeout_secs`, `retries`; Compose test forms `CMD`, `CMD-SHELL`, string, `NONE`). Each run logs `PROCURATOR_HEALTH_{SERVICE,STATUS,FAILURES,OUTPUT}` with `logger --journald`. Status: `passing`, `retrying` (fewer than `retries` consecutive failures), `failing`.
- **Worker side** (`worker/src/guest/`): CH gets a vsock device (`cid 3`, `<vm_dir>/vsock.sock`, `dtos.rs`); `GuestChannel` listens on `<vm_dir>/vsock.sock_1024` and keeps, per VM, the newest `guest_log_bytes` of journal (default 1 MiB; NixOS `guestLogBytes`) plus the last health result per service. Owned by `ch::Handle`; aborted with it.
- **Out of the worker:**
  - `metrics(since)`: each VM's `health` (per service) and `requests` (proxy counters per path), pulled by the control plane;
  - `Worker.readLogs(id, after, limit)` → entries with a seq, `next`, `dropped` (a seq from before a worker restart reads from the oldest kept).
- **Proxy counters** (`guest/requests.rs`): the JWT proxy counts each forwarded request per VM and path (query dropped, 64 paths then `other`): requests, 4xx, 5xx/upstream failures, latency sum and max. App traffic does not pass through this proxy yet (no app ingress).

## Tests

- Shared fakes in `worker/src/test_support.rs` (fake backend with
  content-ignoring spec conversion, temp sqlite databases).
- `heartbeat.rs`: mock-`PushClient` script tests (retry/backoff/transport),
  a loopback stub-`Master` test of the heartbeat's wire shape and the
  refusal mapping, and the redial loop without a control plane.
- `session.rs`: a real embedded control plane calls a registered worker
  back (`inventory`, `metrics`, `execute`) through `getWorker`.

## See also

- [../control-plane/node-state.md](../control-plane/node-state.md) — the control plane's side
- [public-proxy.md](./public-proxy.md) — worker public proxy
- [../context-map.md](../context-map.md) — navigation
