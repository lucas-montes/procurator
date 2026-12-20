# Console atlas: the cluster map

Status: built (the user approved the design on 2026-12-15, "this is perfect"): topology, directory, `/api/atlas` with SSE deltas, the page (levels, grouping, card colour, layers, flow and radial layout, pins, collapse, selection, inspectors, query), overlays, views with the dock and builder, login and audit, and the commands marked built below. Architecture choices (accepted): [../decisions/console-atlas.md](../decisions/console-atlas.md).

Interactive prototype (canvas page "v7 — atlas", board `Atlas.dc.html`): https://claude.ai/artifact/WrdXarK2o1KWc4tzJiDxxp. The prototype uses invented data. Earlier pages on the same canvas (C4 diagrams, v3 cluster map, v5 question maps) are superseded by this design.

## What it is
The console's first and main page is one pannable, zoomable map of every component and every flow between them. Procurator lays it out automatically. You click anything to inspect it and act on it. One map answers many questions by stacking overlays, not by switching between pages.

Questions it must answer quickly (examples only, not a fixed list):
- Who owns this part, and who is on call?
- What are the service and domain boundaries?
- What requires auth, and which links are weak?
- Who can reach which data?
- Where is the incident, and what does it affect?
- What else is related to this service?
- What changed since the last generation?
- What does each part cost?
- How does traffic physically travel (interfaces, bridge, NIC, switch port, router)?

## Layout of the screen
| Area | Contents |
|---|---|
| Top bar | Environment, query bar, live generation |
| Overlay bar (under the top bar) | 12 toggle pills; any number on at once |
| Left panel | Current view (and its own settings), options for active overlays, detail level, group by, card colour, link labels, connection layers, layout, legend |
| Canvas | Groups, links, link labels, cards |
| Log drawer (under the canvas, "Logs" in the top bar) | The selection's logs (every source when nothing is selected): level floor, text filter, pause |
| Right panel | Inspector for the selected card, link or group |
| Bottom bar | Views dock (Topology, C4, Physical, Cyber range) and "Mine" (user views, builder) |
| Bottom right | Minimap, zoom, fit |

## Model shown on the map
- **Detail levels:**
  - Projects
  - Apps
  - VMs
  - Services + ports: each card lists its services with port and auth, and links attach to the exact port.
- **Kinds:** service, data store, queue, platform part (ingress, control plane), external system, the Internet, and network gear (router, switch).
- **Grouping:** none, project, machine, network (VM subnet), owner (team), or trust zone (DMZ, app tier, data tier, management). Internet, external APIs and physical network always form their own groups. An app spread over several machines falls in "several machines" or "several subnets".
- **Connection layers:** grouped Apps (app calls (HTTP/gRPC), database access, queues, external APIs), Platform (platform control: the orchestrator's own calls, live from the services' message lines, a dot per call, red on failure) and Other (physical network, telemetry).
- **Terms:** app, service, VM and project follow [deployment-schema.md](deployment-schema.md) and memory `service-app-vm-terms`.

## Layout
- **Automatic:**
  - **Flow layout:** columns by call depth from the Internet inward, with groups clustered and packed per depth rank.
  - **Radial layout:** rings by hop distance from the selection, or from the Internet when nothing is selected.
- **Changing it by hand:**
  - Drag a card or a whole group (by its header). Moves are pinned per detail level.
  - Collapse a group into one card.
  - "Re-layout" drops all pins and collapses.
- **Fit:** the view fits automatically when the layout changes, and stops fitting once the user pans or zooms.

## Selection and inspectors
Cards, links and groups are all selectable. A click selects and a drag moves, so the two don't conflict. A click on empty canvas clears the selection.

