# Deployment file, schema 3

The `procuratorDeployment` flake output: a derivation whose output is one JSON file describing the whole desired state of a project in one environment. The CI and devtools `cp publish` both publish it by its store path. Parsing, validation, the IR, change detection, planning and the encoding of worker commands live in the `deployment` crate. Decisions: [../decisions/deployment-schema-v3.md](../decisions/deployment-schema-v3.md), [../decisions/deployment-pipeline.md](../decisions/deployment-pipeline.md).

Status: built, not yet run end to end on a VM (the python-server manual run, [../plans/deploy-and-atlas.md](../plans/deploy-and-atlas.md)). Parsing, the Model, `diff`, `plan`, the command encoder and the report decoders (`deployment`), the schema, `register`/`heartbeat` with worker sessions, publishing by store path with generations per scope, and the reconciler (`../control-plane/node-state.md`), the worker executor and observation (`../worker/runtime.md`), and the metrics pull are built.

Only version 3 is accepted. Versions 1 and 2 were removed with no compatibility.

## Example

```json
{
  "version": 3,
  "project": "python-server",
  "environment": "dev",
  "revision": "3f1c2a9e…",
  "vms": [
    {
      "id": "hello",
      "placement": { "strategy": "static", "worker": "worker-1" },
      "cpus": 1,
      "memoryMiB": 512,
      "kernel": "/nix/store/…/bzImage",
      "initramfs": "/nix/store/…/initrd",
      "cmdline": "… init=/nix/store/…-procurator-base/init",
      "volumes": [],
      "services": [
        {
          "name": "hello",
          "package": "/nix/store/…-hello-python-0.1.0",
          "command": ["/nix/store/…-hello-python-0.1.0/bin/hello-python", "--config", "${config}"],
          "config": "/nix/store/…-hello-config.json",
          "reload": { "signal": "SIGHUP" },
          "secrets": [],
          "ports": [{ "name": "http", "port": 8000 }],
          "routes": [{ "host": "hello.dev.python-server", "port": "http" }],
          "health": { "port": "http", "path": "/health" }
        }
      ]
    }
  ]
}
```

## Fields

| Field | Type | Rule |
|---|---|---|
| `version` | int | `3` |
| `project`, `environment` | string | `[a-z][a-z0-9-]*`, at most 63 characters |
| `revision` | string | the git commit the file was built from: the flake's `self.rev`, or `self.dirtyRev` (`<sha>-dirty`) for an uncommitted tree, or `unknown` when the flake has neither; non-empty, at most 64 characters |
| `vms` | list | 0–256 entries; empty removes the scope |
| `vms[].id` | string | `a-z 0-9 -`, at most 63 characters, unique in the file; the cluster key is `<id>.<environment>.<project>` |
| `vms[].placement.strategy` | enum | `static` (the only one for now) |
| `vms[].placement.worker` | string | for `static`: a worker id; the control plane rejects ids outside its inventory |
| `vms[].cpus` | int | 1–256 |
| `vms[].memoryMiB` | int | 64–1048576 |
| `vms[].kernel`, `initramfs` | string | store paths of Procurator's base VM image |
| `vms[].cmdline` | string | non-empty, at most 4096 bytes; the worker appends its network settings |
| `vms[].volumes` | list | 0–16 persistent disks `{ serial, sizeMiB, mount }`: serial 1–20 of `A-Z a-z 0-9 _ -`, unique per VM; size 1–16777216; `mount` an absolute path |
| `vms[].services` | list | at least 1 per VM, at most 1024 in the whole file; names unique in the file |
| `services[].name` | string | `[a-z][a-z0-9-]*`; the systemd unit is `<name>.service` |
| `services[].package` | string | store path: the app the service runs |
| `services[].command` | list of strings | argv, non-empty; `command[0]` is inside `package`; the token `${config}` is replaced by the runtime with the service's stable config path |
| `services[].config` | string, optional | store path of the JSON config file written from the service's `settings`; required when `command` holds `${config}` |
| `services[].reload` | `"restart"` or `{ signal }` | what a config change does; default `"restart"`; `signal` is `SIGHUP`, `SIGUSR1` or `SIGUSR2` |
| `services[].secrets` | list | `{ name }`, `[a-z][a-z0-9-]*`, unique per service; the app reads `$CREDENTIALS_DIRECTORY/<name>`. Names only: values never enter the file or the store |
| `services[].ports` | list | `{ name, port }`; names unique per service; port numbers unique per VM |
| `services[].routes` | list | `{ host, port }`; `port` names a port of the service; `host` is `<service>.<environment>.<project>` (written by the Nix lib, checked by the parser) and unique in the file |
| `services[].health` | object, optional | `{ port, path }`; `port` names a port of the service; `path` starts with `/` |
| `services[].metrics` | object, optional | `{ port, path }`: the app's own metrics page (Prometheus text format), same rules as `health` |
| `services[].calls` | list, optional | `{ service, port }`: a service this one calls through its worker's ingress. The called service may run on any worker: a target elsewhere is forwarded to that worker's ingress (`../worker/ingress.md` Across workers). `service` is the called route host `<service>.<environment>.<project>`, any project; `port` names one of its ports. Each (service, port) once. A target in the same file is checked by the parser; any other at publish (`Cluster`), which refuses a target no deployment has. No version bump: files without it stay valid |
| `vms[].tags`, `services[].tags` | list, optional | names of tags the cluster defines (`services.procurator.facts.tags`), each once; an undefined tag is refused at publish |
| `vms[].facts`, `services[].facts` | object, optional | facts for people and the atlas, never for the worker: `owner` (a directory group; checked when the control plane has a directory), `zone`, `protocol`, `auth`, `data` (list of classes), `external` (list of `{ name, host, port }`). Unknown keys and empty texts are refused. Effective facts per service: cluster defaults < tags (VM tags then service tags, in listed order) < VM < service (decision D4a); each keeps its layer |

