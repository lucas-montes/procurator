# Commands — RPC Schema Definitions

## What

Shared Cap'n Proto schema definitions and generated Rust code for all inter-service communication. Four schema files define the protocol:

- **`common.capnp`** — Shared data types: `VmSpec`, `WorkerStatus`, `VmMetrics`, `WorkerMetrics`, `ClusterStatus`; schema 3: `Command`, `CommandResult`, `Registration`, `Heartbeat`, `Inventory`, `MetricsBatch` (spec: `context/specs/deployment-schema.md`)
- **`worker.capnp`** — Worker interface: `read`, `listVms`, `pauseVm`, `resumeVm`, `readLogs`, `execute(Command)`, `inventory`, `metrics`; operator calls `snapshotVm`, `backupDisk`, `capture`, `filterFlow` (plan T32); the control plane calls it back on the capability the worker registered, `pcr-test worker` on the worker's own listener
- **`master.capnp`** — Control plane interface: `publishState`, `register` (with the worker's capability), `heartbeat`, `getClusterStatus`, `getWorker`, history reads; operator calls `cordon`, `drain`, `pauseScope`, `restartService`, `recreateVm` (plan T32)
- **`ch.capnp`** — Cloud Hypervisor `VmConfig` (`CpusConfig`, `MemoryConfig`, `PayloadConfig`, `DiskConfig`, `NetConfig`, `ConsoleConfig`); the concrete `BackendConfig` that parameterizes `VmSpec`/`Command`/`Worker` in the schemas above

## Why

Every service in procurator communicates over Cap'n Proto RPC. This crate is the single source of truth for the wire format — all other crates depend on it. Cap'n Proto provides zero-copy deserialization for performance and a capability-based security model.

## How It Works

`build.rs` invokes `capnpc` at compile time to generate Rust types from `.capnp` files. Downstream crates import the generated structs and interfaces via `commands::*`.

> **Tip:** If schema changes don't take effect, run `cargo clean` — `build.rs` doesn't always detect `.capnp` file updates.

## Status

Complete for the current protocol surface: all four schemas compile and are consumed by `control_plane`, `worker`, `console` and `devtools`.
