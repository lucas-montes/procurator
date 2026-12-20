# Worker app ingress

Plain HTTP into deployed apps, routed by Host (decision
`../decisions/worker-app-ingress.md`), and the path for calls between
services (P7 in `../decisions/deployment-pipeline.md`). Code:
`worker/src/ingress/`.
- **Config:** `[ingress]` `listen_addr`, `domain`, and for calls across
  workers `advertise_addr`, `peer_secret`, in the worker TOML (NixOS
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
    an undeclared host. A called service on another worker: see Across
    workers.
  - **Forwarded by another worker** (`x-procurator-peer` equals
    `peer_secret`): the named port (`x-procurator-port`) of the route host
    on this worker, routed or not, counted `<service> <- <caller>`
    (`x-procurator-caller`); 404 when it does not run here. Without a valid
    secret it is an outside request. The `x-procurator-*` headers are
    dropped before a request reaches a VM, so a VM cannot set them.
  - 502/504 for upstream failure/timeout (60 s).
- **Across workers** (`locate.rs`, `Locator`): a declared call whose
  service is not here is forwarded to the ingress of the worker that runs
  it, with the three headers. A task on the worker's `LocalSet` asks the
  control plane's `Master.locate(host)` over its own connection (worker id
  and registered ingress address) and keeps each answer 5 s. Needs
  `[ingress]` `peer_secret` (the same on every worker; none: 502 "no calls
  across workers") and, on the called worker, `advertise_addr` (sent in
  `register`; none: `locate` refuses). Counted only by the worker that
  serves it. The secret travels in plain HTTP like the rest of the
  ingress: trusted network only; TLS or mTLS between workers is later.
  Why a secret, not worker addresses: worker-2's requests reach the host
  through QEMU's NAT as 127.0.0.1.
- **Counting:** `Handle::record_request(key, status, latency)` on the
  called VM into `guest::RequestCounters` (query dropped, 64 keys then
  `other`): key `<service> <path>` from outside, `<service> <- <caller vm>`
  for a call. The control plane pulls them with `metrics`
  (`VmSample.requests`) and keeps totals per VM (`requests` table,
  `getRequestSeries`); the atlas splits them into route and call links.
- **Not built:**
  - **Firewall:** nothing stops a VM from reaching another VM's IP directly,
    around the ingress. Per-TAP nftables rules (a VM reaches
    only the ingress) are not written.
  - **Refusals are not counted:** a 403 never reaches a VM's counters, so
    the atlas shows no undeclared call the ingress refused.
- **Dev:** worker-1 on the host listens on `0.0.0.0:18100` (its VMs reach it
  over `br0`; the firewall keeps it off the LAN);
  worker-2 in QEMU on `0.0.0.0:18100`, forwarded to `localhost:18102`;
  domain `apps.local` (`../dev/local-dev.md`). Across workers: worker-1
  advertises `10.0.2.2:18100` (how worker-2 reaches the host), worker-2
  `127.0.0.1:18102`; both share `dev-only-peer-secret`.
- The JWT proxy (`public-proxy.md`) counts the same way for its own traffic.