| Target | How | Inspector |
|---|---|---|
| Card | click | Tabs: Overview (state, load, replicas, cost, generation, data class, services and ports; a machine's heartbeat age, live or stale); Links (callers and callees, each opens the link); Logs (the card's newest lines: its service log, or the VM's journal; the console card: each log source's health); Hardware (VM NIC, tap, bridge, IP, hypervisor firmware, disk; host CPU, NIC, firmware, uplink, disks; or router/switch ports, firmware, neighbours, errors); Owner (team, on call, runbook, open incident). Commands by kind |
| Link | click the line (wide invisible hit area, hover glow and tooltip) or its label | A platform link: calls per method (count, rate, last call, latency, failures), then the connection and logs. Otherwise Flow: protocol, req/s, bit-rate (request/response), open connections, errors. Latency: p50/p95/p99. Security: auth, encryption, data carried. Route: each underlying flow hop by hop (VM eth0 → tap → br-vm → host NIC → switch port → … → peer). Logs of both ends. Commands: capture 30 s, trace a request, throttle, block |
| Group | click the header or empty space inside | Summary: members, health, cost, teams, data held. Traffic across the boundary: in, out, inside, worst p95. Details by group type: machine host, network bridge/NAT/DNS, project owner and declaration, team on-call, zone exposure. Inbound/outbound/member lists. Logs of its members. Commands by group type, collapse |

- **Highlights:**
  - A selected link lights up its two end cards.
  - A selected group lights up the links that cross its boundary.
- **Data source tags:** every inspector value is tagged with where it comes from:
  - `declared`: with its layer, e.g. `declared · service`, `declared · VM checkout`, `declared · tag internal-api`, `declared · cluster default`;
  - `directory`: from the directory (owners, on-call);
  - `observed`: measured;

## Overlays (stackable)
Each overlay draws on its own visual channel so that overlays combine without conflict. "Card colour" stays one separate choice: kind, health, owner, load, auth, change, cost or data.

| Overlay | Channel | Shows |
|---|---|---|
| Traffic | link width, moving dots | req/s (phys: Mb/s) |
| Health | status dot, amber border | healthy / degraded / missing / failed |
| Latency | link colour (green < 50 ms, amber < 250 ms, red) | p95 per link; option list: slowest links |
| Errors | link colour + dark base, card tag `5xx n%` | error rate |
| Data flow | link halo (PII pink, payments purple), card tag `◆ class` / `reaches class` | where classified data lives and who can reach it; option: classes |
| Cost | card tag `€/mo`, group header total | monthly cost from reserved resources; option list: per team |
| Change | card tag added/changed/removed, ghost cards for removed parts | diff of the live generation against a chosen one |
| Owners | card tag team, group header on-call | ownership |
| Auth | card tag `auth x`, link label auth | auth method per service and link |
| Incident | amber glow on failing cards, dashed amber outline on the blast radius | open incidents and what depends on them |
| Load | card tag `cpu n%` | CPU load |
| Attack paths | link halo (red where the hop has weak auth, blue dashed otherwise), card tags `◎ target`, `exposed :port` | paths from the Internet to classified data |

## Links: declared and observed
- **Declared links:** the base drawing is the calls declared in config (service, VM, tags and cluster settings), so the map is complete before any traffic flows.
- **Measured stats on top:** they appear wherever they exist:
  - request spans from app logs give req/s, errors and latency;
  - conntrack gives bit-rate and connections.
- **Declared but unmeasured links** show plainly, with "no data yet" in the inspector.
- **Undeclared links** (traffic measured with no matching declaration) are drawn dotted with an `undeclared` tag and listed as drift. The link inspector offers "add to declarations" (it shows the Nix to add) and "block".
- **Aggregation:** links are aggregated per node pair and kind, and each keeps its underlying flows for the route view.

## Link labels
- **Label contents:** the protocol and port, plus any chosen fields: req/s, bit-rate, p95, error rate, auth, interfaces and route.
- **Route field:** `br-vm@w-31` for traffic on one host, `w-31 ⇄ w-32 via sw-1` between hosts, or `n routes`.
- **When labels show:**
  - when zoomed in, or with "label every link" on;
  - on links that touch the selection or the query result;
  - on slow or failing links while their overlay is on.

## Query bar
Tokens combine; plain words match names.

| Token | Meaning |
|---|---|
| `upstream:x` / `downstream:x` / `near:x` | focus on what depends on x / what x depends on / direct neighbours |
| `path:a>b` (`*` for any) | everything on a path from a to b, with the weakest-auth hops listed |
| `owner:` `status:` `kind:` `on:<machine>` `port:` `auth:` `project:` `data:` `change:<kind or any>` `tag:` | filters |
| `undeclared` / `declared` | only links measured without a declaration / declared links with no traffic seen |

