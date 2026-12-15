# Plan: deployment schema 3, live service changes, and the python-server example

The user, 2026-12-15: redo `examples/python-server` so it deploys the way production does. The platform (control plane, cache, workers, ingress) is assumed to be running already. The example holds only what a project supplies: one custom-built service and the VM it runs in, built with `nix/lib`. devtools publishes the same file the CI deploys.

Every kind of change must be handled with only what's necessary touched: code, config, secrets, routes and health, machine size. The same interface must drive a service in a microVM or as a systemd unit on a host.

Status: decisions agreed with the user (2026-12-15). T01 is done; T02 is a feasibility gate.

## Terms (agreed)
| Term | Meaning | Kubernetes analogue |
|---|---|---|
| **app** | The built artifact: a package | image |
| **service** | The smallest runnable unit: one process with its config, secrets, ports, routes, health and metrics. It runs as the systemd unit `<service>.service`, in a microVM or on a host | container |
| **VM** | The placement unit: resources, placement, volumes and services | pod |
| **project / environment** | The scope of one deployment file (`python-server` / `dev`) | namespace |
| **deployment file** | `procuratorDeployment`: the schema 3 JSON a flake outputs, which the CI and devtools publish | manifest |

## Decisions (agreed)
- **Schema 3** ([../specs/deployment-schema.md](../specs/deployment-schema.md)). Versions 1 and 2 are dropped. One shared crate, `deployment`, holds the types, parsing, validation, `diff` and the `VmSpec` encoding. It is used by ci_service, the monolith, the control plane's embedded publisher and devtools. devtools' `spec.json` is removed.
- **Scoped publish:** a file replaces only its `project` + `environment`.
- **Placement:** a strategy enum per VM in the file and in `VmSpec`, resolved by the control plane. For now only `static { worker }`.
- **Routes:** hosts derived as `<service>.<environment>.<project>`.
- **The VM is a base; services run on it.**
  - Procurator's base image is generic: systemd, the log stream, systemd's remote control, hotplug onlining.
  - The worker's `/nix/store` is shared read-only into each VM (virtiofs).
  - The worker creates services at run time as systemd units.
- **No custom guest agent:** the worker talks to systemd directly through its D-Bus API.
  - Inside a VM: `systemd-stdio-bridge`, socket-activated on vsock.
  - On a host: the local system bus.
  - One `ServiceRuntime` interface, one implementation over D-Bus, two connections.
- **Changes:** computed by `deployment::diff`; the worker executes them.

  | Change | Action |
  |---|---|
  | code | restart the service |
  | config | reload (SIGHUP, swap the stable config link) or restart, as the service declares |
  | secrets | restart |
  | routes, health | update in place |
  | size | live resize through cloud-hypervisor hotplug, grow or shrink (replace only past the hotplug ceiling) |
  | base image or volumes | replace |

- **Config:** a JSON file written by Nix from `settings`, passed as `--config ${config}`. No env vars for config.
- **Secrets, option (a):** only names in the file. The worker reads the values from a local file (its config names the path) and sets them as systemd credentials.
- **Host runtime, option (a):** implemented and covered by integration tests. Placing services on hosts (schema, control plane, ingress) comes later.
- **Health:**
  - the worker probes the declared path from the host;
  - the control plane aggregates and emits events;
  - an external checker crate comes later.

  The journal-based `PROCURATOR_HEALTH_*` parsing is removed.
- **Logs:** the existing journal stream over vsock, with each line tagged with its service by unit.
- **Metrics:**
  - fill the placeholders sent as zero today;
  - tap counters per VM;
  - per-service systemd accounting (CPU, memory, IO, restarts, OOM, exit status, IP bytes and packets);
  - pressure per VM;
  - the guest's own memory figures (balloon statistics);
  - startup timings;
  - the app's optional `/metrics`.
- **Events:** systemd unit changes (D-Bus signals) plus the worker's own actions.
- **Labels:** every metric, event and log line carries project, environment, VM, service, generation and commit.

## Tasks

### T01: Schema 3 spec and decision
- Status: done (2026-12-15). Revised the same day: base image, services at run time, reload, secrets, metrics, volumes, `diff`, labels. Files: `specs/deployment-schema.md`, `decisions/deployment-schema-v3.md`.

### T02: Feasibility spike (gate)
- **Boundaries:** a throwaway setup in the scratchpad (nothing committed). With cloud-hypervisor on worker-1, prove:
  1. virtiofs sharing of the host's `/nix/store` (needs `memory shared=on`) **together with** CPU hotplug and memory hotplug (virtio-mem): boot, grow CPUs and memory, check that the guest sees them online;
  2. the worker reaching the guest's systemd over cloud-hypervisor's vsock: the host connects to the Unix socket, sends `CONNECT <port>`, then talks D-Bus via `systemd-stdio-bridge` (zbus). Start a transient unit, reload it with a signal, read its properties, receive a unit-change signal, and set a credential;
  3. the guest's ready signal (`sd_notify` over vsock) arriving at the host through cloud-hypervisor. If it doesn't, the fallback is the first successful D-Bus connection.
