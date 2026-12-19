# System model: from a local Nix file to running VMs

Status: design agreed 2026-11-23. **Its implementation was deleted on 2026-12-04**: `mkVm`, `mkSystem`, release formats 1 and 2, the QEMU dev workers, the dev cluster, the Nix tests, and `plans/system-model.md`. This spec stays as design input for the later project-infra plan. Read every path to `nix/lib/*` (other than `nix/lib/vm/`), `nix/tests/*`, `dev/` and `examples/{hello-python,shop}` below as describing removed code. Current work: `../plans/platform-local.md`. The worked example in `system-model-example/` is design material only.

## Problem

A user can describe one VM (`libs.<system>.mkVm`) and list VMs pinned to
workers (`libs.<system>.deployment` → `procuratorDeployment`). There is no way
to describe **a system**: the user's apps, the ready-made services they need
(databases, queues), how they connect, and how they are spread over VMs and
workers. autonix detects some of this (`procurator.services` in its
generated flake) but nothing reads it.

## Goals, by priority

1. A schema to describe the architecture of all services so they can be
   deployed.
2. A Nix library that builds the VM artifacts from that schema and runs a
   repo's code inside the VM.
3. A clear path from a local Nix file to a deployment, and a clear contract
   for what the control plane reads and how it interprets it.
4. Manual testing: a quick local run, several VMs simulating servers, and
   dogfooding on our own workers.

## How it works today

```
flake output procuratorDeployment: a schema 3 file (deployment-schema.md);
  built by lib.<system>.deployment (services from lib.<system>.service)
→ CI: a passing run on deploy.branch builds it (so every VM; pushed to the
  cache) and validates it with the deployment crate
  (ci_service/src/domain/deploy.rs); it keeps only {path, project,
  environment, revision}, and any other format fails the run
→ monolith: ControlPlaneDeploy (src/deploy.rs) → Publisher.publish(path)
  (control_plane/src/embedded.rs)
→ control plane: realise from the cache, validate against every other
  scope, set the scope's profile (next generation), install it in the node
  (control_plane/src/deployments/, ../control-plane/node-state.md);
  placement = static { worker }
→ the reconciler calls each planned step on the worker's session
  (control_plane/src/reconcile/); the worker's executor applies it
  (worker/src/executor.rs); `pcr-test worker apply` sends a worker the
  createVm commands of a deployment file by hand
```

The control plane knows VMs pinned to workers with their services, routes,
declared calls, volumes and secret names; generations survive restarts (Nix
profiles) and so does the ledger. It knows no DNS, and no ready-made services
(databases, queues) beyond what a deployment file declares.

### Monolith readiness (2026-11-23)

The `procurator` binary runs CI + repohub + cache + the embedded control
plane, and `services.procurator.monolith` exists. For a manual run:

- the monolith has never been booted (plan ci-service T13);
- there is no local config bundle or dev command, only per-service
  `example.toml` files;
- the worker runs separately (root, KVM, `br0`), and no module points the
  worker at the cache as a substituter (ci-service T14);
- the only way to deploy is git push → CI;
- the control plane forgets everything on restart;

## Decisions

| Topic | Decision |
|---|---|
| Vocabulary | C4 / Structurizr: `model` (people, external systems, the system, containers, components, relationships) and `deployment.<environment>.nodes` (a node = one VM holding container instances). |
| Control plane contract | Nix compiles the model and the deployment into a **release** JSON. The control plane never reads Nix or the model: it places the release's VMs on workers by constraints (labels, resources) and hands workers what they need. |
| Who writes what | The user writes `procurator/system.nix` (the model and VM specs). Later, autonix fills a separate generated module (`.procurator/detected.nix`, low-priority defaults, always safe to regenerate). |
| Topology | Configurable: containers can share a node or each get their own. |
| Discovery | DNS names `<container>.<env>.<system>.internal`; env vars filled from relationships. |
| Scope | Many repos and many workers eventually; the schema never assumes one worker. |
| In the schema now | Relationships, resources and placement, volumes, secrets by name, public endpoints, health, environments. Runtime support comes step by step. |
| Running repo code | An app is a Nix package (`package`) or the repo source plus a command and runtime packages (`src`, `command`, `packages`), because per-language packaging comes later. |
| CI | Runs the flake's checks (tests, lint); the schema adds a check that fails on invalid declarations. |
| VM layer | Our `mkVm` (no microvm.nix); it gains a store image, volumes, a writable store overlay and generated hypervisor arguments (see below). |
| Not now | Replicas, jobs (migrations, cron). |

