# Worker runtime

What a worker runs and how it talks to the control plane. Code:
`worker/src/lib.rs` (task wiring), `executor.rs`, `applied.rs`,
`heartbeat.rs`, `session.rs`, `server.rs`, `spec.rs`, `vmm/`, `ch/`,
`guest/`; config in `worker/src/config.rs`. Decision:
`../decisions/deployment-pipeline.md` P2, P8.

## Tasks (`lib.rs` `run`)

RPC server (`server.rs`), TLS proxy, ingress, VM supervisor, heartbeat loop
and state lines, on one Tokio runtime; RPC, executor and heartbeat run on a
`LocalSet` (capability clients are thread-local).

- **Startup:** creates `state_dir`, frees every IP lease of the last run
  (its VMs ran in the worker's cgroup and are gone), then
  `run_heartbeat_loop` first restores the applied VMs (below), then dials.

## Connection to the control plane (`heartbeat.rs`, `session.rs`)

- **Workers only dial out.** `run_heartbeat_loop` dials `master_addr`
  (`session::connect`), calls `register`, then `heartbeat` every
  `heartbeat_interval_millis` until the connection breaks; it redials with
  capped exponential backoff (30 s). A refusal (`Rejected`) backs off in
  place; errors never escape the loop.
- **`register`:** the worker's id, host capacity (CPUs, memory MiB), the
  hotplug ceiling (`vmm.hotplug_cpus`, `vmm.hotplug_memory_mib`), its VM
  subnet (`Factory::subnet`: bridge, gateway, IP pool, netmask), and the
  worker's own `Worker` server as a capability.
- **`heartbeat`:** each VM by key, with its labels, its state
  (`running`/`failed` from `Handle::health`) and each service unit its
  guest's systemd has loaded (`active` for active/activating/reloading,
  `failed`, else `inactive`; read over vsock each beat, none while the
  guest is unreachable), sorted by key, and `inventoryVersion`: an
  order-independent hash of each VM's key, IP, TAP, MAC and bridge
  (`session::inventory_version`).
- **Served back on the capability** (`server.rs`), over the same connection:
  - `execute(Command)`: the executor (below);
  - `inventory()`: each VM's key, labels, IP, TAP, MAC and bridge, with the
    same version;
  - `metrics(since)`: the buffered samples after `since` (Observation,
    below), with `next` and `dropped`;
  - `listVms`: each VM with what the newest sample measured of it.
- **The worker's own listener** (`rpc_listen_addr`, no auth, trusted
  networks only) serves the same `Worker`, for `pcr-test worker …`.

## Executor (`executor.rs`)

