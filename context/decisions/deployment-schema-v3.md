# Deployment schema 3: one file for production and manual tests; services run on a base VM through systemd

Status: accepted (2026-12-15)

## Decision
- The deployment file (`procuratorDeployment`) has one version, **3** ([../specs/deployment-schema.md](../specs/deployment-schema.md)). Versions 1 and 2 are removed with no compatibility.
- The CI, the monolith and devtools all read it through one crate, `deployment`: parse, resolve into the graph IR, `diff`, `plan`, encode commands. devtools has no separate spec format. Publishing, reconciliation and labels: [deployment-pipeline.md](deployment-pipeline.md).
- **Terms:**
  - an **app** is a package;
  - a **service** is the smallest runnable unit (one process, with its config file, secrets, ports, routes, health and metrics), run as the systemd unit `<service>.service`;
  - a **VM** is the placement unit (resources, placement, volumes, services);
  - **project + environment** is the scope a file replaces.
- **Placement:** a strategy enum per VM (`static { worker }` for now), resolved by the control plane.
- **Routes:** the Nix lib derives the host `<service>.<environment>.<project>`.
- **VMs boot a generic base image**, with the worker's `/nix/store` shared read-only (virtiofs). Services are not in the image: the worker creates them as systemd units at run time.
- **No custom guest agent.** The worker drives systemd through its D-Bus API: inside a VM via `systemd-stdio-bridge` on vsock, on a host via the local bus. One `ServiceRuntime` interface covers both.
- **Only what changed is touched:**
  - code: restart the service;
  - config: reload by signal or restart;
  - secrets: restart;
  - routes and health: in place;
  - size: live resize;
  - base image or volumes: replace the VM.
- **Config:** a JSON file written by Nix, at a stable path (`${config}`), with no env vars. **Secrets:** names in the file, values set as systemd credentials by the worker.
- **Health:** a declared `{port, path}`: the worker probes it, the control plane aggregates it, and an external checker can use it later.
- **Observability:** systemd's per-unit accounting and unit signals, the worker's own actions, and tap counters. Every metric, event and log line carries project, environment, VM and service plus the service's store paths. The control plane resolves generation and commit from them ([deployment-pipeline.md](deployment-pipeline.md) P4).

## Why
- Manual tests must exercise the exact data production sends. A test-only spec drifts from production and hides bugs.
- Nothing produced versions 1 and 2 any more (the old Nix lib was deleted), so keeping them only cost code.
- Derived hosts prevent route collisions between projects and environments on a shared worker.
- **Services out of the image:** with services baked into the image, any code or config change changes the image and forces a full VM replacement. Running them from the file makes the service the unit of change, and the same service runs on a host unchanged.
- **Sharing the worker's store:** it's faster and cheaper than per-VM copies (one download per worker, nothing copied per VM). It's also more reliable than downloading in the guest: no Nix, network or credentials inside the VM.
- **systemd's API instead of an agent:** no code to maintain inside the guest, and the host and the VM use literally the same API.

## How to apply
- New deploy fields go into schema 3 and the `deployment` crate first, and never into a single consumer.
- Examples output `procuratorDeployment` and are published by store path with `cp publish`.
- Apps read their config file, never env vars, and read secrets from `$CREDENTIALS_DIRECTORY`.
- Anything that acts on services goes through `ServiceRuntime`. Nothing talks to systemd elsewhere.