### Agreed for later (from the 2026-11-22 brainstorm)

- **Secrets:** the contract is fixed now (the app reads
  `/run/secrets/<name>`, with `<NAME>_FILE` set). Delivery goes behind a
  provider port; the first provider is a values file on the worker,
  delivered on a read-only secrets disk.
- **Volumes:** declared on the container. The worker keeps the disk across
  redeploys, and a VM with volumes stays on its worker.
- **Rollout:** Nix generations. The VM fetches the new closure, runs
  `switch-to-configuration`, checks health, and rolls back to the previous
  generation on failure. A new VM only when the kernel or initrd changes.
- **Promotion:** CI passes → an ephemeral environment per commit → the
  user's tests (any tool, writing a metrics JSON) → thresholds on runner
  metrics, VM resources and the app's Prometheus `/metrics` → prod. Rules
  for automatic deploys are data in `procurator.nix`.

## Prior art and what we take

| Project | What we take |
|---|---|
| Structurizr DSL | The C4 model as code: one model, many deployment environments, relationships with technology/description, `deploymentNode → containerInstance`. |
| Disnix | Separate what / on what / where; a dependency's connection details are injected into the service that uses it. |
| kubenix / nixidy | A typed `lib.evalModules` schema rendered to plain JSON that a runtime applies without Nix. |
| microvm.nix | Ideas for our `mkVm`, not the dependency (see below). |
| NixOps / Colmena / deploy-rs | Generations, magic rollback, tags for placement. |
| services-flake / devenv | A catalogue of ready-made services (postgres, redis) as modules. |
| Render / Fly / Railway | Env vars that reference other services (`fromService`). |
| nix-topology | Diagrams generated from real configs. |
| Nomad / Kubernetes | Vocabulary for resources, health probes, volume claims and constraints. |

## mkVm vs microvm.nix, and what we copy

| | Our `mkVm` (`nix/lib/mkVm.nix` + worker) | microvm.nix |
|---|---|---|
| Store | The whole system in an ext4 raw image (`make-disk-image`); the worker copies all of it per VM (4.3 GB for the example). | `storeOnDisk`: a read-only erofs/squashfs store image, or the host store over virtiofs; nothing copied. |
| Writable state | The copied root disk. | Declared `volumes` (`image`, `size`, `autoCreate`, `mountPoint`, `label`, `fsType`); `writableStoreOverlay` lets the VM build and switch generations. |
| Networking | One tap from the worker; the address comes from `procurator.ip/gw/pfx` on the cmdline (`nix/lib/vm/base.nix`). | `interfaces` (tap, macvtap, bridge, user), MAC, vhost, offload; the address is the guest's job (networkd). |
| Guest channels | None. | vsock (`vsock.cid`, SSH over vsock), `credentialFiles` (systemd credentials, for secrets), shares (virtiofs/9p). |
| Hypervisors | cloud-hypervisor. | qemu, cloud-hypervisor, firecracker, crosvm, kvmtool, stratovirt, alioth, vfkit. |
| Running VMs | Our worker: CH API socket, IP pool, tap, serial log, pull from the control plane. | A generated runner shell script per VM and a host module (`microvm.vms`, systemd units). No scheduler, no multi-host orchestration. |
| Maintenance | Ours, small. | Community-maintained, tuned for fast boot; an external flake input. |

