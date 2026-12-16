# Decision: console atlas (interactive cluster map)

Status: accepted (the user, 2026-12-15). Two details are marked "default" below: they are my proposals, kept until the user changes them.

Design: [../specs/console-atlas.md](../specs/console-atlas.md). Plan: [../plans/deploy-and-atlas.md](../plans/deploy-and-atlas.md), merged with the deployment work. Deployment pipeline choices this relies on (generations, `Plan` previews, labels, calls through the ingress): [deployment-pipeline.md](deployment-pipeline.md).

## What changes
The console stops being read-only and logs-only ([../console/console.md](../console/console.md), "Decisions"):
- It reads the control plane and workers over Cap'n Proto, as repohub does ([control-plane-reads-capnp.md](control-plane-reads-capnp.md)).
- It sends commands, once login and audit exist (D6).
- Its existing log-built pages stay; the atlas becomes the first page.

The console/repohub split ([repohub-services-ui.md](repohub-services-ui.md)) is kept. Repohub's per-project service map can later reuse the same graph API, scoped to one project.

## Choices
| # | Topic | Decision |
|---|---|---|
| D1 | Where the graph and the layout run | The server (Rust, `console/src/atlas/`) builds the graph, aggregation and overlay data; the browser does layout, rendering and interaction |
| D2 | Frontend | Vanilla JS ES modules embedded in the binary, no build step; SVG links, HTML cards, drawing only what is on screen |
| D3 | Request data between services | Apps log each request as a **span in an OpenTelemetry-style shape** (convention to write, extending `specs/log-events.md`); the guest log stream already reaches the worker, which aggregates spans into req/s, errors and latency per caller → callee and keeps recent spans for "trace a request". Conntrack on the bridge stays for bytes, packets and connections of every flow |
| D3b | Declared versus observed links | The map draws the **links declared in config as the base** and lays measured stats on top when they exist. Traffic measured but **not declared** is drawn too, marked "undeclared" (dotted, tag), and listed as drift |
| D4 | Ownership and service facts | A **directory** of users, groups, on-call and contacts, platform-wide. Service facts (owner group, port protocol and auth, declared calls, data classes, externals, zone) come from **layered declarations**: cluster settings (defaults and tag definitions) → tags → VM → service. The most specific wins, and every effective value keeps its provenance, which the inspector shows. Declared calls are an edge in the deployment `Model`, added in the plan's dependencies step ([deployment-pipeline.md](deployment-pipeline.md) P6, P7) |
| D4a | Precedence (default) | cluster defaults < tags (in the order listed) < VM < service |
| D4b | Directory source (default) | Declared in platform config (Nix), published to the control plane; syncing from an external identity provider (OIDC/LDAP groups) comes later |
| D5 | Saved views | Shared views in platform config (`console.views`, reviewed in Git); personal views in the console's own store, with a share scope (directory users and groups) |
| D6 | Commands | Read-only atlas ships first. Commands come after console login (against the directory) and an audit log of every command |
| D7 | Network gear | Optional SNMP/LLDP poller in the control plane for routers and switches listed in platform config; nothing runs when none are listed |
| D8 | Cost | Per machine in platform config: a monthly price (rented), or purchase price + lifetime + fixed monthly extras (owned). Power is measured by the hardware collector (RAPL energy counters or IPMI DCMI) and multiplied by an electricity price from config. The total is spread over each VM's reserved vCPU and memory. Provider price APIs (Hetzner, cloud price lists) come later |