- Matching parts stay lit; the rest fades, or hides if the user chooses.
- A short answer line sums up the result, for example "6 components depend on gateway".

## Views
- **What a view sets:** the base picture (detail, grouping, card colour, layers, layout). Switching views keeps the overlays already on; a view may add a few.
- **Built-in views:**
  - **Topology**
  - **C4:**
    - Levels Context (projects), Container (apps), Component (services + ports) and Deployment (VMs by machine).
    - Cards in C4 notation: Person, Software System, Container with technology, external systems.
    - Links labelled "Uses · …".
  - **Physical:** VMs by machine, physical layer on, interface and bit-rate labels.
  - **Cyber range:**
    - Groups by trust zone, card colour by auth, attack paths and auth overlays on, and an answer line on reachable targets.
    - Exercises run on an isolated clone, never on production.
- **User views (Mine):** save the current state, or build one in the builder. The builder sets detail, group, card colour, layout, share scope (only me / my team / everyone), overlays, link labels, layers and filter. The map behind it previews the result live.
- **Stored as config:** a user view is stored as config:

  ```nix
  console.views."Payments on-call" = {
    detail = "vm"; groupBy = "machine"; cardColour = "health"; layout = "flow";
    overlays = [ "traffic" "health" "latency" "errors" "owner" "incident" ];
    linkLabels = [ "proto" "rate" "bitrate" "p95" "errors" "iface" ];
    layers = [ "http" "data" "external" ];
    filter = "owner:payments"; share = "team";
  };
  ```

## Commands by target
Built commands are marked; the rest are targets for later.