Decision (2026-11-25): `mkVm` stays the VM layer. No microvm.nix input and
no spike; we only need a way to generate the VM artifacts, and we copy its
ideas:

| Idea | Where |
|---|---|
| Read-only erofs store image (`storeOnDisk`), shared by every VM of a system, mounted at `/nix/.ro-store` (hello-python: 365 MiB lz4hc vs a 1.3 GiB root disk, apparent size) | plan T01 (done), compression and a small closure T16, kernel modules and disk padding T17, worker side T10 |
| Declared volumes, option names after microvm.nix (`mountPoint`, `sizeMiB`, `fsType`), found by virtio serial = name (a blank disk has no label), formatted on first boot | plan T01 (done), worker side T10 |
| Writable store overlay (`writableStoreOverlay`), for generation switches and the CI builder VM; upper on tmpfs for now | plan T01 (done) |
| Hypervisor arguments generated from the config (`declaredRunner`): `vm.hypervisor` / `hypervisor.json`, `vm.runner` | plan T02 (done) |
| vsock host ↔ guest channel; `credentialFiles` → systemd credentials for `/run/secrets/<name>`; virtiofs shares for a dev loop; interface declarations; its guest boot tuning as a checklist for `vm/base.nix` | backlog |

Not copied: its runner scripts and host module (`microvm.vms`), which our
worker replaces, and support for other hypervisors.

## Design: three layers, two files

```
procurator/system.nix   (user; autonix later fills .procurator/detected.nix)
  model       C4: system, people, external systems, containers
              (app = package | src + command + packages; service = a
              catalogue name), components, relationships
  deployment  per environment: nodes (= VMs), overrides
        │  mkSystem: lib.evalModules + assertions, once per environment
        ▼
NixOS module per node (containers → systemd units / services.*,
relationships → env vars and /etc/hosts)
        │  mkVm (store image, volumes, resources, hypervisor spec)
        ▼
procuratorRelease.<env>: release JSON, the only thing the control plane reads
```

## Schema (v1)

