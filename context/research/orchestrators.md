# How orchestrators deliver work to nodes and place it

Reference for how steps reach workers (P2 in [../decisions/deployment-pipeline.md](../decisions/deployment-pipeline.md)). **Taken: D** (the user, 2026-12-18): the worker registers its `Worker` capability and pushes only heartbeats, and the control plane calls commands and pulls metrics and inventory on that capability. Written 2026-12-17 from memory of the papers and docs below. Items marked *unverified* weren't checked against a source.

## Delivery: how a decided change reaches a worker
Every option keeps P2's reconciler: the control plane compares desired state with the applied ledger and the runtime status.

| | A. Pull desired state | B. Pull a command log | B'. Pull next steps | C. Control plane dials the worker | D. Worker dials, control plane calls back |
|---|---|---|---|---|---|
| On the wire | Full spec per VM, versioned (the removed `getAssignment`) | Numbered commands | The worker long-polls "my next steps"; the control plane computes them from `plan` at that moment | `createVm`, `reloadService`, … RPCs | The same RPCs on a capability the worker registers over its own connection |
| Who decides steps | Worker (diff against its last applied spec) | Control plane | Control plane | Control plane | Control plane |
| Who connects | Worker | Worker | Worker | Control plane | Worker |
| Inbound worker port | No | No | No | Yes (worker RPC needs auth) | No |
| Acknowledgement | Implicit, via the next report | `ackCommands` | A report call per step | The RPC reply | The RPC reply |
| Control-plane state | Desired | Desired, ledger, persisted log per worker | Desired, ledger, in-memory leases on steps handed out | Desired, ledger | Desired, ledger, a live session per worker |
| Who sets the pace | Worker | Worker | Worker | Control plane | Control plane (the worker can answer busy) |
| Cross-worker ordering (move) | Hard | Log + wait for acks | `plan` hands out the old-worker delete only after the create is applied | Natural | Natural |
| Preview equals execution | No | Yes | Yes | Yes | Yes |
| Worker complexity | High (diff + change table) | Low | Low | Low | Low |

## What others do
- **Kubernetes:** A. The kubelet watches the API server for its pods and runs its own sync loop. It decides restarts and in-place resize, and can refuse a pod at admission (for example `OutOfcpu`). Placement is central: the scheduler binds each pod to a node. For logs, exec and port-forward, the API server dials the kubelet (C for operator actions).
- **Nomad:** A with server-side decisions. The scheduler turns an evaluation into a plan and decides between in-place and destructive updates. Clients fetch their allocations with blocking queries keyed by a modify index.
- **Borg:** C. The Borgmaster polls each Borglet every few seconds, sends outstanding requests, and reads back the full machine state. Link shards forward only the differences. The master initiates, which controls the rate and avoids recovery storms. Placement is central (feasibility checking, then scoring).
- **Omega:** shared-state scheduling. Several schedulers read a full copy of the cell state and commit placements with optimistic concurrency.
- **Mesos:** two-level scheduling. The master offers free resources to frameworks, which pick tasks and send them to agents through the master.
- **Sparrow:** pull at task start ("late binding"). The scheduler puts reservations on several workers, and the first worker to become free asks for the task. Built for short tasks.
- **HTCondor:** matchmaking. Machines and jobs advertise ClassAds, and a matchmaker pairs them. Then they talk directly.
- **Pull runners** (Buildkite agents, GitHub Actions runners, Hydra's queue): an idle agent claims the next job. Built for jobs that end.
- **Envoy xDS:** D for configuration. The proxy opens a gRPC stream, the control plane pushes versioned resources, and the proxy ACKs or NACKs each version. There are state-of-the-world and incremental variants.
- **Fly.io** *(unverified)*: after Nomad, the Machines API calls a per-host agent (`flyd`) directly (C).
- **Pull configuration agents** (CFEngine, Puppet, NixOS deploy tools): A, with autonomous agents.

## Placement: who chooses the worker
- **Long-running services:** every major orchestrator (Borg, Omega, Kubernetes, Nomad, Twine) places them centrally, with a global view. Spreading, anti-affinity, bin packing, capacity reservations and ordered moves all need the whole cluster. Workers contribute by advertising capacity and readiness, and by refusing work at admission. The control plane then places the work elsewhere.
- **Short tasks and jobs:** workers claiming work when they're free (Sparrow, CI runners, work stealing) wins there. Placement doesn't stick, and a free worker is the best signal.
- **Placement and delivery are separate:** any placement strategy works with any delivery option above. The pacing the worker controls (A, B, B') is a delivery property. It doesn't make placement flexible.

## Papers and reading
- Verma et al., *Large-scale cluster management at Google with Borg*, EuroSys 2015.
- Schwarzkopf et al., *Omega: flexible, scalable schedulers for large compute clusters*, EuroSys 2013.
- Burns, Grant, Oppenheimer, Brewer, Wilkes, *Borg, Omega, and Kubernetes*, ACM Queue 2016: level-triggered controllers and watches.
- Hindman et al., *Mesos: A Platform for Fine-Grained Resource Sharing in the Data Center*, NSDI 2011.
- Ousterhout et al., *Sparrow: Distributed, Low Latency Scheduling*, SOSP 2013: late binding.
- Raman, Livny, Solomon, *Matchmaking: Distributed Resource Management for High Throughput Computing*, HPDC 1998.
- Boutin et al., *Apollo: Scalable and Coordinated Scheduling for Cloud-Scale Computing*, OSDI 2014.
- Tang et al., *Twine: A Unified Cluster Management System for Shared Infrastructure*, OSDI 2020.
- Blumofe, Leiserson, *Scheduling Multithreaded Computations by Work Stealing*, JACM 1999.
- Ongaro, Ousterhout, *In Search of an Understandable Consensus Algorithm (Raft)*, USENIX ATC 2014: replicated logs (B).
- Burgess, *promise theory* papers and the book *In Search of Certainty*: the case for autonomous agents.