- **Done:** each point is proven or has a recorded fallback, and the findings are written into this plan. If point 1 fails, stop and decide with the user.
- **Verify:** the commands and outputs are recorded in the Findings section below.
- Status: done (2026-12-15). All three points proven (S1–S9 below). The client was `busctl --address=unixexec:…` through a CONNECT-handshake relay, not zbus; zbus over the same stream is T09.

### T03: `deployment` crate
- **Boundaries:**
  - a new crate `deployment/` with schema 3 types (private fields, getters only where read), `parse`, validation and hand-written error enums;
  - ci_service's `domain/deploy.rs` keeps the deploy settings and uses the crate for the file, deleting its v1/v2 code;
  - the crate is added to `nix/packages.nix`.
- **Done:** every validation rule in the spec is tested, and the example file round-trips.
- **Verify:** `cargo test -p deployment -p ci_service`, `cargo clippy` on both, `nix build .#ci_service`.
- Status: todo

### T04: Change detection
- **Boundaries:** `deployment::diff(old, new)` is pure. It returns a per-VM action (`None`, `Resize{cpus, memory}`, `Replace`) and per-service actions (`None`, `UpdateMeta`, `Reload(signal)`, `Restart`, `Start`, `Stop`), following the spec's table. `Resize` vs `Replace` takes the worker's hotplug ceilings as input.
- **Done:** one test per row of the spec's change table, plus mixed changes.
- **Verify:** `cargo test -p deployment`.
- Status: todo

### T05: `VmSpec` and the encoder
- **Boundaries:**
  - `commands/schema/common.capnp`, as in the spec: placement, services, labels, volumes;
  - `deployment::encode` and a decoder;
  - `control_plane/src/embedded.rs`, `src/deploy.rs` and every reader of `targetWorker` switch over.
- **Done:** one encoder used by every publisher, and an encode/decode round trip.
- **Verify:** `cargo test` for `commands`, `deployment`, `control_plane`, `worker` and the root crate.
- Status: todo

### T06: Control plane: scoped publish, placement, labels
- **Boundaries:**
  - **Scoped publish:** publishing replaces only the file's `project` + `environment`. The generation's desired state is the union of scopes, and `vms: []` removes a scope.
  - **VM keys:** `<id>.<environment>.<project>`.
  - **Placement:** `explicit_map` becomes a resolver over `Placement::Static(worker)`. Unknown workers are rejected.
  - **Labels:** the control plane fills `generation` and `commit` on publish.
- **Done:**
  - publishing A, then B, keeps A;
  - republishing A with one VM changed changes only that VM's bytes;
  - an empty A removes only A;
  - the rejection tests are kept.
- **Verify:** `cargo test -p control_plane`. `context/control-plane/node-state.md` updated.
- Status: todo

### T07: Nix base VM image and service builder
- **Boundaries:**
  - **`nix/lib` base image:**
    - root in memory, `/nix/store` from virtiofs;
    - a systemd socket on vsock that runs `systemd-stdio-bridge`;
    - the ready signal (per T02);
    - hotplug onlining (kernel parameter or udev rule);
    - `DefaultIPAccounting`, `DefaultMemoryAccounting`, `DefaultIOAccounting`; the CPU-onlining udev rule and `memhp_default_state=online_movable` (S2); the notify credential (S9); trimmed for boot time (Findings: under 3 s);
    - the existing log stream (`guest-agent.nix`).

    The current `vmImage` is replaced by it.
  - **`procurator.lib.<system>.service`:** `{ name; package; command; settings; reload; secrets; ports; routes; health; metrics; }` writes the config file and returns the schema's service entry. It is data, not a NixOS module, so it isn't tied to a VM.
  - `nix/lib/system/options.nix` is deleted.
- **Done:** the base image boots under the T02 setup, with a reachable D-Bus and the store visible.
- **Verify:** `nix build` of the base image and `nix flake check` at the repo root.
- Status: todo

### T08: Nix deployment builder
- **Boundaries:** `procurator.lib.<system>.deployment { project; environment; vms.<id> = { placement; cpus; memoryMiB; volumes; services; }; }` writes the schema 3 JSON:
  - route hosts are derived;
  - the base image's boot files are filled in;
  - store paths keep their string context.
- **Done:** the output parses with `deployment::parse`, and `nix path-info -r` of the file lists the base image, the package and the config.
- **Verify:** build the example's file, then parse it in a test fixture.
- Status: todo

