# Plan: console atlas

The user, 2026-12-15: build the cluster map designed in the canvas artifact (page "v7 — atlas", https://claude.ai/artifact/WrdXarK2o1KWc4tzJiDxxp) as the console's main page.

The map must:
- show every component and every flow, laid out automatically;
- support grouping, rearranging and collapsing;
- go down to individual services and ports;
- show physical network and hardware detail;
- stack overlays;
- carry rich link data;
- make cards, links and groups selectable, with commands;
- offer views, including user-defined ones.

Design: [../specs/console-atlas.md](../specs/console-atlas.md). Choices (accepted 2026-12-15): [../decisions/console-atlas.md](../decisions/console-atlas.md).

Status: T01 done. Next: T02, T03 and T04, once the schema 3 tasks they build on have landed.

## Dependencies
- **Schema 3:** this plan builds on [deployment-schema-v3.md](deployment-schema-v3.md) (tasks `DS-Tnn`).
  - **Needs from it:** the `deployment` crate (DS-T03), `deployment::diff` (DS-T04), scoped publish and labels (DS-T06), the Nix deployment builder (DS-T08), `service_runtime` (DS-T09) and worker observability, including the guest log stream tagged per service (DS-T11).
  - **Order:** tasks that touch the deployment file or heartbeats start after those tasks land.
- **Project rules:** private fields, getters only where read, no `pub(crate)`, no clones or other copying allocations, hand-written error enums, `mod.rs` only re-exports, keep `async fn` unless `impl Future` is needed, and no Python.

## Phases
1. **Read-only atlas on today's data:** T04, T05, T12, T13 (topology, health, VM load, ingress traffic, declared links once T03 lands).
2. **Facts, links and overlays:** T02, T03, T06, T07, T10, T11, T14, T15.
3. **Hardware and network:** T08, T09.
4. **Login and commands:** T16, T17.
5. **Validation:** T18.

## Tasks

### T01: Decision gate
- Status: done (2026-12-15). D1–D8 are accepted in `decisions/console-atlas.md`. D4a (precedence) and D4b (directory source) are defaults the user can still change.

### T02: Directory
- **Boundaries:**
  - **Spec:** `specs/directory.md`.
  - **Contents:** users (id, name, contacts), groups (members, nested groups), on-call per group (a simple rotation, or a fixed contact list for now), runbook links per group.
  - **Source (D4b):** declared in platform config (Nix module option `services.procurator.directory`), which writes a file the control plane loads and validates. Unknown references are rejected.
  - **Reads:** `Master.getDirectory()`.
  - **Later, not here:** syncing from an external identity provider.
- **Done:** a directory with nested groups and an on-call rotation loads, `getDirectory` returns it, and invalid references fail control-plane startup with a clear error.
- **Verify:** control-plane tests on loading and validation; Nix module evaluation of an example directory.
- Status: todo

### T03: Layered declarations (service facts with provenance)
- **Boundaries:**
  - **The facts:** owner group (a directory group), port protocol and auth, declared calls `[{ service, port }]`, data classes, external systems `[{ name, host, port }]`, zone, and tags.
  - **Where they can be declared (D4):**
    - **Cluster settings** in platform config: defaults for any fact, plus tag definitions (a tag is a named bundle of facts, for example `internal-api` = `{ protocol = "http"; auth = "jwt"; }` or `pii` = `{ data = [ "pii" ]; }`).
    - **Tags** listed on a VM or a service.
    - **VM** fields in the deployment file.
    - **Service** fields in the deployment file.
  - **Resolution:**
    - The `deployment` crate resolves the effective facts with precedence D4a (cluster defaults < tags in listed order < VM < service).
    - Each effective value keeps its provenance (layer, and the tag name when it came from one).
    - Calls are validated against the services and externals in scope.
  - **Changes elsewhere:**
    - `specs/deployment-schema.md`: the new VM and service fields.
    - The Nix lib: writes them.
    - The control plane: holds cluster settings and resolves each published file against them.
    - `deployment::diff`: facts are in-place updates.
- **Done:**
  - Each layer can set each fact and the precedence holds.
  - Provenance is right for every value.
  - Bad references are rejected.
  - The python-server example declares an owner group, a tag and a call.
- **Verify:** `cargo test -p deployment`, with a table of precedence cases and rejections; the example's `procuratorDeployment` JSON is checked by hand.
- Status: todo

### T04: Generation history with full files and diff
- **Boundaries:**
  - The control plane keeps every published deployment file per project and environment (persisted; retention count in platform config).
  - New `Master` reads:
    - `getDeployment(project, environment, generation)`;
    - `getDiff(project, environment, from, to)`, using `deployment::diff`.
  - This is also what rollback needs (T17).
- **Done:** after three publishes, any two generations return the right diff, and files survive a control-plane restart.
- **Verify:** control-plane store tests; a Cap'n Proto round-trip test.
- Status: todo

### T05: Topology read
- **Boundaries:**
  - **New read:** `Master.getTopology()`, labelled with each generation. It returns:
    - projects, VMs, services, ports, routes, health and metrics endpoints, placement;
    - the effective facts with provenance (T03), once present;
    - the inventory: machines with their state and VM subnet, plus T08 and T09 data when they land.
  - **Not in it:** metrics, which stay in the series reads.
- **Done:** the topology matches what was published and placed. A VM missing on its worker shows as missing, and an extra one as orphan.
- **Verify:** control-plane tests with two projects on two workers, plus a manual check with `pcr-test cp`.
- Status: todo

### T06: Request spans from app logs (D3)
- **Boundaries:**
  - **The convention:** written in `specs/log-events.md`, or `specs/request-spans.md` linked from it.
    - One JSON log line per handled or made request, named after OpenTelemetry's semantic conventions: `trace_id`, `span_id`, `parent_span_id`, `span.kind` (server/client), `service.name`, `peer.service` or `server.address`/`server.port`, `http.request.method`, `http.route`, `http.response.status_code`, `error.type`, `duration_ms`, start time.
    - Apps that don't log spans still get conntrack data (T07).
  - **The worker:**
    - picks span lines out of the guest log stream (already tagged per service, DS-T11);
    - aggregates them per interval per caller → callee and port into request count, error count and a fixed-bucket latency histogram;
    - keeps the newest N spans per service (config) for "trace a request";
    - also records latency histograms at its ingress.
  - **Control plane:**
    - `getRequestSeries` gains histograms and the caller → callee key;
    - new `getTrace(trace_id)` assembles spans from every worker's buffer.
  - **Example:** the python-server example logs spans.
- **Done:**
  - Two example services calling each other show req/s, errors and p50/p95/p99 on their link.
  - One request's trace spans both services.
  - Ingress routes show latency.
- **Verify:** worker unit tests on parsing and aggregation from fixture lines; a load test with a known artificial delay gives the right percentiles.
- Status: todo

### T07: Flow accounting and drift
- **Boundaries:**
  - **Collection:** the worker reads conntrack with accounting (netlink, `nf_conntrack_acct`) for flows through `br-vm` and its NAT egress.
  - **Aggregation:** per interval, aggregate by (source VM, destination IP:port, protocol) into bytes in and out, packets and open connections.
  - **Mapping:** flows map to VMs and services through placement and ports, and to externals by IP or by name through the DNS filter's log.
  - **Control plane:**
    - keeps a series, `getFlowSeries(since)`, and deduplicates flows seen by both workers;
    - marks each observed pair as `declared` or `undeclared` against the effective calls (T03).
  - **Nix:** turn on conntrack accounting in `worker/vmm.nix`.
- **Done:**
  - Two VMs talking show the right bytes and connection count.
  - Egress to an external system shows against it.
  - A call missing from the declarations comes out `undeclared`.
- **Verify:** unit tests on aggregation, mapping and drift with conntrack fixtures; a manual run with two example services.
- Status: todo

### T08: Worker inventory, hardware and power
- **Boundaries:**
  - **The worker reports, at a slow cadence (config):**
    - per VM: tap, MAC, IP, bridge;
    - per host NIC: name, driver, firmware, link speed, MAC (sysfs plus the ethtool ioctl);
    - DMI BIOS vendor, version and date;
    - CPU model and cores;
    - disks with size, plus SMART health when `smartctl` exists;
    - LLDP neighbour per NIC when `lldpd` exists (`lldpcli -f json`);
    - power, from RAPL energy counters (`/sys/class/powercap`) or IPMI DCMI power readings when available (D8).
  - **Missing tools or sensors** produce "unknown", not errors.
  - **Transport:** carried in the heartbeat and exposed in `getTopology` and a power series.
  - **Nix:** optional `lldpd` and `smartmontools` in the worker module.
- **Done:** worker-1 and the QEMU worker-2 report their inventory, and power shows on worker-1 (unknown on QEMU).
- **Verify:** unit tests parse sysfs, powercap and lldpcli fixtures; a manual run on both workers.
- Status: todo

### T09: Network devices (optional, D7)
- **Boundaries:**
  - **Config:** platform config lists routers and switches. SNMP v2c/v3 credentials come from a file, never as plain text in Nix.
  - **Polling:** the control plane polls interfaces (speed, status, octets, errors), `sysDescr` (firmware) and LLDP-MIB neighbours, and exposes them in `getTopology` and a series.
  - Nothing runs when no devices are configured.
- **Done:** one device simulated with snmpsim appears with its ports, linked to hosts through LLDP.
- **Verify:** tests against snmpsim fixtures.
- Status: todo

### T10: Cost model (D8)
- **Boundaries:**
  - **Inputs:** platform config gives, per machine, either a monthly price, or purchase price + lifetime + fixed monthly extras; plus an electricity price per kWh.
  - **Computation:** the control plane computes each machine's monthly cost as the fixed part plus measured average power (T08) × the electricity price, spreads it over each VM's reserved vCPU and memory, and adds it to `getTopology` per VM.
  - **Totals:** per service, app, project and group, summed in the console.
- **Done:**
  - A fully reserved machine's VMs add up to the machine's cost.
  - Machines without a price show "—".
  - The power share changes with measured power.
- **Verify:** unit tests on the cost split and power averaging.
- Status: todo

### T11: Incidents
- **Boundaries:**
  - **Opening and resolving:** the control plane opens an incident when a service turns unhealthy or a VM goes missing or failed for longer than a threshold (config), and resolves it on recovery.
  - **Contents:** id, start, end, cause, affected service, owner group, and on-call from the directory.
  - **Persistence:** kept with the events.
  - **Reads:** `getIncidents(open, since)`.
  - **Not here:** paging integrations are a later plan.
- **Done:** stopping an example service opens one incident naming its owner group and on-call; restarting it resolves the incident.
- **Verify:** control-plane tests on the state machine; a manual stop and start.
- Status: todo

### T12: Console atlas server
- **Boundaries:**
  - **Module:** `console/src/atlas/`, a `Master` client and graph builder that follows repohub's `adapters/cluster` pattern.
  - **Graph builder (D1):**
    - nodes per unit (VM, platform part, external, network gear);
    - links from declared calls and routes;
    - observations attached to links (spans, flows, requests), with undeclared pairs as their own links;
    - per-link pairs and hop routes from the inventory: VM eth0 → tap → bridge → host NIC → switch port → peer;
    - the derived zones;
    - effective facts with provenance;
    - the directory.
  - **Endpoints:** `GET /api/atlas` returns a snapshot; the existing SSE stream gains `atlas` delta events.
  - **Unchanged:** the log sources and existing pages stay.
  - **Config:** `master_addr` in the console TOML and `nix/modules/console.nix`.
- **Done:**
  - With the control plane and two workers, `/api/atlas` returns the placed example services, their declared links, observations and metrics.
  - SSE deltas follow publishes and health changes.
- **Verify:** console unit tests on the graph builder from fixtures; `curl` against the dev cluster.
- Status: todo

### T13: Atlas page: canvas, layout, selection
- **Boundaries:**
  - **Files (D2):** `console/assets/atlas/` as ES modules: `graph.js` (aggregation per level and group, collapse), `layout.js` (flow and radial), `canvas.js` (pan, zoom, fit, minimap, drawing only what is on screen), `select.js` (cards, link hit areas, groups, click versus drag), `inspect.js` (the three inspectors, with source tags and provenance), `query.js`.
  - **Page:** it becomes `/`, and the old message map moves to `/messages`.
  - **Look:** Ledger tokens (`ui/`), dark theme.
  - **Prototype parity:** match `Atlas.dc.html` for detail levels, grouping, card colour, connection layers, layout, pins, collapse, selection highlights, read-only inspectors, the query tokens (including `undeclared`/`declared` and `tag:`) and the answer line.
- **Done:**
  - Every interaction in the spec's "Layout", "Selection and inspectors" and "Query bar" sections works on live data.
  - 1000 generated VMs at App level pan at 60 fps on a mid-range laptop, and VM level inside one group stays responsive.
- **Verify:**
  - Puppeteer script: load, select a card, a link and a group, query, collapse, drag; no JS errors.
  - A perf trace on the generated 1000-VM fixture.
- Status: todo

### T14: Overlays, link labels, declared and observed links
- **Boundaries:**
  - **Overlays:** all 12, with the spec's channels, option panels and legend, stackable.
  - **Link labels:** each field, and "label every link".
  - **Link styles:** declared links drawn first, stats on top, undeclared links dotted with their tag and a drift list. "Add to declarations" shows the Nix to add.
  - **Data:** overlays show only data the server sends. When a source is missing, the overlay says so instead of inventing values.
- **Done:**
  - Every overlay turns on and off independently, and combinations render without conflict.
  - The prototype's checks hold on live data (latency + data flow + owners; incident blast radius; attack paths with weak hops; an undeclared call).
- **Verify:** puppeteer toggles each overlay and pairs of overlays; screenshot review.
- Status: todo

### T15: Views and the view builder (D5)
- **Boundaries:**
  - **Built-in views:** Topology, C4 (four levels), Physical and Cyber range.
  - **Mine:** the menu, save current, and the builder with live preview and the Nix preview text.
  - **Storage:**
    - shared views are read from `console.views` in platform config (the Nix module writes them into the TOML);
    - personal views go to the console's SQLite store, with share scopes naming directory users and groups.
- **Done:**
  - Built-in views match the spec.
  - A view built in the UI survives a restart.
  - A view declared in Nix appears for everyone.
  - The builder's Nix text, pasted into config, reproduces the view.
- **Verify:** console store tests; a Nix module evaluation of a declared view; a puppeteer round trip.
- Status: todo

### T16: Console login and audit (D6)
- **Boundaries:**
  - **Login:** the console logs users in against the directory (T02). The method follows repohub's access model; settle the exact mechanism in this task with the user if repohub's doesn't fit.
  - **Sessions:** HTTP sessions.
  - **Audit log:** an append-only store recording who, what, target, parameters, result and time, viewable in the console.
  - **Without login:** the atlas stays read-only.
- **Done:** only logged-in users with the right group see command buttons, and every command attempt (allowed, denied or failed) is audited.
- **Verify:** console tests on sessions, authorization and audit; manual login and logout.
- Status: todo

### T17: Commands
- **Boundaries (after T16):**
  - **The catalogue per target, as in the spec:**
    - existing worker RPCs: logs, pause, resume, delete or recreate, snapshot;
    - new control-plane RPCs: cordon, drain, roll back (publish a stored generation from T04), pause all;
    - new worker RPCs: restart a service (through `service_runtime`, DS-T09), packet capture for N seconds on a tap (bounded size, downloadable), and throttle or block a flow (nftables rules on the tap, with expiry);
    - "trace a request" uses `getTrace` (T06);
    - deep links where Procurator doesn't own the action: runbooks, paging.
  - **Danger confirmation:** dangerous commands confirm by name.
- **Done:** each command runs against the dev cluster and shows its result and audit entry. Throttle and block expire on their own, and rollback restores the previous generation.
- **Verify:** RPC tests per new command; a manual run of each command from the UI.
- Status: todo

### T18: Validation and cleanup
- **Boundaries:**
  - **Full run:** platform up with `pcr-test`, the python-server example plus a second example service that calls it (logging spans, with one deliberately undeclared call), and the atlas exercised end to end.
  - **Context, rewritten to current state:**
    - `console/console.md`;
    - `specs/console-atlas.md` (built versus planned);
    - `specs/directory.md`;
    - `context-map.md`;
    - `decisions/README.md`.
  - **Leftovers:** remove the old console map code that the atlas replaced. Delete this plan when every task is done.
- **Done:**
  - `cargo test` and clippy `-D warnings` pass for the touched crates.
  - Puppeteer suite green.
  - `nix flake check` passes where available.
  - Context and code have no drift.
- **Verify:** record test counts and command outputs here.
- Status: todo
