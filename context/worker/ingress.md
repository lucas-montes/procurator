# Worker app ingress

Plain HTTP into deployed apps, routed by Host (decision
`../decisions/worker-app-ingress.md`). Code: `worker/src/ingress/`.

- **Config:** `ingress = { listen_addr, domain }` in the worker JSON (NixOS
  `services.procurator.worker.ingress`); absent: no ingress.
- **Routes:** a release service with a port named `http` gets host
  `<service>.<environment>.<system>` (`src/deploy.rs` in the monolith) →
  `VmSpec.routes` (`common.capnp` `Route {host, service, port}`) → kept by the
  control plane and copied into `getAssignment` → `ch::Handle::routes`.
- **Serving:** `Host` minus `.<domain>` (and port) picks the handle whose route
  matches; the request goes to `<vm ip>:<port>`; 404 for unknown hosts, 502/504
  for upstream failure/timeout (60 s).
- **Counting:** `Handle::record_request("<service> <path>", status, latency)` into
  `guest::RequestCounters` (query dropped, 64 paths then `other`); heartbeats
  carry them (`RunningVm.requests`); the control plane keeps totals per VM
  (`requests` table, `getRequestSeries`).
- **Dev:** `nix run .#dev-worker-<n>`: listen `0.0.0.0:8100`, domain `apps.local`,
  forwarded to `localhost:18100+n`.
- The JWT proxy (`public-proxy.md`) counts the same way for its own traffic.