### T09: `service_runtime` crate
- **Boundaries:** `trait ServiceRuntime` (async, `impl Future`):
  - `apply(service, action)`, `stop`, `status`, `units()` (what is running, for reconnects);
  - `metrics(service)`: systemd's per-unit accounting;
  - `subscribe()`: unit-change signals.

  One implementation over systemd's D-Bus API (zbus):
  - transient units `<name>.service`;
  - the stable config link (`${config}`);
  - reload by signal;
  - credentials through `SetCredential`.

  Two connections:
  - the local system bus (host);
  - a stream over cloud-hypervisor's vsock (VM).
- **Done:** start, reload, restart, stop, status, metrics and a signal all work against a real systemd. The host path is covered by an integration test (on the user bus, skipped without systemd).
- **Verify:** `cargo test -p service_runtime`, `cargo clippy`.
- Status: todo

### T10: Worker: run VMs on the base, apply changes (F12)
- **Boundaries:**
  - **VM creation:** a `virtiofsd` per VM sharing the store (supervised); a per-VM share directory for the config links; vsock; hotplug ceilings from the worker config.
  - **Reconcile:** runs `deployment::diff` (fixes F12).
    - Resize goes through cloud-hypervisor's `vm.resize`.
    - Replace is delete, then create.
    - Service actions go through `ServiceRuntime`.
    - Before an action, the worker downloads the needed store paths.
  - **Secrets:** read from the local secrets file named in the worker config.
  - **Reconnect:** after a worker or connection restart, the worker reads `units()` and applies the diff.
  - **Drift:** `contentHash` and `drifted` are filled.
- **Done:** worker tests cover every action:
  - a code change restarts only the service;
  - a config change reloads it;
  - a size change resizes it;
  - a base image change replaces the VM;
  - an unchanged spec does nothing.
- **Verify:** `cargo test -p worker`, `cargo clippy -p worker`, plus the manual run in T13. F12 marked fixed in `plans/platform-local.md`.
- Status: todo

### T11: Worker and control plane observability
- **Boundaries:**
  - **Health:** a prober per service (interval, timeout and retries in the worker config) reports status, failures, the last output and the time to the first pass. The `PROCURATOR_HEALTH_*` journal parsing is removed.
  - **Logs:** each line is tagged with its service by unit, the logs RPC takes a service filter, and devtools gets `worker logs <vm> --service`.
  - **Metrics:**
    - worker: CPU %, disk usage, uptime (the zeros today);
    - per VM: tap packets, bytes, drops and errors; pressure from the VM's cgroup; balloon memory figures; startup timings (download with paths local or fetched, boot, ready);
    - per service: systemd's CPU, memory (current, peak), IO, restarts, OOM kills, exit status, IP bytes and packets (S8); plus the app's `/metrics` when declared.
  - **Events:** from systemd signals (`service_started`, `service_crashed`, `service_restarted`, `service_oom_killed`) and from the worker's actions (`service_reloaded`, `service_updated`, `vm_resized`, `vm_replaced`, `health_passing`, `health_failing`).
  - **Labels:** every sample, event and log line carries the VM's `labels` and the service.
  - **Control plane:** stores the new samples and events, and emits `service_healthy` / `service_unhealthy`.
  - **devtools:** `worker list`, `cp status` and `cp events` show them.
- **Done:** each metric and event is visible in devtools on the T13 run.
- **Verify:** `cargo test -p worker -p control_plane -p devtools`, plus a prober test (pass, fail, recover) against a local HTTP server.
- Status: todo

### T12: devtools publishes the deployment file
- **Boundaries:** `cp publish <deployment.json> --netrc <file>`:
  - parses the file with `deployment`;
  - runs `nix copy` on the file's closure to the cache;
  - publishes with `deployment::encode`.

  `worker create` uses the same encoder. `devtools/examples/spec.json` and `devtools/src/spec.rs` are deleted. `devtools/README.md` is updated and links to `examples/python-server`.
- **Done:** only schema 3 is accepted.
- **Verify:** `cargo test -p devtools`, `cargo clippy -p devtools`.
- Status: todo

### T13: The python-server example
- **Boundaries:** `examples/python-server`:
  - the app reads `--config <file>` (port, greeting name), rereads it on SIGHUP, and uses no env vars; its tests cover the reload;
  - `flake.nix` uses `procurator.lib.<system>.service` and `.deployment`: one service `hello` (port `http` 8000, routed, health `/health`, reload SIGHUP) and one VM `hello` (1 CPU, 512 MiB, `static worker-1`), with `project = "python-server"`, `environment = "dev"`;
  - outputs: `packages.default`, `apps.default`, `procuratorDeployment`;
  - `nixConfig` keeps the local cache;
  - `service.nix`, `vm.nix`, `services/hello.nix` and the `vm-image` symlink are removed (the current uncommitted edits are superseded);
  - the README walks the devtools flow.