Unknown fields are rejected everywhere.

A refused file names the first broken rule: path, the VM's id, the value, the rule (a file of the wrong shape: serde's message and the text around the position, `Near`); a repeat names the first copy and where the value must be unique (`deployment/src/model/resolve.rs`, `Invalid`, `Found`). Example: `vms[2].services[0].name (VM "b") is "hello": already used at vms[1].services[0].name (VM "a"); it must be unique in the file`. Service names and route hosts are unique in the file; port numbers in a VM; port, secret names and calls in a service; volume serials in a VM.

## The VM is a base, the services run on it
- Every VM boots **Procurator's base image** (`kernel`, `initramfs`, `cmdline`; `nix/lib/baseImage.nix`): systemd, the log stream (vsock 1024), systemd's D-Bus on vsock 5000, READY=1 to the host on vsock 5001, and CPU/memory hotplug onlining. Its root is in memory; `/nix/store` comes over virtiofs tag `store`.
- `/nix/store` is the **worker's store, shared read-only** into the VM (virtiofs). The worker downloads every path a VM needs (base image, packages, config files) before using it.
- The services are **not in the image**. The worker creates them at run time as systemd units from `services`. That is why a service carries its package, command and config: the file is what runs, and the same service runs unchanged as a systemd unit on a host.
- **Stable config path:** the runtime points `${config}` at a fixed path, which is a link to the current `config` store path. Changing the config swaps the link, and the service then reloads or restarts, so `command` stays the same.
- **Secrets:** systemd credentials set by the worker on the unit (`SetCredential`). They live in memory, readable only by that unit.

## Scope of a publish
- A file is the whole desired state of one scope: `project` + `environment`.
- Publishing replaces that scope's VMs only. Other scopes are untouched, and the cluster's desired state is the union of every scope's current generation.
- `vms: []` removes the scope. It is the only case where an empty list is valid.

## Publishing and generations
1. The client (CI or devtools) runs `nix copy` on the file's closure to the cache.
2. It calls the control plane's publish RPC with the file's **store path**, and nothing else.
3. The control plane:
   - realises the path from the cache;
   - parses it and resolves its `Model`;
   - checks the `Cluster` with the other scopes, and refuses the file only when its own scope does not fit (a VM on a worker outside the inventory, a call no deployment answers); another scope that does not fit does not refuse it;
   - sets the scope's Nix profile `/nix/var/nix/profiles/procurator/<project>/<environment>` to the path, which creates a numbered generation;
   - registers the path as a GC root in the cache;
   - reconciles.

   Publishing the scope's current path again creates no new generation.
- **Generations are per scope.** Their numbers come from the scope's profile. A cluster-wide change counter exists only internally (for watches and SSE).
- **Rollback** switches the profile to an earlier generation, then reconciles.
- **Retention:** the control plane keeps the newest N generations per scope (platform config). It deletes the older profile generations and unregisters their cache roots.
- **Reads:** list the generations, read one generation's file, `diff` two generations, and preview the `Plan` of a store path without publishing it.
- **Requirements:** the control plane host has a Nix store with room for every retained closure (base images included), and read access to the cache.