Worked example of the decisions below: [`system-model-example/`](system-model-example/) (a repo's `flake.nix` and `procurator/` directory).

Status: **first draft, being redone with the user (2026-11-25).** Decided so
far, which the draft below does not yet reflect:

- A repo keeps its system in a directory (`procurator/`, any number of
  files, a `default.nix` importing them) passed to `mkSystem` from the
  repo's `flake.nix`.
- Users write our own shapes (`containers.<name>.app` / `.service`), with
  NixOS as the escape hatch. C4 is inspiration for names and decoupling,
  not a format to match.
- Ready-made services are any NixOS `services.<name>` module, configured
  with that module's own options; we add port and volume wiring.
- Wiring between containers uses Nix references
  (`config.containers.db.host`, `.ports.<port>`), no generated env vars:
  the user names every variable.
- References hold names, never IPs (see Networking).
- **Goal: local, staging and prod as close as possible; one file for all.**
- **Base: the `pcr stack` format** (`services.<name>` with `cmd`, `src`,
  `dependsOn`, `oneShot`, `restart`, `healthcheck`; `cli/pcr/stack/config.rs`),
  turned into a typed module (`lib.evalModules`) that still emits the JSON
  `pcr stack` reads. Added: `packages` (on `PATH` locally and in VMs, also
  for healthcheck tools) and `env`, identical in every environment.
- **Ports are named; unspecified numbers are assigned by Nix**,
  deterministically (a fixed range, stable order), so references know them
  and they are the same everywhere. `pcr stack up` fails clearly if one is
  taken on the host.
- **Hosts are always names**, locally too (`db.local.shop.internal`);
  `pcr stack up` maps local names to `127.0.0.1` (local DNS or `/etc/hosts`).
- **Local run, two modes:** `pcr stack up` runs apps as host processes (fast
  edit loop, watch); `pcr stack up --vm` boots the same VMs as prod via
  `vm.runner`. Ready-made services (postgres…) always run as VMs, so they
  are set up identically everywhere.
- The first use case is whatever the user's file declares; the schema must
  not assume an app shape.
- **What runs, three levels:** `cmd` alone (a regular command), `package`
  alone (its main program, `lib.getExe`), or `package` + `cmd` (the
  package's `bin/` on `PATH`). All accepted in every environment.
- **Ready-made services:** `use = "postgresql"; version = "16";` — we find
  the package (`pkgs.postgresql_16`); `config` passes the NixOS module's
  other options (`services.postgresql.*`).
- **One definition, no per-environment sections.** The only local
  difference is the dev loop: `services.<name>.dev.watch = [ paths ]`
  restarts the service on change in `pcr stack up` (process mode only).
  VM mode boots exactly what prod runs (VM-mode hot reload via virtiofs:
  backlog). Locally, the runner may scale VM resources down to fit the
  machine; nothing else differs.
- **Named VMs:** `vms.<name> = { services = [ … ]; cpus; memoryMiB; … }`,
  declared once, identical in every environment. A VM also takes
  `labels`/`worker` (placement) and every `mkVm` option (`storeImage`,
  `files`, `dnsFilter`, NixOS modules…). A service no VM lists raises a
  warning and is not deployed.
- **Volumes on the service, path always given:**
  `services.<name>.volumes.<vol> = { path; sizeMiB; }`. The service reads
  the path through a reference (`config.services.api.volumes.uploads.path`,
  e.g. into an env var); ready-made services are pointed at their volume
  automatically. VMs get the disks of their services; in process mode the
  path is mapped under `.procurator/state/<service>/<vol>`.
- **Connections = `dependsOn`:** `services.api.dependsOn = [ "db" ]` both
  orders startup (api waits for db) and allows api → db on all of db's
  ports through the firewall. No separate connection list.
- **Secrets:** `services.<name>.secrets.<secret> = { }` — the value is
  never in Nix; the service reads a file whose path it gets by reference
  (`config.services.api.secrets.stripe-key.path`, e.g. into
  `STRIPE_KEY_FILE`). Locally from a git-ignored file; deployed, delivered
  by the worker (later).
- Ready-made services' NixOS options stay in a field named `config`
  (`services.db.config.ensureDatabases = …`).
- **Public access (open):** through the worker's existing TLS proxy
  (`worker/src/proxy/`), which today routes `<vm_id>.<base_domain>` to a
  hard-coded port 4096 behind a JWT gate; it needs subdomain → declared
  port routing, a public/private choice, and wildcard DNS.
- Single-service fields agreed: `cmd`, `package`, `src`, `packages`, `env`,
  `ports.<name>` (number optional), `dependsOn`, `restart`, `oneShot`,
  `healthcheck`, read-only `host`.
- Database `trust` auth (below) assumed a network private to the system;
  with declared-connections-only isolation it holds only for connections
  the schema declares.

### Entry point

```nix
# repo flake.nix
let sys = procurator.libs.${system}.mkSystem {
      modules = [ ./procurator/system.nix ];
    };
in {
  procuratorSystem = sys;                     # model, environments, releases
  procuratorRelease = sys.releases;           # { <env> = release JSON file; }
  checks.${system}.procurator-system = sys.check;
}
```

`mkSystem { modules; }` evaluates the modules with `lib.evalModules`
(module args: `pkgs`, `lib`, `environment` = the environment being
evaluated, `null` in the base evaluation). Each environment is evaluated
again with its `deployment.<env>.overrides` module added, so an override is
an ordinary module setting (`lib.mkForce` where needed). It returns:

| Attribute | What |
|---|---|
| `model` | The C4 model as plain data (JSON-able): input for diagrams and the console. |
| `environments.<env>.nodes.<node>` | The `mkVm` result of each node (`nixos`, `boot`, `hypervisor`, `runner`, `artifacts`). |
| `releases.<env>` | The release JSON file (format 2). Building it builds every VM of the environment. |
| `check` | A derivation that evaluates every environment; it fails with all assertion messages. |

Names: the system, containers, people, external systems, environments and
nodes are DNS labels (`[a-z0-9-]`, starting with a letter, ≤ 63 characters).

### `model.system`

| Option | Type | Default | Meaning |
|---|---|---|---|
| `name` | DNS label | required | The system's name; part of VM ids and DNS names. |
| `description` | str | `""` | C4 description. |

### `model.people.<name>` and `model.external.<name>`

| Option | Type | Default | Meaning |
|---|---|---|---|
| `description` | str | `""` | C4 description. |
| `host` (external only) | null or str | `null` | Hostname the system reaches; filled into `<NAME>_HOST` for containers with a relationship to it (later: the egress allow-list). |

People are only for the model and diagrams; they produce nothing at runtime.

### `model.containers.<name>`

A container is a running process: an app built from the repo, or a
ready-made service from the catalogue. Exactly one of `app` and `service`
is set.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `description`, `technology` | str | `""` | C4 metadata. |
| `app` | null or submodule | `null` | See below. |
| `service` | null or submodule | `null` | See below. |
| `ports.<portName>` | port (1–65535) | `{}` (services: their catalogue port) | Ports the container listens on, by name. |
| `env.<VAR>` | str | `{}` | Environment variables. |
| `secrets` | list of names | `[]` | Contract: the app reads `/run/secrets/<name>`, and `<NAME>_FILE` points there. Delivery is backlog. |
| `volumes.<volName>` | `{ mountPoint; sizeMiB; fsType ? "ext4"; }` | `{}` | Persistent data; becomes `procurator.vm.volumes."<container>-<volName>"` on its node (≤ 20 characters). |
| `health` | null or `{ port; path ? null; }` | `null` | `port` is a port name; with `path` an HTTP GET expecting 2xx, without it a TCP connect. |
| `endpoint` | null or `{ port; subdomain; }` | `null` | Public HTTP entry through the worker proxy (`<subdomain>.<base domain>`). |
| `components.<name>` | `{ description; technology; }` | `{}` | C4 level 3, model only. |
| `nixos` | NixOS module | `{}` | Escape hatch: extra NixOS config merged into the node that runs this container. |

**`app`**

| Option | Type | Default | Meaning |
|---|---|---|---|
| `package` | null or package | `null` | A built package; its `bin/` is on `PATH`. |
| `src` | null or path | `null` | Repo code run as is: copied to the store, used as the working directory. |
| `command` | str | required | Run with `bash -c` (e.g. `python -m shop.api`, `api serve`). |
| `packages` | list of packages | `[]` | Runtime tools on `PATH` (interpreters, CLIs). |

Exactly one of `package` and `src`.

**`service`**

| Option | Type | Default | Meaning |
|---|---|---|---|
| `name` | enum `postgresql`, `redis` | required | The catalogue entry. |
| `version` | null or str | `null` | e.g. `"16"` → `pkgs.postgresql_16`; `null` = the catalogue default. |
| `settings` | attrs | `{}` | Passed to the NixOS service's settings (`services.postgresql.settings`, `services.redis.servers."".settings`). |

Catalogue ports: `postgresql.ports.postgres = 5432`, `redis.ports.redis = 6379`.

### `model.relationships`

A list of `{ from; to; description ? ""; technology ? ""; port ? null; }`.
`from` and `to` name a person, an external system or a container. `port`
names a port of `to` when `to` is a container; it may be left out when `to`
has exactly one port.

### `deployment.<env>`

| Option | Type | Default | Meaning |
|---|---|---|---|
| `nodes.<node>.containers` | list of container names | required | What runs in this VM. |
| `nodes.<node>.cpus`, `.memoryMiB` | positive int | `1`, `1024` | `procurator.vm.cpus/memoryMiB`. |
| `nodes.<node>.labels` | list of str | `[]` | Placement: the worker must have all of them. |
| `nodes.<node>.worker` | null or str | `null` | Pins the VM to a worker (overrides labels). |
| `nodes.<node>.nixos` | NixOS module | `{}` | Extra NixOS config for this VM. |
| `overrides` | module | `{}` | Applied on top of the whole system when evaluating this environment. |

### Assertions (the `check` and every release fail on these)

- A relationship end is not a person, external system or container.
- A relationship `port` is not a port of `to`, or it is omitted and `to`
  has zero or several ports.
- A container is on no node, or on several nodes, of an environment.
- A node lists a container that does not exist.
- A container sets both or neither of `app` and `service`; an app sets both
  or neither of `package` and `src`.
- Two containers on one node use the same port number.
- `health.port` or `endpoint.port` is not a port of the container.
- A name is not a DNS label; a volume name `<container>-<volName>` is over
  20 characters; two endpoints in one environment share a subdomain.

Unknown catalogue services fail as a type error (the enum).

### Container → NixOS (per node)

| From | To |
|---|---|
| app | `systemd.services."app-<name>"`: `bash -c <command>`, `PATH` = `package/bin` + `packages`, working directory `src` (or the state dir), `DynamicUser`, `StateDirectory = <name>`, `Restart = always`, env from `env`, relationships and secrets. |
| service `postgresql` | `services.postgresql` (package by version, `port`, listening on all addresses); for each relationship from a container `c`: database `c` and role `c` owning it (`ensureDatabases`, `ensureUsers`). |
| service `redis` | `services.redis.servers.""` (`port`, `bind = null`). |
| ports | opened in the node's firewall. |
| volumes | `procurator.vm.volumes."<container>-<volName>"`; services' data dirs (`/var/lib/postgresql`, `/var/lib/redis`) are the usual mount points. |
| secrets | `<NAME>_FILE=/run/secrets/<name>` in the unit's environment. |
| health | nothing in the guest; carried in the release for the worker (later: rollout gate). |
| `nixos` (container and node) | merged as is. |

Relationships give the `from` container, for a container `to` (names
upper-cased, `-` → `_`): `<TO>_HOST` = `<to>.<env>.<system>.internal`,
`<TO>_PORT`, and for `postgresql` also `<TO>_URL` =
`postgresql://<from>@<host>:<port>/<from>`. For an external system with a
`host`: `<TO>_HOST`. Every node's `/etc/hosts` maps the names of its own
containers to `127.0.0.1`, so same-node relationships work with no DNS.

Database authentication in v1 (decided 2026-11-25): `trust` for the system's own roles. It is
safe only while the VM network is private to the system; password
authentication arrives with secrets delivery (backlog).

### Release format 2

`releases.<env>` is a JSON file:

```nix
{ version = 2;
  system = "shop";
  environment = "prod";
  vms = [
    { id = "shop-prod-app";                # <system>-<env>-<node>, a DNS label
      node = "app";
      hypervisor = { kernel; initramfs; cmdline; cpus; memoryMiB;
                     disks = [ { role = "store"; source; readonly = true; imageType = "raw"; }
                               { role = "volume"; name; serial; sizeMiB; fsType; readonly = false; imageType = "raw"; } ]; };
      placement = { worker = null; labels = [ "ssd" ]; };
      names = [ "api.prod.shop.internal" ];       # its containers' DNS names
      secrets = [ "stripe-key" ];
      endpoints = [ { container = "api"; port = 8080; subdomain = "shop"; } ];
      health = [ { container = "api"; port = 8080; path = "/health"; } ];
    } ];
  edges = [ { from = "api"; to = "db"; port = 5432; fromVm = "shop-prod-app"; toVm = "shop-prod-data"; } ];
}
```

- `hypervisor` is `vm.hypervisor` from `mkVm` (plan T02); format 2 VMs always
  boot from the store image. The worker adds the tap and
  `procurator.ip/gw/pfx`.
- `edges` lists container-to-container relationships only, with numbers, for
  the firewall and DNS later.
- The CI adds the commit when it hands the release to the control plane; the
  file itself does not depend on it.
- Which environment the CI deploys: `deploy.environment` in
  `procurator.nix`, default `"prod"` (plan T07).

`procuratorRelease.<env>` replaces `procuratorDeployment`; format 1 stays
accepted while the transition lasts.

### Example (the shop)

```nix
# procurator/system.nix
{ pkgs, lib, ... }: {
  model = {
    system = { name = "shop"; description = "Online shop"; };
    people.customer.description = "Buys things";
    external.stripe = { description = "Payments"; host = "api.stripe.com"; };
    containers = {
      api = {
        app = {
          src = ../.;
          command = "python -m shop.api";
          packages = [ (pkgs.python3.withPackages (p: [ p.psycopg ])) ];
        };
        ports.http = 8080;
        env.LOG_LEVEL = "info";
        secrets = [ "stripe-key" ];
        health = { port = "http"; path = "/health"; };
        endpoint = { port = "http"; subdomain = "shop"; };
        components.checkout.description = "Checkout flow";
      };
      db = {
        service = { name = "postgresql"; version = "16"; };
        volumes.data = { mountPoint = "/var/lib/postgresql"; sizeMiB = 20480; };
      };
    };
    relationships = [
      { from = "customer"; to = "api"; description = "Shops"; technology = "HTTPS"; }
      { from = "api"; to = "db"; technology = "SQL"; }          # port: db has one
      { from = "api"; to = "stripe"; technology = "HTTPS"; }
    ];
  };
  deployment.prod.nodes = {
    app  = { containers = [ "api" ]; cpus = 2; memoryMiB = 1024; };
    data = { containers = [ "db" ]; labels = [ "ssd" ]; };
  };
  deployment.preview = {
    nodes.all.containers = [ "api" "db" ];
    overrides.model.containers.db.volumes.data.sizeMiB = lib.mkForce 1024;
  };
}
```

In `prod`, `api` gets `DB_HOST=db.prod.shop.internal`, `DB_PORT=5432`,
`DB_URL=postgresql://api@db.prod.shop.internal:5432/api`, `STRIPE_HOST`,
`STRIPE_KEY_FILE=/run/secrets/stripe-key`. In `preview` both run in one VM
and `db.preview.shop.internal` resolves to `127.0.0.1`.

### Open in this proposal

- **Names across VMs.** `/etc/hosts` covers same-node relationships only.
  Across nodes, `db.prod.shop.internal` needs DNS from the release (backlog
  "DNS per system"); until then a multi-node environment builds and deploys
  but its cross-node relationships do not resolve.

## Prototype findings (2026-11-28)

An experimental `mkSystem` (`nix/lib/system/`, `libs.<system>.mkSystem`)
implements the decisions above well enough to run
`examples/shop/` (Python API + worker + one-shot migration, postgres 16,
redis) with every service in one VM (`vms.all`), booted with the generated
runner, no network.

Worked as designed: references between files (`config.services.db.host`,
`.ports.<p>.port`) with no evaluation cycles; Nix-assigned ports (20000+);
names `<svc>.<env>.<system>.internal` (in `/etc/hosts` of the VM); all
schema errors reported together, each naming the culprit; a warning for a
service in no VM; volumes taken from services (`api-uploads`, `db-data`);
postgres data kept across reboots; `oneShot` migration ordered before its
dependents; `vms.<vm>.nixos` as escape hatch (used for the test probe).

Found by using it (to decide):
1. **Database roles.** The app had to share one role (`shop`), because
   `ensureDBOwnership` needs role name = database name. Option: a
   `dependsOn` on a database creates one role per dependent service with
   grants.
2. **"Any NixOS service by name" needs a catalogue entry** as soon as a port
   or auth is involved: postgres needs `enableTCPIP` + `authentication`,
   redis lives at `services.redis.servers.""`. Unknown names work only
   without port wiring. Only the first port of a ready-made service is wired.
3. **Data without a volume is lost on reboot silently** (redis's counter
   reset; `/` is tmpfs). Option: warn when a ready-made service with a known
   data dir has no volume.
4. **`healthcheck` is unused in VMs;** `dependsOn` only orders systemd
   units (started, not healthy).
5. **Secrets:** a stand-in (`files` → `/run/secrets/<name>`, world-readable)
   until delivery exists.
6. **`src = ../.` copies the whole directory**, the system files included,
   so editing `procurator/*.nix` changes every app's source path.
7. Not tested: several VMs (needs the networking work), process mode,
   deploying.
8. VM layer, fixed: the Nix database is loaded only with a writable store
   (a read-only store failed on `/nix/store/.links`); VMs are named after
   `vms.<name>` (was `cloud-vm`). Open: blank volumes log `WRITE_ZEROES`
   I/O errors while formatting (cloud-hypervisor does not support it on
   sparse files; harmless).

## Networking (decided 2026-11-25)

Today (code): each worker allocates VM IPs from its own pool
(`ip_pool_start`..`ip_pool_end`, `10.0.0.2`–`10.255.255.254` on `br0`,
`worker/src/ch/ip_allocator.rs`, leases in the worker's SQLite), passes them
on the kernel command line, and releases them on delete. Nothing outside the
worker knows them, every worker uses the same range, all VMs on a worker
share one flat trusted bridge, and the worker's dnsmasq only forwards.

Target:

| Topic | Decision |
|---|---|
| References | Hold names (`<container>.<env>.<system>.internal`), never IPs, so a VM's closure does not depend on where anything runs. |
| Addresses | One cluster range; each worker owns a non-overlapping slice. The **control plane** picks a VM's IP from its worker's slice at placement, keeps it while the VM exists (needs persistence, plan T09), and sends it with the assignment. The worker stops choosing IPs. |
| Names | Each worker's dnsmasq answers `*.internal` from the name → IP table the control plane sends with assignments. VMs already use the bridge as their resolver. |
| Isolation | **Declared connections only**: the worker's firewall allows VM-to-VM traffic only for connections the schema declares (from, to, port); everything else between VMs is dropped. The schema must therefore declare every connection. |
| Across workers | Later (a WireGuard mesh routing the slices). Planned for now: slices never clash; until the mesh exists, placement keeps VMs that talk to each other on the same worker. |

## Manual testing (three levels)

1. **Quick, on the host:** a local config bundle (`dev/`, with monolith and
   worker configs, and `nix run .#dev-host` to start them) and a control
   plane CLI: `pcr cp deploy <release.json>` publishes directly, skipping git
   and CI; `pcr cp status` shows the generation, workers and VMs. The
   commands are documented in a README section, and the console shows
   nodes and VMs from the logs.
2. **Simulated servers:** `nix run .#dev-cluster` boots QEMU VMs on a shared
   network: one monolith VM (git server, CI, cache, control plane) and two
   or more worker VMs (nested KVM). You `git push` the example and watch the
   VMs come up. The same setup runs as an automated NixOS test.
3. **Dogfooding:** our own services deployed by Procurator, e.g. a bootstrap
   worker running a release whose VMs are a monolith and worker VMs (nested).

## Backlog

DNS per system, the secrets provider and disk, a firewall from edges,
rollout by generations with rollback, networking between workers,
multi-repo systems (app repos export containers; a system repo composes
them), diagrams (Mermaid, Structurizr), a local run (`stack` for
`cli/pcr/stack/`), autonix `detected.nix` and `pcr init` wiring, the
promotion gate, the later microvm.nix ideas (vsock, credentials, shares,
interface declarations).