- **Done:** the manual run works end to end:
  1. Publish: `curl -H 'Host: hello.dev.python-server.apps.local' http://127.0.0.1:18100/health` returns `{"status": "ok"}`, and the timings and labels show up.
  2. Change the greeting (config): the service reloads, with no restart and no VM change. `/` shows the new greeting.
  3. Change the code: only the service restarts.
  4. Change the size to 2 CPUs and 1024 MiB: the VM is resized live, with the same uptime.
  5. Change only the route or health: nothing restarts.
  6. Add a test secret (option (a) file): the service restarts and reads it.
  7. Move placement to worker-2: the VM is replaced there, and the timings show the cache download. Compare with worker-1.
  8. `worker logs <vm> --service hello` shows the app's lines. Per-service metrics and the events of every step are visible.
  9. Break the health path: the service turns failing, with an event.
- **Verify:** the commands and outputs are recorded in the README's verified section, with the date.
- Status: todo

### T14: Validation and cleanup
- **Boundaries:** run `cargo test` and `cargo clippy` for the workspace, `nix flake check`, and `nix build` for the packages and the example. Update context:
  - `specs/ci-service.md` Deploy section (schema 3, the lib);
  - `specs/system-model.md` drift;
  - `specs/observability-ui.md` (what's built now);
  - `plans/platform-local.md` findings;
  - the glossary: app, service, VM, project, deployment file, placement strategy, base image (replacing "Explicit placement");
  - `context-map.md`: the new crates and spec;
  - `worker/` context.

  Then promote durable outcomes into decisions and delete this plan.
- **Done:** no drift between context and code, and every check is green.
- **Verify:** check outputs pasted into the session.
- Status: todo

## Out of scope
- **Dependencies between services:** `dependsOn`, the service map, firewall rules (nftables, systemd `IPAddressAllow`), observed connections between VMs (conntrack). This is the next plan.
- **Hosts as a placement target:** schema, control plane, ingress. The host runtime exists; it is only used in tests.
- **A real secret source:** the worker reads a local file for now.
- **Also out:**
  - eBPF, bandwidth limits, packet capture;
  - zero-downtime VM replacement;
  - the worker acting on failing checks;
  - the external checker crate;
  - label-based placement;
  - F13 (`worker curl` proxy port);
  - env vars in the schema.

## Findings

T02 spike, 2026-12-15, on luctop, as the user (`kvm` group, no root):
- **Setup:**
  - cloud-hypervisor 55.0, virtiofsd 1.14.0; guest systemd 262.2, kernel 6.18.66 (procurator's nixpkgs);
  - the guest is `base.nix` + `kernel-modules.nix` with root on tmpfs and `/nix/store` from virtiofs (`neededForBoot`, ro), `nix.enable = false`, and `procurator-netcfg` off;
  - the spike files were in the scratchpad and are not kept.

| # | Finding | Evidence |
|---|---|---|
| S1 | virtiofs store share + `memory shared=on` + virtio-mem + CPU hotplug work together. Guest boots from the host store | CH `--memory size=512M,shared=on,hotplug_method=virtio-mem,hotplug_size=1536M --cpus boot=1,max=4 --fs tag=store,…`; virtiofsd `--readonly --sandbox=namespace --cache=auto` as non-root |
| S2 | Live **grow and shrink** both work and the guest onlines the new resources. Shrink doesn't need a replace (the plan assumed it would): with `memhp_default_state=online_movable`, virtio-mem unplugs | guest `nproc`/`MemTotal`: 1 / 466508 kB → `resize --cpus 3 --memory 1536M` (33 ms call) → 3 / 1515084 kB → `resize --cpus 2 --memory 1024M` → 2 / 990796 kB. CPU onlining needs the udev rule `SUBSYSTEM=="cpu", ACTION=="add", ATTR{online}="1"` |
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
  - **T07** trims the base image: no firewall in the guest (the worker filters on the host), no catalog update, no suid wrappers, and the systemd initrd. Target: under 3 s.
- **Memory per VM on the host:** cloud-hypervisor RSS about 262 MiB (512 MiB guest, shared memory), plus two virtiofsd processes (about 3 MiB and 77 MiB).
- **The whole host store is visible in every guest** (read-only). A per-VM view of only the needed closure is a follow-up. Until then, secrets must never be in the store, which the design already requires.
- **Whoever can open a VM's vsock socket controls its systemd as root.** T10 keeps the socket owned by the worker, mode 0600.
- **Per-service pressure** isn't available without guest code, so T11 drops it. Per-VM pressure (the host cgroup) stays.