## The `deployment` crate pipeline
```
file.json ─parse→ Source<'a>   syntax only, borrowed from the file's bytes
          ─resolve→ Model<'a>  the IR: a graph with typed IDs; only constructible by resolving, so valid by construction
Model × scopes + workers ─→ Cluster   union of scopes, cross-scope checks, each worker's hotplug ceilings
                                     a scope that does not fit is held: the plan leaves its VMs as they are, the others carry on
Model::diff(new) ─→ Changes   per entity and field: old → new, with a change class
Cluster::plan(Applied, Status) ─→ Plan   ordered steps per worker, each naming its reason
encode(step) ─→ worker command (Cap'n Proto)
```
- **`Model`:**
  - **Nodes:** scope, VM, service, port, route, secret name.
  - **Edges:** service→VM, route→port, health and metrics→port, service→called host and port (`calls`).
  - Typed IDs: `ScopeId` (`<project>/<environment>`), `VmId` (`<id>.<environment>.<project>`), `ServiceId` (`<vm key>/<name>`). Volumes, secrets, ports and routes are named within their VM or service (serial, name, host).
  - Inside one `Model`, edges are typed indices into its tables.
  - `Source` is internal: the public entry point is `Model::parse`.
  - Diffs, plan steps, observations and atlas nodes all key on these IDs.
- **Change classes:** code (`package`, `command`), config, secrets, meta (`reload`, `routes`, `health`, `metrics`, `ports`, `calls`), facts (`tags`, `facts`: shown in diffs, never a step), size, boot (`kernel`, `initramfs`, `cmdline`, `volumes`), placement, presence (a VM or service added or removed), revision.
- **`Changes` text:** one line per change, `<target>: <field> <old> → <new> [<class>]`, or `<target>: added` / `removed`.
- **`Plan` text:** one line per step, `<worker>: <action> (<reason>)`, e.g. `worker-1: reload hello.dev.python-server/hello with SIGHUP (config changed)`.
- **`Applied`:** the control plane's ledger of what each worker replied as applied: per VM (on a worker) and per service, the stored `Model` whose command was applied. `plan` compares it with the desired `Model` through the same comparison as `diff`.
- **`Status`:** the runtime status from heartbeats: per VM running or failed (absent when not listed), per unit active, inactive or failed. A worker that hasn't reported gets no drift steps.
- **`Plan`:** one value, both shown (devtools `cp plan`, atlas preview) and executed by the control plane.

## Change detection: only what changed is touched
`plan` turns the difference between desired and applied into steps, plus drift from the runtime status. The worker's hotplug ceilings come from its registration.

| Change | VM step | Service step |
|---|---|---|
| nothing | none | none |
| `tags`, `facts` | none | none (the control plane and the atlas only) |
| `routes`, `health`, `metrics`, `ports`, `calls` | none | update in place (ingress, prober), no restart. A `calls` change made through the Nix lib also changes the config file, so it reloads or restarts too |
| `config` with `reload = { signal }` | none | reload (swap the link, send the signal) |
| `config` with `reload = "restart"`, `secrets` | none | restart |
| `package`, `command` | none | restart |
| service added or removed | none | start or stop |
| `cpus`, `memoryMiB` | resize live, growing or shrinking (proven by the feasibility spike, `../research/vm-runtime-spike.md`); replace only past the worker's hotplug ceiling | none |
| `kernel`, `initramfs`, `cmdline`, `volumes` | replace | (services start in the new VM) |
| `placement` changes worker | create on the new worker, then delete on the old one | — |

**Drift and recovery**, from the runtime status:
- a VM applied but absent: create it again;
- a VM failed: replace it (delete, then create);
- a unit applied but inactive, failed or absent: start it;
- a VM reported but neither applied nor desired on that worker (an orphan): delete it.

A failed command leaves the ledger unchanged, so the next plan retries it. Backoff (crash loops, repeated failures) is the reconciler's job, not `plan`'s.

## Who derives what
- **The Nix lib** (`procurator.lib.<system>.deployment`) writes every value: route hosts, the config files from `settings`, and the base image's boot files. Store paths keep their string context, so the file's closure holds everything a worker needs, and `nix copy` of the file carries it to the cache.
- **Consumers** only read the file and never derive anything from it. The one exception is the parser, which checks that each route host matches its derivation.

## Worker commands and `VmSpec` (`commands/schema/common.capnp`)
Workers compute nothing, and they only ever dial out ([../decisions/deployment-pipeline.md](../decisions/deployment-pipeline.md) P2).

**Worker → control plane (`Master`):**
- `register(workerId, capacity, ceilings, subnet, worker :Worker)`: on every connect. Capacity (CPUs, memory), the hotplug ceilings, the VM subnet (bridge, gateway, IP pool, netmask; read by `getTopology`), where other workers reach its ingress (`ingress`, read by `locate`), and the worker's `Worker` capability, which the control plane keeps as the worker's session until it disconnects or registers again.
- `heartbeat(workerId, status, inventoryVersion)`: every `heartbeat_interval` (5 s). The runtime status (VM running/failed; unit active/inactive/failed) and a counter that changes whenever the inventory does. Its reply is liveness both ways: a failed reply makes the worker reconnect and register again.

