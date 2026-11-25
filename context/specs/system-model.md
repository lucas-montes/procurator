# System model: from a local Nix file to running VMs

Status: design agreed 2026-11-23; nothing implemented yet. Progress:
[`../plans/system-model.md`](../plans/system-model.md).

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
flake output procuratorDeployment (nix/lib/deployment.nix, JSON format 1:
  vms = [ { id, worker, kernel, initramfs, cmdline, disk, cpus, memoryMiB } ])
→ CI: a passing run on deploy.branch builds it (so every VM; pushed to the
  cache) and validates it (ci_service/src/domain/deploy.rs)
→ monolith: ControlPlaneDeploy (src/deploy.rs) → Publisher.deploy
  (control_plane/src/embedded.rs)
→ control plane: NodeState::deploy → generation + 1, opaque CH VmSpec bytes
  per (worker, key); placement = the worker named in the JSON
  (scheduler.rs explicit_map)
→ worker polls getAssignment, realises store paths, copies the disk, boots CH
```

The control plane knows only VMs pinned to workers: no services, relations,
DNS, volumes or secrets, and it keeps nothing across restarts.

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
- the `README.md` status table is stale (still calls the control plane and
  CI "scaffolded").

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
| Running VMs | Our worker: CH API socket, IP pool, tap, serial log, snapshots, pull from the control plane. | A generated runner shell script per VM and a host module (`microvm.vms`, systemd units). No scheduler, no multi-host orchestration. |
| Maintenance | Ours, small. | Community-maintained, tuned for fast boot; an external flake input. |

Decision (2026-11-25): `mkVm` stays the VM layer. No microvm.nix input and
no spike; we only need a way to generate the VM artifacts, and we copy its
ideas:

| Idea | Where |
|---|---|
| Read-only erofs store image (`storeOnDisk`), shared by every VM of a system, mounted at `/nix/.ro-store` (example: 1.7 GB vs a 4.1 GB root disk, apparent size) | plan T01 (done), worker side T10 |
| Declared volumes, option names after microvm.nix (`mountPoint`, `sizeMiB`, `fsType`), found by virtio serial = name (a blank disk has no label), formatted on first boot | plan T01 (done), worker side T10 |
| Writable store overlay (`writableStoreOverlay`), for generation switches and the CI builder VM; upper on tmpfs for now | plan T01 (done) |
| Hypervisor arguments generated from the config (`declaredRunner`): `vm.hypervisor` / `hypervisor.json`, `vm.runner` | plan T02 (done) |
| vsock host ↔ guest channel; `credentialFiles` → systemd credentials for `/run/secrets/<name>`; virtiofs shares for a dev loop; interface declarations; its guest boot tuning as a checklist for `vm/base.nix` | backlog |

Not copied: its runner scripts and host module (`microvm.vms`), which our
worker replaces, and support for other hypervisors.

## Design: three layers, two files

```
procurator/system.nix   (user; autonix later fills .procurator/detected.nix)
  model       C4: people, external systems, system, containers
              (app = package | src + command + packages; service = a
              catalogue name), components, relationships (from → to, port,
              technology)
  deployment  per environment: nodes (= VMs: containers, cpus, memoryMiB,
              diskGiB, labels, volumes), env/overrides
        │  lib.evalModules + assertions (mkSystem)
        ▼
NixOS per node (containers → systemd units / services.*, relationships → env vars)
        │  VM layer (mkVm: kernel, initrd, store image, volumes)
        ▼
release.json per environment, the only thing the control plane reads
```

### Schema sketch

The full option list (types, defaults) is fixed in plan T03.

```nix
# repo flake.nix
procuratorSystem = procurator.libs.${system}.mkSystem {
  modules = [ ./procurator/system.nix ];
};
procuratorRelease.prod = procuratorSystem.releases.prod;
checks.${system}.procurator-system = procuratorSystem.check;

# procurator/system.nix: a module evaluated with lib.evalModules
{ pkgs, ... }: {
  model = {
    system = { name = "shop"; description = "Online shop"; };
    people.customer.description = "Buys things";
    external.stripe = { description = "Payments"; host = "api.stripe.com"; };
    containers = {
      api = {
        app = {
          src = ./.;                            # repo code, run as is…
          command = "python -m shop.api";
          packages = [ pkgs.python3 ];
          # …or package = self.packages.${system}.api; command = "api serve";
        };
        ports.http = 8080;
        env.LOG_LEVEL = "info";
        secrets = [ "stripe-key" ];
        health.http = { port = "http"; path = "/health"; };
        endpoint = { port = "http"; subdomain = "shop"; };
        components.checkout.description = "Checkout flow";
      };
      db = {
        service = { name = "postgresql"; version = "16"; };
        volumes.data = { mountPoint = "/var/lib/postgresql"; sizeGiB = 20; };
      };
    };
    relationships = [
      { from = "customer"; to = "api"; description = "Shops"; technology = "HTTPS"; }
      { from = "api"; to = "db"; port = "postgres"; technology = "SQL"; }
      { from = "api"; to = "stripe"; technology = "HTTPS"; }
    ];
  };
  deployment.prod.nodes = {
    app  = { containers = [ "api" ]; cpus = 2; memoryMiB = 1024; };
    data = { containers = [ "db" ]; labels = [ "ssd" ]; };
  };
  deployment.preview = {
    nodes.all.containers = [ "api" "db" ];
    overrides.containers.db.volumes.data.sizeGiB = 1;
  };
}
```

### Release format 2 (sketch)

```nix
{ version = 2; system = "shop"; environment = "prod"; commit;
  vms = [ { id;
            boot = { kernel; initramfs; cmdline; storeDisk; };   # read-only, shared
            resources = { cpus; memoryMiB; diskGiB; };
            placement = { worker = null; labels = [ ]; };   # worker pins, labels constrain
            volumes = [ { name; sizeGiB; } ];
            names = [ "api.prod.shop.internal" ];
            secrets = [ "stripe-key" ];
            endpoints = [ { port; subdomain; } ];
            health = { port; path; }; } ];
  edges = [ { from; to; port; } ]; }   # for the firewall and DNS later
```

`procuratorRelease.<env>` replaces `procuratorDeployment`; format 1 stays
accepted while the transition lasts.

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
