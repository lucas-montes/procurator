# Plan: deployment pipeline (schema 3) and console atlas: the end-to-end run

The user's plan of 2026-12-15/16 (deployment schema 3 and the console atlas, merged). Everything is built and checked without VMs: the specs (`../specs/deployment-schema.md`, `../specs/console-atlas.md`), decisions (`../decisions/deployment-schema-v3.md`, `../decisions/deployment-pipeline.md`, `../decisions/console-atlas.md`) and the current-state context describe it. What remains needs a cluster built from this tree with a worker that runs VMs.

Status: R01 (python-server run) waits on the host: its steps are in `examples/python-server/README.md` "Test it manually on the dev host" (needs the `internal-api` tag in the host config); R02 waits on R01; R03 answered 2026-12-20 (calls across workers built as R05, opencode ported, broken scopes held); R05 built, waits on R01's cluster.

## Prerequisite: the host on this tree (the user)
The host runs 6a45610 (`~/.dotfiles/flake.lock`, checked 2026-12-20). `~/.dotfiles/services/procurator.nix` now has (2026-12-20, not committed there; `luctop` evaluates):
- `services.procurator.facts.tags.internal-api = { protocol = "http"; auth = "jwt"; };` (the example's tag);
- the worker ingress on `0.0.0.0:18100` (VMs reach it over `br0`, which the firewall trusts; the firewall keeps it off the LAN).

Left to the user: `nix flake update procurator` in `~/.dotfiles` (to get this tree), then rebuild and switch. Console login (`access.enable`, `command_groups`) is not wanted for now. Optional: `worker.hardware.{lldp,smart,power}`, `[cost]`, `devices`, `incident_after_millis`.
- the console now runs as a static `procurator-console` user (was DynamicUser); the worker unit needs `nftables` and `tcpdump` (the module adds them).

## Tasks

### R01: The python-server manual run
- **Boundaries:** `examples/python-server` as built (one service `hello`, one VM `hello`, `static worker-1`), through `pcr-test`.
- **Done:**
  1. Publish: `curl -H 'Host: hello.dev.python-server.apps.local' http://127.0.0.1:18100/health` returns `{"status": "ok"}`; timings and labels (generation, revision) show.
  2. `cp plan` of a changed greeting shows one reload; publishing it reloads with no restart and no VM change; `/` greets anew.
  3. A code change restarts only the service.
  4. 2 CPUs and 1024 MiB resize the VM live, same uptime.
  5. A route or health change restarts nothing.
  6. A test secret (local secrets file) restarts the service, which reads it.
  7. Placement on worker-2: created there, then deleted on worker-1; the timings show the cache download.
  8. `cp rollback` to generation 1 brings back the old greeting and size.
  9. A unit stopped by hand in the VM is restarted by the reconciler.
  10. `worker logs <vm> --service hello` shows the app's lines; per-service metrics and every step's events show.
  11. A broken health path turns the service failing, with an event.
  - Worker restart with the VM running: restored before it registers (no `vm_restore_failed`), units in the heartbeat; `virtiofsd --sandbox=namespace` under the NixOS unit (else `--sandbox=none`); the reconciler's `applied` path and persisted ledger, `busy`, the in-flight bound, refill of an emptied worker, move order.
- **Verify:** commands and outputs in the example README's verified section, dated.
- Status: todo.

### R02: Every check that needs a VM
- **Boundaries:** on the R01 cluster, through `pcr-test`, the console and the logs.
- **Done:**
  - control plane reads: `listGenerations`, `getDeployment`, `getDiff`, `getPlan`, `rollback`, `getLabel`, cache roots registered and pruned with retention;
  - observation: the prober (passing → retrying → failing → passing), systemd counters, every metric and event in devtools; spans through the guest journal into `cp trace` and the console; flows, an external egress against a declared `external` fact, the example's undeclared call in the atlas;
  - the ingress serving and refusing calls, the per-caller series, the call link on live data;
  - topology: an orphan VM, `running` with network identity; atlas hops beyond the ingress, load;
  - a facts-only change plans no step against a real ledger;
  - operator commands on a real VM: pause, resume, snapshot, backup, logs, capture, throttle and block (expiring);
  - hardware: watts with `hardware.power`, an LLDP neighbour, the QEMU worker-2.
- **Verify:** outputs recorded here per item.
- Status: todo.

### R03: Questions for the user
- **Calls across workers:** decided 2026-12-20: through the regular ingress, as clusters do (internal calls reach internal ports on any worker, the public path stays routes only). Built as R05. Worker-to-worker connections carry app traffic only; P2 (control traffic only outward) is unchanged.
- **`examples/opencode`:** ported to schema 3 (2026-12-20): one service `opencode` (port 4096, routed) on VM `opencode`, `worker-1`; `.#procuratorDeployment` builds, `pcr-test cp plan` on the host gives `worker-1: create vm opencode.dev.opencode (added)`. SSH, the DNS allow-list and copied files are gone (README).
- **One scope blocks all:** decided 2026-12-20: a broken scope must not block the others. Built: `Cluster` holds a scope that does not fit (`held`, `held_for`), `plan` leaves its VMs alone (no create, update or delete), publish and preview refuse only their own scope, the reconciler logs held scopes when they change, `pcr-test worker apply` stays strict. Clippy clean; deployment, control_plane and devtools tests pass.
- Status: answered 2026-12-20.

### Open findings (from the deleted `platform-local.md`)
| ID | Kind | What | Evidence |
|---|---|---|---|
| F1 | fixed 2026-12-20 | `worker read` and `listVms` answered the listen address as the worker id; now the configured `worker_id` (`worker/src/server.rs`) | clippy clean, `cargo test -p worker` passes; check on the host with `pcr-test worker read` after the next rebuild |
| F9 | gap | a VM with no service on the route port answers 504 after a timeout; an unknown VM answers 404 | `pcr-test worker curl` 2026-12-15 |
| F13 | out of scope | the TLS proxy always targets port 4096 (the opencode port) | `worker/src/proxy/core.rs` `OPENCODE_UPSTREAM_PORT` |

### R05: Calls across workers
The user, 2026-12-20: "let's add cross worker calls", modelled on what clusters do: internal calls reach internal-only ports on any worker, the public path stays routes only.
- **Boundaries:**
  - schema: `Common.Registration.ingress` (where other workers reach this worker's ingress), `Master.locate(host) -> Location {worker, ingress}`;
  - worker config `[ingress]` `advertise_addr` (registered) and `peer_secret` (shared by the cluster's workers; none: no cross-worker calls);
  - control plane: `locate` finds the VM serving the route host in the current files and its worker's registered ingress;
  - worker: a locator task on the `LocalSet` asks the control plane (own connection, answers cached 5 s); the ingress forwards a declared call whose target is not local to that worker's ingress with `x-procurator-peer` (the secret), `x-procurator-port` (port name) and `x-procurator-caller` (VM key); a receiving ingress serves such a request on the named port, routed or not, and counts it `<service> <- <caller>`; without a valid secret the request is an outside one (routes only); a VM's own `x-procurator-*` headers are dropped;
  - Nix: dotfiles worker-1, `nix/dev/qemu-worker.nix` worker-2.
- **Trust:** the secret travels in plain HTTP, like the rest of the ingress (trusted network; TLS or mTLS between workers later). Why a secret and not worker addresses: worker-2's requests reach the host through QEMU's NAT as 127.0.0.1.
- **Done:** clippy and tests clean; a call from a VM on worker-1 to a service on worker-2 answers and shows as a call link (needs R01's cluster).
- Status: built 2026-12-20 (schema, `locate`, locator, forwarding and receiving ingress, Nix for both dev workers, context in `../worker/ingress.md` and `../control-plane/node-state.md`); `cargo clippy --workspace -D warnings` clean, worker, control_plane and deployment tests pass. Not run yet: needs a call between two workers on the R01 cluster, after the dotfiles take this tree.

### R04: Validation and cleanup
- **Boundaries:** after R01–R03.
- **Done:** the example README's verified section re-run; outcomes promoted into the current-state context; the three decisions marked done without the pending note in `../decisions/README.md`; this plan deleted.
- Status: todo.

## Checked without VMs (2026-12-20)
- `cargo clippy --workspace --all-targets -D warnings`: clean. `cargo test --workspace`: 409 passed, 0 failed.
- `nix flake check`: all checks passed. `nix build` of every package (autonix, base-image, cache, ci_service, cli, commands, console, control_plane, deployment, devtools, repo_outils, repohub, service_runtime, ui, worker): built. `examples/python-server`: `.#default` and `.#procuratorDeployment` built. `examples/multi-repo`: evaluates. `examples/opencode`: `.#procuratorDeployment` builds (2026-12-20).
- Headless Chromium over the DevTools protocol against this tree's console and a scratch control plane and worker: atlas page 50/50, overlays 45/45, zoom 1/1, live overlays 3/3, views 23/23, login and audit 8/8, commands 16/16.
- Commands through `POST /api/commands` (each answer and audit entry), a rollback of `python-server/dev` to generation 1 and back; nftables block, expiry and throttle rules and a tcpdump capture by hand in a user network namespace.

## Out of scope
- **Hosts as a placement target:** schema, control plane, ingress. The host runtime exists and is only used in tests.
- **A real secret source:** the worker reads a local file for now.
- **A per-VM view of only the needed closure:** every guest sees the whole worker store, read-only (Findings).
- **Also out:**
  - eBPF, bandwidth limits;
  - zero-downtime VM replacement;
  - the worker or control plane acting on failing checks (auto-rollback);
  - the external health checker crate;
  - label-based placement;
  - F13 (`worker curl` proxy port);
  - env vars in the schema;
  - syncing the directory from an identity provider, paging integrations, provider price APIs.

