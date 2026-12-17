# Deployment pipeline: publish by store path, a graph IR, a control-plane reconciler, dumb workers

Status: accepted (the user, 2026-12-16). Extends [deployment-schema-v3.md](deployment-schema-v3.md). Spec: [../specs/deployment-schema.md](../specs/deployment-schema.md). Plan: [../plans/deploy-and-atlas.md](../plans/deploy-and-atlas.md).

## Decision
| # | Topic | Decision |
|---|---|---|
| P1 | How a file reaches the control plane | Clients `nix copy` the file's closure to the cache, then publish **the file's store path**. The control plane realises the closure from the cache and keeps a **real Nix profile per scope**: `/nix/var/nix/profiles/procurator/<project>/<environment>`. Generations, history and rollback follow Nix profile semantics. No SSH |
| P2 | Who decides changes | The **control plane reconciles** through a **command log** (the user, 2026-12-16):<ul><li>Each worker has a numbered log of commands. The worker pulls the commands after its last applied one, runs them in order, and acknowledges each (applied, or failed with the error).</li><li>The control plane keeps an **applied ledger**: per VM and per service, the generation whose command the worker acknowledged as applied.</li><li>`plan(desired, applied, runtime status, ceilings)` compares desired with applied `Model`s, using the same comparison as `diff`.</li><li>Heartbeats carry the last applied command and a **runtime status** (VM running/failed/absent, unit active/failed/inactive) to catch drift.</li></ul>**Workers are dumb:** they execute self-contained idempotent commands, report their hotplug ceilings at registration, and restore their last applied specs on boot |
| P3 | One model of a deployment | The `deployment` crate is a pipeline: `Source` (syntax) → **`Model`** (the IR: a graph with typed IDs, valid by construction) → `Cluster` (union of scopes, cross-scope checks) → `diff` → `Changes` → `plan` → **`Plan`**. One `Plan` value is both shown (devtools, atlas preview) and executed |
| P4 | Generation and commit on observations | Workers tag metrics, events and logs with **identity** (project, environment, VM, service) and the service's **store paths** only. The control plane looks up "introduced in generation N, commit X" and "the scope's current generation". Unchanged VMs are never touched by a publish |
| P5 | Where the commit comes from | **Inside the file**: `revision`, written by the Nix lib from the flake's `self.rev` (`self.dirtyRev` for uncommitted trees) |
| P6 | Service-to-service dependencies | **Deferred** to a dependencies step after the read-only atlas: `calls` become an additive edge type in the `Model`, and the file field is optional (still schema 3) |
| P7 | How services in different VMs reach each other | **Through the worker ingress**, using route hosts. Call targets get internal-only routes (designed in the dependencies step) |
| P8 | Worker reports | **Split by cadence:** the heartbeat (last applied command, runtime status, metrics, counters) and a slow inventory report (each VM's network identity, host hardware), sent on change and at a slow interval |
| P9 | Rollback targets in the cache | **GC roots in the cache:** the control plane registers each retained generation's file path as a root, and the cache never expires or evicts anything in a root's closure |

## Why
- **P1:** Nomad and Kubernetes send the whole desired spec to the server. With Nix, the store path *is* the whole spec plus its closure, as with `nixos-rebuild`. Profiles give numbered generations, GC roots and rollback for free. The cache is already the transport, so no second auth system is needed.
- **P2:** Pushing changes is edge-triggered and never repairs lost commands, worker restarts or drift. Reconciling against what workers report (as Kubernetes controllers do) handles all three the same way. Only the control plane can order steps across workers, such as moving a VM.
- **P2, the command log:** it extends the pull loop that already exists (`getAssignment(workerId, lastSeen)`), like Raft log replication or a Kubernetes watch resuming from `resourceVersion`.
  - What a worker runs is what the control plane told it and the worker confirmed, so there is no fingerprint and no second comparison: desired and applied are both stored `Model`s.
  - Runtime status covers what the log can't see (a unit stopped by hand, a crash, a worker that lost its disk).
  - The log is truncated at the last acknowledged command. A worker that comes back empty reports its VMs absent, and the plan recreates them.
- **P3:** Validation, display, diff and execution all work from one model, as Terraform's graph → plan → apply and Nix's evaluation → derivations do. A graph with typed IDs gives diffs, plan steps, atlas nodes and observations one shared key.
- **P4:** This is how Nix itself works: a store path is the version, and a generation is a pointer to a set of paths. Stamping the latest generation on every VM would touch every VM in a scope on every publish.
- **P5:** As with NixOS' `configurationRevision`, the commit is part of the content and can't disagree with it.
- **P6:** Nothing needs `calls` before the atlas does, and the graph absorbs a new edge type without a breaking change.
- **P7:** Nothing new to build, and per-link request data comes from the ingress for free. HTTP-only and one extra hop are accepted.
- **P8:** Counters change every few seconds, hardware almost never. Per-VM tap data was claimed by two plans.
- **P9:** The cache evicted by age and quota with no pins, so rollback could place a VM whose paths no worker can download.

## How to apply
- Publishing is `{store path}` only. Nothing else encodes `VmSpec`s for a publish: the control plane does.
- The control plane needs a Nix store with room for every retained generation's closure (base images included), and read access to the cache.
- Add every new deploy concept to the `Model` first, as a node or edge with a typed ID. Never add it to one consumer.
- Workers never compute changes. A new kind of change means a new `plan` step and a new idempotent command.
- Labels never carry generation or commit. Resolve them on the control plane.
