# Deployment file, schema 3

The `procuratorDeployment` flake output: a derivation whose output is one JSON file describing the whole desired state of a project in one environment. The CI deploys it, and devtools `cp publish` publishes the same file. Parsing, validation, change detection and the encoding to `VmSpec` live in the `deployment` crate. Decision: [../decisions/deployment-schema-v3.md](../decisions/deployment-schema-v3.md). Plan: [../plans/deployment-schema-v3.md](../plans/deployment-schema-v3.md).

Only version 3 is accepted. Versions 1 and 2 were removed with no compatibility.

## Example

```json
{
  "version": 3,
  "project": "python-server",
  "environment": "dev",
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
| `vms` | list | 0–256 entries; empty removes the scope |
| `vms[].id` | string | `a-z 0-9 -`, at most 63 characters, unique in the file; the cluster key is `<id>.<environment>.<project>` |
| `vms[].placement.strategy` | enum | `static` (the only one for now) |
| `vms[].placement.worker` | string | for `static`: a worker id; the control plane rejects ids outside its inventory |
| `vms[].cpus` | int | 1–256 |
| `vms[].memoryMiB` | int | 64–1048576 |
| `vms[].kernel`, `initramfs` | string | store paths of Procurator's base VM image |
| `vms[].cmdline` | string | non-empty, at most 4096 bytes; the worker appends its network settings |
| `vms[].volumes` | list | 0–16 persistent disks `{ serial, sizeMiB, mount }`: serial 1–20 of `A-Z a-z 0-9 _ -`, unique per VM; size 1–16777216; `mount` an absolute path |
| `vms[].services` | list | 1–1024 in the file; names unique in the file |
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

Unknown fields are rejected everywhere.

## The VM is a base, the services run on it
- Every VM boots **Procurator's base image** (`kernel`, `initramfs`, `cmdline`): systemd, the log stream, systemd's remote control on vsock, and CPU/memory hotplug onlining. Its root is in memory.
- `/nix/store` is the **worker's store, shared read-only** into the VM (virtiofs). The worker downloads every path a VM needs (base image, packages, config files) before using it.
- The services are **not in the image**. The worker creates them at run time as systemd units from `services`. That is why a service carries its package, command and config: the file is what runs, and the same service runs unchanged as a systemd unit on a host.
- **Stable config path:** the runtime points `${config}` at a fixed path, which is a link to the current `config` store path. Changing the config swaps the link, and the service then reloads or restarts, so `command` stays the same.
- **Secrets:** systemd credentials set by the worker on the unit (`SetCredential`). They live in memory, readable only by that unit.

## Scope of a publish
- A file is the whole desired state of one scope: `project` + `environment`.
- Publishing replaces that scope's VMs only. Other scopes are untouched, and the cluster generation's desired state is the union of every scope.
- `vms: []` removes the scope. It is the only case where an empty list is valid.

## Change detection: only what changed is touched
`deployment::diff(old, new)` is a pure function that returns one action per VM and per service:

| Change | VM action | Service action |
|---|---|---|
| nothing | none | none |
| `routes`, `health`, `metrics`, `ports` | none | update in place (ingress, prober), no restart |
| `config` with `reload = { signal }` | none | reload (swap the link, send the signal) |
| `config` with `reload = "restart"`, `secrets` | none | restart |
| `package`, `command` | none | restart |
| service added or removed | none | start or stop |
| `cpus`, `memoryMiB` | resize live, growing or shrinking (proven in T02); replace only past the worker's hotplug ceiling | none |
| `kernel`, `initramfs`, `cmdline`, `volumes` | replace | (services start in the new VM) |
| `placement` changes worker | replace on the new worker | — |

## Who derives what
- **The Nix lib** (`procurator.lib.<system>.deployment`) writes every value: route hosts, the config files from `settings`, and the base image's boot files. Store paths keep their string context, so the file's closure holds everything a worker needs, and `nix copy` of the file carries it to the cache.
- **Consumers** only read the file and never derive anything from it. The one exception is the parser, which checks that each route host matches its derivation.

## Mapping to `VmSpec` (`commands/schema/common.capnp`)

```capnp
struct VmSpec(BackendConfig) {
  spec @0 :BackendConfig;        # boot files, cpus, memory, volumes
  id @1 :Text;                   # cluster key <id>.<environment>.<project>
  placement @2 :Placement;       # replaces targetWorker
  routes @3 :List(Route);        # every service's routes, port resolved to its number
  services @4 :List(Service);
  labels @5 :Labels;             # attached to every metric, event and log line
}

enum PlacementStrategy { static @0; }
struct Placement { strategy @0 :PlacementStrategy; worker @1 :Text; }

struct Labels { project @0 :Text; environment @1 :Text; vm @2 :Text; generation @3 :UInt64; commit @4 :Text; }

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

The control plane resolves `placement` to a worker. The worker runs `deployment::diff` between what it runs and the new spec.

## Who uses health and metrics
- **Worker:** probes `http://<vm ip>:<health.port><health.path>` and scrapes `metrics` from the host. It reports the status, the time to the first pass and the samples in its heartbeat.
- **Control plane:** aggregates the heartbeats, keeps the history, and emits `service_healthy` / `service_unhealthy`.
- **External checker (later crate):** probes `https://<route host>.<ingress domain><health.path>` from outside.