- **Commands** (`execute`), each replying `applied`, `failed(error)` or
  `busy`; all idempotent:
  - `createVm(VmSpec)`: key `<vm>.<environment>.<project>` of its labels
    (the spec's `id` must equal it). Already running with the same spec
    (canonical bytes): `applied`; with another: `failed`. Otherwise: read
    the services' secrets, `nix-store --realise` the missing store paths
    (kernel, initrd, the system of `init=`, each service's package and
    config), create the VM (factory), boot it (supervisor), wait up to 60 s
    for the guest's `READY=1`, mount each volume, start each service. Any
    failure after creation deletes the VM again.
  - `deleteVm(labels)`: deletes it if it runs; forgets its applied spec;
    volumes are kept.
  - `resizeVm`: cloud-hypervisor `vm.resize` (vCPUs up to `max_vcpus`,
    memory within the hotplug room).
  - `startService`/`restartService`: the full service through the guest's
    systemd; a start of a loaded unit restarts it.
  - `reloadService`: the stored service with the new config; `SIGHUP`,
    `SIGUSR1`, `SIGUSR2` signal the main process, empty restarts.
  - `updateService`: replaces the service's ingress routes on the running
    VM (`Handle::set_routes`) and its calls (`ingress.md`); ports, health
    and metrics are stored only.
  - `stopService`: stops the unit and drops its routes.
- **One command per VM at a time:** a second one for the same key answers
  `busy` (`Claims`).
- **Secrets:** `secrets_file`, a TOML table `name = "value"`, read at each
  command; a missing name fails the command. Services get them as systemd
  credentials.
- **Applied specs** (`applied.rs`): `<state_dir>/applied/<key>.spec`, the
  canonical `VmSpec` of each applied VM, written through a temporary file.
  Every applied command edits it (resize through `Factory::resize_spec`,
  services and routes through `put_service`/`drop_service`/
  `reload_service`/`update_service`). `restore` creates every stored VM
  at startup, before registering; a VM that fails to restore is logged
  (`vm_restore_failed`) and left to the control plane.

## Config (`worker/src/config.rs`, defaults in `nix/modules/worker/config.nix`)

- `worker_id: String` — required, blank rejected at startup (fail-fast).
- `master_addr: SocketAddr` — required.
- `heartbeat_interval_millis` — 5000.
- `secrets_file` — optional.
- `vmm`: `binary_path`, `virtiofsd_path`, `runtime_dir`, `state_dir`,
  bridge and IP pool, `guest_log_bytes`, `guest_spans_kept` (256), `hotplug_cpus` (8),
  `hotplug_memory_mib` (16384).

## VM creation (`worker/src/ch/factory.rs`, `create_vm`)

Every VM boots the base image (`nix/lib/baseImage.nix`) with the worker's
`/nix/store` shared read-only.

1. **Checks:** the key is a plain name (it names directories); kernel,
   initrd and system exist (the executor realised them).
2. **VM directory** `<runtime_dir>/<key>/` (a leftover is removed first),
   guarded by `VmDirCleanup` until `vm.create` succeeds: `ch-api.sock`,
   `fs.sock`, `vsock.sock` (mode 0600: whoever opens it drives the guest's
   systemd as root), `vsock.sock_1024` (journal), `vsock.sock_5001`
   (ready), `serial.log`, `virtiofsd.log`.
3. **Volumes:** `<state_dir>/volumes/<key>/<serial>.img`, sparse, created
   once at `sizeMiB` and kept; attached with virtio `serial`. The guest
   formats a fresh one ext4 and mounts it (`mount_volume`).
4. **Processes:** a TAP on the bridge, `virtiofsd --readonly
   --sandbox=namespace --cache=always` on `/nix/store`, then
   `cloud-hypervisor`; a failure removes the TAP.
5. **Lease:** an IP from the pool, reused when the key already holds one.
6. **`vm.create`** (`dtos.rs` `finalize_for_runtime`): the base cmdline plus
   `procurator.ip=/gw=/pfx=`; volumes; net (TAP, MAC); `fs` tag `store`;
   `max_vcpus` raised to the ceiling; memory `shared` with virtio-mem
   `hotplug_size` up to the ceiling (128 MiB blocks); console off, serial
   to the log; vsock cid 3.
7. **Boot** through the supervisor, which keeps the handle in the registry.

The NixOS module (`nix/modules/worker/default.nix`) puts `nix` on the unit's `path` and the user in `kvm` and `netdev` (declared by `vmm.nix`), with `CAP_NET_ADMIN` and `CAP_NET_RAW`. State and runtime dirs are under its `StateDirectory`, `/var/lib/procurator-worker`.

## Failed and deleted VMs

- **Health:** `ch/handle.rs` `health` reads `/proc/<pid>/stat` of the VM's
  cloud-hypervisor and virtiofsd. A process that is gone or a zombie means
  the VM failed.
- **The supervisor** (`vmm/supervisor.rs` `check_health`, every health
  tick) logs change `vm_failed` and deletes the VM (change `vm_deleted`).
  The volumes and the applied spec are kept; the control plane creates it
  again (missing in the next heartbeat).
- **Delete is abrupt** (`vm.delete`, then the processes are killed): what
  the guest has not flushed to a volume is lost.

## Operator calls (`server.rs`, `flows.rs`)

On the `Worker` capability (reached through the control plane's `getWorker`, or on the test listener):
- `pauseVm`, `resumeVm`: fail on an unknown VM; the handle keeps `paused`, heartbeats send `paused` and skip reading its units.
- `snapshotVm(id)`: pauses, `vm.snapshot` to `<state>/backups/<vm>/<unix>-snapshot`, resumes (unless an operator paused it). Answers the directory.
- `backupDisk(id)`: pauses, copies each volume (`cp --reflink=auto --sparse=always`) to `<state>/backups/<vm>/<unix>-disks`, resumes. Fails for a VM without volumes. Nothing prunes `backups/`.
- `capture(id, seconds, maxBytes)`: `tcpdump -i <tap> -U -n -s 0 -w -` for at most 60 s and 16 MiB; the last packet may be cut at the limit.
- `filterFlow(id, peer, block|throttle, rateKbytes, seconds)`: nftables rules in table `bridge procurator_flows` (chains forward, input, output at priority -10): from the VM `iifname <tap>` (with `ip daddr <peer>`), to it `oifname <tap>` (with `ip saddr <peer>`); verdict `drop` or `limit rate over N kbytes/second drop`; comment `procurator expires=<unix>`, at most a day. `sweep()` (every 5 s) deletes expired rules by handle; it stops when the host has no `nft`. The Nix unit has `nftables` and `tcpdump` on its PATH.

## Limits

- TAPs of a worker that stopped without deleting its VMs are left on the
  bridge.
- `VmStatus.contentHash`/`drifted` (`listVms`) stay empty/false: drift is
  the control plane's (ledger and heartbeat).

## Observation (`observe/`, `metrics.rs`)

- **`Observer`** (`Rc<RefCell>`, on the `LocalSet`), shared by the executor, the prober and the collector: startup timings, probe state, last unit state per service, pending events, and the sample buffer.
- **Collector** (`collector.rs`): every `metrics.collect_interval_millis` (Nix default 15 s) one `MetricsSample`:
  - host: memory, load, CPUs, CPU busy fraction (`/proc/stat` delta), used/total bytes of the applied-spec dir's filesystem (`statvfs`), uptime;
  - per VM: uptime, VMM CPU time and RSS, CH net/disk counters, its TAP's counters (`/sys/class/net/<tap>/statistics`, host view), startup timings of its last `createVm` (download with the count of paths fetched, boot, ready), health, proxy counters per path;
  - per service of its applied spec: package and config paths, unit state, CPU, memory (current, peak), IO, IP bytes and packets, tasks, restarts, `Result`, main exit status, OOM kills seen (systemd over vsock); the app's `/metrics` page (≤ 256 KiB, 5 s timeout) at most every `metrics.app_scrape_interval_millis` (Nix 30 s), only in the sample that scraped it;
  - the events since the last sample.
- **Buffer** (`buffer.rs`): serialized samples, seq from 1, the newest within `metrics.buffer_bytes` (Nix 4 MiB; oldest dropped first, newest always kept); survives a disconnect, not a worker restart (a `since` it never gave reads from the oldest, as dropped).
- **Prober** (`prober.rs`): every `health.interval_millis` (Nix 10 s) a GET to `http://<vm ip>:<port><path>` of each service declaring `health`, within `health.timeout_millis` (Nix 2 s); 2xx passes. Status `passing`, `retrying` (fewer than `health.retries` failures in a row, Nix 3) or `failing`; output ≤ 256 bytes; time to the first pass from the service's (re)start by a command, or from the first check.
- **Events** (`WorkerEvent`: at, kind, VM key, service, detail):
  - executor: `vm_created` (timings), `vm_deleted`, `vm_resized`, `service_reloaded`, `service_updated`, `service_stopped`;
  - collector, comparing each unit with the last sample (not systemd signals): `service_started`, `service_restarted` (restarts grew), `service_crashed` (failed, or restarted with a `Result` other than `success`), `service_oom_killed` (`Result` `oom-kill`);
  - prober: `health_passing`, `health_failing`, on a change to either.
- `register` carries `collectIntervalMs`.
- **Not measured:** per-VM pressure (VMs run in the worker's cgroup, none of their own) and balloon figures (memory grows by virtio-mem, no balloon).

## Guest channel: logs

- **Guest side** (`nix/lib/vm/guest-agent.nix`, in every Procurator VM image; `procurator.vm.guestAgent.{enable,port}`): `journalctl --output=json --follow` piped to `socat VSOCK-CONNECT:2:1024`, cursor in `/run` so reconnects resume.
- **Worker side** (`worker/src/guest/`): CH gets a vsock device (`cid 3`, `<vm_dir>/vsock.sock`, `dtos.rs`); `GuestChannel` listens on `<vm_dir>/vsock.sock_1024` and keeps, per VM, the newest `guest_log_bytes` of journal (default 1 MiB; NixOS `guestLogBytes`), and parses span lines out of it into a `SpanStore` (`guest/spans.rs`: counters per caller → callee, newest `guest_spans_kept` spans per service; `Worker.trace`). Convention: `specs/request-spans.md`. Owned by `ch::Handle`; aborted with it.
- **Out of the worker:**
  - `Worker.readLogs(id, after, limit, service)` → entries with a seq, `next`, `dropped` (a seq from before a worker restart reads from the oldest kept); `service` keeps only the lines of its unit `<service>.service`, and when fewer than `limit` match, `next` is the newest seq.
- **Proxy counters** (`guest/requests.rs`): the JWT proxy counts each forwarded request per VM and path (query dropped, 64 paths then `other`): requests, 4xx, 5xx/upstream failures, latency sum and max, and a latency histogram (`LATENCY_BOUNDS_MS`; also on ingress calls and span counters). App traffic does not pass through this proxy yet (no app ingress).
- **Flows** (`observe/conntrack.rs`, `observe/flows.rs`): each sample dumps conntrack over netlink and counts, per VM, the connections it opened (bytes, packets, opened, open now) into `VmSample.flows`, naming VM and ingress destinations. Needs `CAP_NET_ADMIN` (the unit has it) and `nf_conntrack_acct` (`vmm.nix`). See `specs/request-spans.md` Flows.
- **Hardware** (`hardware.rs`): the collector reads it on its first sample and every 10 minutes into the observer; `inventory()` answers it (`Common.Hardware`: BIOS from DMI, CPU from `/proc/cpuinfo`, NICs with a device from sysfs plus the ethtool `GDRVINFO` ioctl for firmware, LLDP neighbours from `lldpcli -f json`, disks from `/sys/block` with `smartctl -H -j`) and its hash adds to the inventory version, so a change is pulled again. Power: `WorkerMetrics.powerWatts` from RAPL package-0 energy between samples, else `ipmitool dcmi power reading`, else -1 (unknown). Tools run with a 5 s timeout; anything missing or refused reads unknown. Under the worker's sandbox (`DevicePolicy=closed`, no `CAP_SYS_RAWIO`/`CAP_SYS_ADMIN`) SMART and IPMI read unknown even when enabled; reading `smartd`'s state files would avoid it. Nix: `services.procurator.worker.hardware.{lldp,smart,power}` (lldpd and the worker in `_lldpd`; smartmontools on PATH; RAPL counter readable by the worker's group).

## Tests

- Shared fakes in `worker/src/test_support.rs` (fake backend with
  content-ignoring spec conversion, temp sqlite databases).
- `heartbeat.rs`: mock-`PushClient` script tests (retry/backoff/transport),
  a loopback stub-`Master` test of the heartbeat's wire shape and the
  refusal mapping, and the redial loop without a control plane.
- `session.rs`: a real embedded control plane calls a registered worker
  back (`inventory`, `metrics`, `execute`) through `getWorker`.
- `ch/factory.rs`: VM directory layout, volumes kept across runs, keys and
  serials that are not plain names refused. `ch/dtos.rs`: the spec read
  from capnp and the runtime settings (store share, hotplug, cmdline
  tokens).

## See also

- [../control-plane/node-state.md](../control-plane/node-state.md) — the control plane's side
- [public-proxy.md](./public-proxy.md) — worker public proxy
- [../context-map.md](../context-map.md) — navigation