**Control plane → worker (calls on the registered `Worker` capability, over the worker's connection):**
- **Commands** through one call, `execute(Command)`, where `Command` is a union with one variant per command (one encoder, one reply). Each is self-contained and idempotent, carrying its target state, and names its VM by `Labels`: `createVm(VmSpec)`, `deleteVm(vm)`, `resizeVm(vm, cpus, memoryMiB)`; `startService(vm, Service)`, `restartService(vm, Service)`, `reloadService(vm, service, config, signal)`, `updateService(vm, service, ports, routes, calls, health, metrics)`, `stopService(vm, service)`. The reply is the result: `applied`, `failed(error)` or `busy`. Encoded only by `deployment` (`Step::encode`).
- `inventory()`: each VM's network identity (tap, MAC, IP, bridge), with room for the host's hardware. Pulled after `register` and whenever `inventoryVersion` changes.
- `metrics(since)`: the samples taken after `since`: host, VM, unit accounting, app `/metrics`, health, request counters. Pulled every `metrics_pull_interval_millis` (control plane). The worker samples every `metrics.collect_interval_millis`, scrapes app pages at most every `metrics.app_scrape_interval_millis`, and keeps `metrics.buffer_bytes` of samples, so they survive a disconnect; counters are cumulative. Each sample also carries the worker's events since the one before.
- **Operator calls** (`readLogs`, `pauseVm`, `resumeVm`, and the commands): through the control plane on the registered capability (the console, `pcr-test cp`), or directly on the worker's own `Worker` RPC listener for testing a worker on its own (`pcr-test worker`). The listener has no auth, so it stays on trusted networks.

**The caller keeps track:**
- The control plane moves its applied ledger only on an `applied` reply.
- A call lost with its connection leaves the ledger, and the next plan resends it (harmless, since commands are idempotent).
- It bounds the commands in flight per worker (default 1). `busy` means retry later.

**The worker:** before executing a command, it downloads the store paths it needs. It persists its last applied specs and restores them on boot, before registering and even when the control plane is unreachable. Crashed units are restarted locally by systemd.

`VmSpec`:

```capnp
struct VmSpec(BackendConfig) {
  spec @0 :BackendConfig;        # ch.VmConfig: boot files, cpus (max = boot; the worker raises it to its ceiling), memory, volumes (role "volume", serial, sizeMiB, mount)
  id @1 :Text;                   # the worker's key <vm>.<environment>.<project>, from labels
  routes @2 :List(Route);        # every service's routes, port resolved to its number
  placement @3 :Placement;
  services @4 :List(Service);
  labels @5 :Labels;             # identity, attached to every metric, event and log line
}

enum PlacementStrategy { static @0; }
struct Placement { strategy @0 :PlacementStrategy; worker @1 :Text; }

struct Labels { project @0 :Text; environment @1 :Text; vm @2 :Text; }   # no generation or commit

struct Route { host @0 :Text; service @1 :Text; port @2 :UInt16; }

struct Service {
  name @0 :Text;
  package @1 :Text;
  command @2 :List(Text);        # with the ${config} token
  config @3 :Text;               # store path; empty: none
  reloadSignal @4 :Text;         # empty: restart
  secrets @5 :List(Text);        # names
  ports @6 :List(Port);
  health @7 :Endpoint;           # null: none
  metrics @8 :Endpoint;          # null: none
}
struct Port { name @0 :Text; number @1 :UInt16; }
struct Endpoint { port @0 :UInt16; path @1 :Text; }   # port resolved to its number
```

The control plane resolves `placement` to a worker.

## Labels: identity plus store paths
- **On the worker:** metrics, events and log batches carry the identity (project, environment, VM, service) and the service's store paths (`package`, `config`). Nothing else.
- **On the control plane:** it keeps an index from store paths to the generation that introduced them. With it, the control plane resolves:
  - "introduced in generation N, revision X";
  - the scope's current generation.
- A VM that a publish doesn't change keeps its labels and receives nothing.

## Who uses health and metrics
- **Worker:** probes `http://<vm ip>:<health.port><health.path>` and scrapes `metrics` from the host. The control plane pulls the status, the time to the first pass and the samples with `metrics(since)`.
- **Control plane:** aggregates the pulled samples, keeps the history, and emits `service_healthy` / `service_unhealthy`.
- **External checker (later crate):** probes `https://<route host>.<ingress domain><health.path>` from outside.
