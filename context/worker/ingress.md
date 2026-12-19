# Worker app ingress

Plain HTTP into deployed apps, routed by Host (decision
`../decisions/worker-app-ingress.md`), and the path for calls between
services (P7 in `../decisions/deployment-pipeline.md`). Code:
`worker/src/ingress/`.
- **Config:** `[ingress]` `listen_addr`, `domain` in the worker TOML (NixOS
  `services.procurator.worker.settings.ingress`); absent: no ingress.
- **Routes** (`route.rs`): a service's `routes` (host
  `<service>.<environment>.<project>`, from the deployment file) →
  `VmSpec.routes` (`common.capnp` `Route {host, service, port}`) →
  `ch::Handle::route`. `createVm` sets a VM's routes, `updateService`
  replaces one service's routes on the running VM, `stopService` drops them.
- **Calls** (`reach.rs`, `Reach`): per VM, each service's named ports and
  declared `calls` (`{host, port name}`), kept by the executor in step with
  `createVm` (and restore), `startService`/`restartService`,
  `updateService`, `stopService` and `deleteVm`.
- **Serving** (`server.rs`), by the request's source address:
  - **From outside** (not a VM of this worker): `Host` minus `.<domain>`
    (and port) picks the handle whose route matches; the request goes to
    `<vm ip>:<port>`; 404 for unknown hosts.
  - **From a VM of this worker:** `Host` with or without `.<domain>` must be
    a host the VM declared in `calls`, or `<port name>.<host>` to pick a
    port when it calls several of one service. It goes to the called
    service's port on its VM, routed or not (internal-only), else 403 for
    an undeclared host and 502 when the called service is not on this
    worker.
  - 502/504 for upstream failure/timeout (60 s).
- **Counting:** `Handle::record_request(key, status, latency)` on the
  called VM into `guest::RequestCounters` (query dropped, 64 keys then
  `other`): key `<service> <path>` from outside, `<service> <- <caller vm>`
  for a call. The control plane pulls them with `metrics`
  (`VmSample.requests`) and keeps totals per VM (`requests` table,
  `getRequestSeries`); the atlas splits them into route and call links.
- **Not built:**
  - **Calls across workers:** the target must run on the caller's worker.
    Forwarding to another worker's ingress means workers accepting
    connections from each other, against P2's "workers only open
    connections outward"; a decision for the user.
  - **Firewall:** nothing stops a VM from reaching another VM's IP directly,
    around the ingress. The plan's nftables rules on each TAP (a VM reaches
    only the ingress) are not written.
  - **Refusals are not counted:** a 403 never reaches a VM's counters, so
    the atlas shows no undeclared call the ingress refused.
- **Dev:** worker-1 on the host listens on `127.0.0.1:18100`, which its VMs
  can't reach (calls need the ingress on the bridge, e.g. `0.0.0.0:18100`);
  worker-2 in QEMU on `0.0.0.0:18100`, forwarded to `localhost:18102`;
  domain `apps.local` (`plans/platform-local.md`).
- The JWT proxy (`public-proxy.md`) counts the same way for its own traffic.
