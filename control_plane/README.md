# Control Plane — Cluster Orchestrator

## What

The master node of the procurator cluster. Runs a Cap'n Proto RPC server implementing the `Master` interface. Accepts connections from the CLI and workers, stores desired state, and schedules VMs to worker nodes.

## Why

Something needs to decide *which* worker runs *which* VM and track whether the cluster has converged to the desired state. The control plane is that coordinator — it receives deployment artifacts from CI, computes assignments, and pushes desired state to workers. It's the "API server + scheduler" equivalent in a Kubernetes analogy.

## Status

Partial: `NodeState` stores generations with commit, intent hash and the desired VMs per worker; the `Master` RPC (`publishState`, `register`, `heartbeat`, `getClusterStatus`, `getWorker`, history reads) is wired end to end. Workers register their capability and heartbeat; on each heartbeat the control plane pulls metrics, and the inventory when it changed, back over the worker's connection. Nothing delivers the desired state to workers yet: the reconciler is pending.

Missing to reach the full "scheduler" goal:

- **Persistence** — all state (`registry.rs`, `store.rs`) lives in memory only; a control-plane restart loses every generation.
- **Worker↔master authentication** — none; relies on a private-network assumption.
- **Real scheduling logic** — `scheduler.rs` (`explicit_map`) only groups pre-pinned assignments by their declared `targetWorker`; there is no bin-packing, label selection, or resource-aware placement yet. Every VM must already name its target worker.