| Target | Commands |
|---|---|
| Service / VM card | built: logs (one service or all), restart a service, pause, resume, snapshot, back up disks, trace a request, recreate (danger) |
| External system | latency history, rotate credential (danger) |
| Network gear | port counters, LLDP neighbours |
| Link | built: capture (pcap, 1–60 s, 16 MiB), throttle (kB/s), block (danger), trace a request; throttle and block expire on their own (at most a day) |
| Machine (card in the physical view, or group by machine) | built: cordon, uncordon, drain VMs; later: firmware update, reboot (danger) |
| Project group (`project/environment`) | built: pause all, resume all, roll back (danger, the plan previewed first); later: deploy, logs |
| Network group | capture, firewall rules, DNS log |
| Team group (group by owner) | built: page on-call (the directory's contacts as links), runbooks; Procurator doesn't page |
| Zone group | audit exposure, start range exercise (danger) |
| Any group | collapse / expand |

Dangerous commands confirm by typing the target's name; the console checks it, not only the page. Commands need a logged-in user of `command_groups` (D6) and every attempt is audited.

## Data needed
`Status`: **have** = built and served; a note names the limit. Deployment data follows [../decisions/deployment-pipeline.md](../decisions/deployment-pipeline.md).

| Data | Used for | Source | Status |
|---|---|---|---|
| Projects, VMs, services, ports, routes, health/metrics endpoints, placement | nodes, levels, grouping, port rows | the deployment `Model` of each scope's current generation (control plane) | have |
| Labels on metrics, events and logs: identity (project, env, VM, service) + store paths; generation and revision resolved by the control plane | joining observations to nodes | worker + control plane label index | have |
| Directory: users, groups, memberships, on-call, contacts, runbooks | Owners, Incident, on-call, login, view sharing | platform config (Nix) → control plane, `Master.getDirectory` | have |
| Declared calls | declared links | `calls` edges in the `Model`, served through the ingress | have |
| Service facts: owner group, protocol and auth (per service, not per port), data classes, externals, zone, tags, **with provenance** | Owners, Auth, Data flow, Attack paths, zones, inspector | layered: cluster settings (defaults, tag definitions) → tags → VM → service, resolved by the `deployment` crate's `Settings::resolve` | have |
| Generation history per scope (Nix profiles), `diff` between generations, `Plan` previews | Change overlay, rollback | control plane | have |
| Topology read (placement, missing/orphan VMs, inventory: machine subnet, VM tap/MAC/IP/bridge) | the whole map | `Master.getTopology` | have |
| Effective facts with provenance in the topology | inspector, `owner:` `auth:` `data:` `tag:` queries, Owner and Zone grouping, link Security | `Master.getTopology` (`ServiceNode.facts`, `tags`) | have |
| VM state, health status, time in state | Health, Incident | worker heartbeat (state) and `metrics(since)` (health, from the worker's prober), pulled by the control plane | have |
| VM CPU, memory, net/disk counters; service CPU, memory, restarts | Load, inspector | worker `metrics(since)`, pulled by the control plane; `getVmSeries`; systemd accounting (history: `services` table, no read call yet) | have |
| North-south req/s, status codes by Host | Traffic, Errors on ingress links | worker ingress, `getRequestSeries` | have |
| Per-caller requests on call links (count, errors, latency sum and max) | Traffic, Errors on call links | worker ingress (caller by source address), `metrics(since)` | have (same worker only) |
| Ingress latency histograms | Latency on links | worker ingress | have |
| Request spans (OpenTelemetry-style log lines: trace and span ids, parent, service, peer, route, status, duration) | req/s, errors and p50/p95/p99 per caller → callee; "trace a request" | app logs → guest journal → vsock → worker, aggregated per interval; recent spans kept | have (`specs/request-spans.md`) |
| Flows: peer pairs, bytes, packets, open connections, egress | bit-rate, connections, **undeclared** links, external links | conntrack accounting on each worker's bridge and NAT, mapped IP:port → VM/service; DNS filter log for names | have (`specs/request-spans.md` Flows; names from DNS not yet) |
| VM NIC: tap, MAC, IP, bridge | Hardware tab, routes | worker inventory report | have (inventory, `getTopology`) |
| Host NIC model, driver, firmware, link speed; BIOS; CPU; disks + SMART; LLDP switch port | Hardware tab, Physical view, routes | sysfs, ethtool, DMI, smartctl, lldpd on the worker, in the inventory report | have (SMART unknown under the worker sandbox) |
| Power draw per machine | Cost | RAPL energy counters or IPMI DCMI, by the worker | have (RAPL needs `hardware.power`) |
| Router / switch inventory, ports, errors, firmware, LLDP neighbours | network gear cards | SNMP polled by the control plane from devices in platform config | have (`control-plane/node-state.md` Network devices) |
| Machine prices (monthly, or purchase + lifetime + extras) and electricity price | Cost | platform config | have (`control-plane/node-state.md` Cost) |
| Incidents (open/closed, affected, start, owner group) | Incident | derived by the control plane from health transitions; owner from the directory | have (`control-plane/node-state.md` Incidents) |
| Attack paths, blast radius, reachability, drift (undeclared links) | Attack paths, Incident, Data flow, link styling | computed from the graph | have (computed in the browser) |
| Saved views | Views | platform config `console.views` + console store | have |
| Logins, audit log | commands | console against the directory | have |

## Data path
```mermaid
flowchart LR
  dir[platform config<br/>directory, cluster settings, tags,<br/>prices, network devices, shared views] --> cp
  file[deployment file schema 3<br/>VM and service declarations + tags] --> cp[control plane<br/>generations, effective facts, topology,<br/>incidents, cost, SNMP poller]
  w[worker<br/>heartbeat: VM and unit status] --> cp
  cp -- "pulls on the worker capability:<br/>metrics, health, spans, flows,<br/>inventory, power" --> w
  snmp[router / switch] -.SNMP, optional.-> cp
  cp -- Master Cap'n Proto reads --> con[console server<br/>atlas graph, login, audit, personal views]
  con -- Worker / Master commands --> cp
  con -- /api/atlas + SSE --> ui[browser<br/>layout, rendering, interaction]
```

## Scale
- **Target:** 50+ machines and 1000+ VMs.
- **Opening view:** App level, so cards are apps, not VMs.
- **VM level and Services + ports** are meant to be used inside a group or behind a filter.
- **Zoomed out:** cards shrink to a name and status dot, and labels hide.
- **Large graphs:**
  - only what is on screen is drawn;
  - links are aggregated per node pair and kind, and each link keeps its underlying flows for the route view.
