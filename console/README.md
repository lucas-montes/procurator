# Console — cluster view, read-only until login

## What

A small web server and UI that shows the cluster live:

- **Atlas** (`/`): the cluster map. Projects, apps, VMs or service ports as cards, grouped by project, machine, network, owner or zone, with the routes between them; pan, zoom, drag, collapse groups, select a card, link or group to inspect it, and query it (`upstream:web`, `path:internet>web`, `status:failed`, `undeclared`, …).
The atlas is the only page: every path shows it, with no navbar.
- **Live platform traffic:** with the Platform layer on, each call between a worker or the console and the control plane runs a dot along its link (red when it failed); the link shows calls per minute, and its inspector each method's count, last call, latency and failures. Machine cards show the age of their worker's last heartbeat, or `stale`.
- **Logs:** "Logs" in the top bar opens the selection's lines under the map (every source when nothing is selected; a VM's own journal, read from its worker, when a VM or app card is selected), with a level floor, a text filter and pause. Cards also have a Logs tab; the console card lists each log source's health.

The log model (`/api/model`, `/api/logs`) is built **only by reading the logs each service already writes**; VM journals are read from the worker through the control plane. The map (`/api/atlas`) is read from the control plane's `Master` RPC. Without login the console performs no actions.

## How

Services log JSON lines through plain `tracing` macros, following [`context/specs/log-events.md`](../context/specs/log-events.md):

- **Message lines:** one per RPC, heartbeat or Cloud Hypervisor call.
- **State lines:** written periodically, desired state from the control plane and observed state with metrics from each worker.
- **Change lines and plain logs.**

The console follows each service's logs from one of three sources, configured per service:

| `kind` | When | Fields |
|---|---|---|
| `file` | Manual runs: the service logs to a file (the `log.file.path` key of its config) | `path` |
| `journal_gateway` | systemd deployments: `systemd-journal-gatewayd` on each host | `url`, `unit` |
| `journal_local` | A systemd service on the console's own host | `unit` |

At startup each source reads back its last `bootstrap_entries` lines to rebuild the current state. The console keeps each source's last 1000 log lines and 300 call lines in memory, so a page that opens starts with them; nothing is stored on disk.

## Configuration

One TOML file, passed as the first argument. Every key is required, except `[access]`. The NixOS module writes the same format.

```toml
http_addr = "127.0.0.1:8095"     # the web UI; plain HTTP: loopback, or TLS in front
bootstrap_entries = 2000         # lines read back per source at startup
stale_after_millis = 15000       # a worker silent this long is unhealthy

[[sources]]
name = "cp"                      # a unique label
service = "control_plane"        # who writes the lines: control_plane or worker:<id>
kind = "file"
path = "/tmp/pcr/cp.log"

[[sources]]
name = "worker-1"
service = "worker:worker-1"
kind = "journal_gateway"
url = "http://10.0.0.11:19531"
unit = "procurator-worker.service"

[atlas]
master_addr = "127.0.0.1:7001"   # optional: the control plane; without it the map stays empty
refresh_millis = 5000            # how often it is read

# Optional. Without it the console is read-only and anonymous.
[access]
db = "/var/lib/procurator-console/console.db"  # tokens, sessions, audit log, views
session_hours = 12
command_groups = ["platform"]    # directory groups allowed to run commands
secure_cookie = false            # true once served over HTTPS
views = []                       # shared views: { name, settings = "<JSON>" }
```

Login tokens: `console <config.toml> token <user> [label]` prints one once (the
store keeps only its SHA-256). The user must be in the control plane's
directory. On NixOS, `procurator-console-token <user>` as root.

## Run it by hand

The whole local loop (monolith, workers, console, a push that deploys) is in [hello-python's "The whole loop on your machine"](../examples/hello-python/README.md#the-whole-loop-on-your-machine). The console alone:

```nu
nix develop -c cargo run -p console -- dev/console-qemu.toml    # then open http://127.0.0.1:8095
```

`service` tells the console who wrote the lines, so it can resolve the `self` endpoint: `control_plane` or `worker:<id>`.

## NixOS

```nix
# On the remote hosts being watched (unauthenticated: trusted network only):
services.journald.gateway.enable = true;
networking.firewall.allowedTCPPorts = [ 19531 ];

# On the console host:
services.procurator.console = {
  enable = true;
  settings.sources = [
    { name = "cp"; service = "control_plane"; kind = "journal_local"; unit = "procurator-control-plane.service"; }
    { name = "worker-2"; service = "worker:worker-2"; kind = "journal_gateway"; url = "http://10.0.0.12:19531"; unit = "procurator-worker.service"; }
  ];
  access.enable = true;                         # login, audit log, saved views
  settings.access.command_groups = [ "platform" ];
};
```

## HTTP surface

| Route | Content |
|---|---|
| `/` (and any other path) | The atlas: the cluster map (`assets/atlas/`, dark theme) |
| `/assets/atlas/<file>` | The atlas page's ES modules and stylesheet |
| `GET /api/model` | Current snapshot (JSON) |
| `GET /api/logs` | Each source's kept call and log lines (JSON array), for a page that opens |
| `GET /api/logs/vm?target=vm:<key>&service=&after=` | A page of a VM's journal from its worker: `{entries, next, dropped}`; pass `next` as `after` to follow. A read: anyone without `[access]`, logged-in users with it |
| `GET /api/atlas` | The map's snapshot (JSON): scopes, cards, links with hops and ingress counters, groups, drift, directory, history (`src/atlas/model.rs`) |
| `GET /api/stream` | SSE: `state` (snapshot on change), `message`, `log`, `atlas` (map changes: cards and links added or changed, removed ids, the rest when it changed), `lagged` |
| `POST /api/login`, `POST /api/logout` | Exchange a token for a session cookie; end it. Changing requests need `X-Procurator: 1` |
| `GET /api/me` | `{login, user, groups, commands}` |
| `GET /api/audit?limit=` | The audit log, newest first (logged in) |
| `POST /api/commands/<name>` | A command `{target, parameters}` (catalogue: `src/operate/catalogue.rs`, `context/specs/console-atlas.md` "Commands by target"): runs through the control plane; audited whether allowed, denied, refused or failed |
| `GET /api/views`, `POST /api/views`, `DELETE /api/views/<id>` | Shared views (config) and the user's; save `{name, share: me|team|everyone, settings}`; delete one's own |

There is one stream per page because browsers allow only six HTTP/1.1 connections per host.

## Status

Not done yet:

- **Commands are a fixed catalogue:** no firmware update, reboot, deploy or credential rotation yet. Cordon lives in the control plane's memory (a restart forgets it); drain cannot move VMs placed statically. Its settings and pins are kept per browser (localStorage); views are saved in the console store.
- **No TLS.** Login cookies are sent in clear over plain HTTP: put TLS in front and set `secure_cookie`. journal-gatewayd has no authentication.
- **Deployment units are not published yet.** VMs are grouped by a `unit` field only if their logs carry one, so everything is "ungrouped" for now.
- **Inside the VMs, only their journal** (through the worker); no unit states yet.
- **Cloud Hypervisor calls are logged with the worker's internal VM id** (`vmm:<id>`). The map draws them on the machine's VMM anchor, but the VM page doesn't list them.
