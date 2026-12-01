# Control plane reads over Cap'n Proto (2026-12-01, the user)

**Decision:** no HTTP API on the control plane. Readers call `Master`:
`getClusterStatus` and the history calls (`getGenerations`, `getEvents`,
`getWorkerSeries`, `getVmSeries`, `getRequestSeries`; types in
`commands/schema/history.capnp`). Repohub has a client thread with a
`LocalSet` (`repohub/src/adapters/cluster/`).

**Why:** the user asked for one protocol to the control plane; an HTTP read
API was built and removed the same day.
