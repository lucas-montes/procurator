# Worker app ingress

Plain HTTP into deployed apps, routed by Host (decision
`../decisions/worker-app-ingress.md`). Code: `worker/src/ingress/`.
- **Config:** `[ingress]` `listen_addr`, `domain` in the worker TOML (NixOS
  `services.procurator.worker.settings.ingress`); absent: no ingress.
  `services.procurator.worker.ingress`); absent: no ingress.
- **Routes:** a release service with a port named `http` gets host
  `<service>.<environment>.<system>` (`src/deploy.rs` in the monolith) →
  `VmSpec.routes` (`common.capnp` `Route {host, service, port}`) →
  `ch::Handle::routes`. Until the worker runs `createVm` (T13), no route
  reaches a worker: the control plane does not deliver specs, and
  `pcr-test worker create` sends none.
- **Serving:** `Host` minus `.<domain>` (and port) picks the handle whose route
  matches; the request goes to `<vm ip>:<port>`; 404 for unknown hosts, 502/504
  for upstream failure/timeout (60 s).
- **Counting:** `Handle::record_request("<service> <path>", status, latency)` into
  `guest::RequestCounters` (query dropped, 64 paths then `other`); the
  control plane pulls them with `metrics` (`VmSample.requests`); the control plane keeps totals per VM
  (`requests` table, `getRequestSeries`).
- **Dev:** worker-1 on the host listens on `127.0.0.1:18100`; worker-2 in QEMU on `0.0.0.0:18100`, forwarded to `localhost:18102`; domain `apps.local` (`plans/platform-local.md`).
- The JWT proxy (`public-proxy.md`) counts the same way for its own traffic.
