# Console (as built)

Web UI that shows the cluster live: one page, the atlas. Its heartbeats,
platform calls and service logs come **only from the logs the services
already write** (the log model); VM journals from the worker that runs them
(`readLogs`); the map itself (`src/atlas/`) from the control plane's
`Master` RPC. Without `[access]`
it is read-only and anonymous; with it, users log in and command attempts are
audited (`src/access/`).
Log convention:
`specs/log-events.md`. User-facing doc: `console/README.md`.

## Decisions (agreed with the user)
- Read-only until login: anonymous visitors only read. Commands need a
  logged-in user of a `command_groups` group (D6); every attempt is audited.
- Log model: data only from parsing each service's own `tracing` JSON logs.
  No shared telemetry crate, no logs pushed to the control plane. The map
  reads the control plane instead (`../decisions/console-atlas.md`).
- No stored history. A bootstrap read-back at startup rebuilds current state
  from the periodic state lines; the last lines of each source are kept in
  memory and answered once to a page that opens (the user, 2026-12-20).
- Logs and heartbeats live in the atlas, not on pages of their own (the
  user, 2026-12-20): a drawer under the map and the inspector's Logs tab.
  Platform traffic (the orchestrator's own calls) and app traffic are
  separate layer groups.
- Reading a VM's journal is a read, not a command (the user, 2026-12-20):
  anyone without `[access]`, any logged-in user with it; not audited.
- Log source is a per-service config knob: `file` (manual runs, one machine),
  `journal_gateway` (systemd-journal-gatewayd per host), `journal_local`
  (`journalctl -f`).
- Frontend as simple as possible: embedded HTML/CSS/one vanilla JS file.
- No tests on the JSON shape of the traces. Drift shows up as unparsed lines
  on the Sources page; bump `log.schema` on breaking changes.
- journal-gatewayd has no auth: accepted for now (trusted network).

## Service side (what writes the lines)
- **Logging setup:** `control_plane/src/logging.rs`, `worker/src/logging.rs`.
  Config `log` section: `format` `json|pretty`, optional
  `file {path, rotation never|daily}`. Stdout is synchronous, file writes are
  non-blocking (`tracing-appender`, guard kept in `main`).
- **Message lines:** `control_plane/src/msglog.rs`, `worker/src/msglog.rs`.
  A `Msg` drop guard logs one line per RPC with from/to/method/outcome/
  latency. The callee logs; the caller logs only when the callee isn't ours
  (Cloud Hypervisor) or on transport/connect failure. Servers keep the peer
  address per connection so `client:<addr>` endpoints are real.
- **Control plane state:** `Node::log_state()` on a ticker
  (`state_log_interval_millis`, default 10000) plus a `generation` change line
  on publish.
- **Worker state:** `heartbeat::run_state_log_loop` (heartbeat interval),
  independent of the control-plane connection. Host metrics from
  `worker/src/metrics.rs` (`/proc`), per-VM stats from `Handle::stats()`
  (CH: uptime, pid CPU/RSS, `vm.counters` for net/disk). Change lines:
  `vm_created`, `vm_start_failed`, `vm_deleted`, `reconciled`.
- **CH calls:** `vmm::ch` client `call(method, action, body)` logs `vmm`
  message lines.

## Console crate (`console/`)
- `src/config.rs` (TOML; options documented in `nix/modules/console.nix`): `http_addr` (default `127.0.0.1:8095`),
  `bootstrap_entries` (2000), `stale_after_millis` (15000), `sources`,
  `[atlas]` `refresh_millis` (5000) and `master_addr` (optional; the module
  defaults it to the local control plane's `addr` when one runs on the host)
  `[[sources]]` tables `{name, service: control_plane|worker:<id>, kind, <kind fields>}`
  (`kind`: `file` + `path`, `journal_gateway` + `url`/`unit`, `journal_local` + `unit`). `service` resolves the
  `self` endpoint.
- `src/sources/`: `file.rs` (tail, rotation check), `gateway.rs`
  (`Range: entries=:-N:` bootstrap, then resume from the last `__CURSOR`,
  backoff up to 30 s), `journal_local.rs`, `journal_entry.rs` (journal export
  JSON → line).
- `src/parse.rs`: strict convention parse, lenient fallback for plain lines.
- `src/model.rs`: single owner task. Machines/VMs from state lines, missing/
  orphan VM states, CPU % from `cpu_ms` deltas, staleness, VM pruning per tick.
  Message (call) and log lines are streamed only when live (older than
  `LIVE_SLACK_MS` = 2 s before start are not fanned out, so the bootstrap
  doesn't replay old traffic). Each source keeps its last 1000 log lines
  and, apart, 300 message lines (`BACKLOG`, `CALLS`), history included, as
  the JSON the stream sends (`Bytes`, shared with the broadcast); the HTTP
  layer asks for them over a channel (`Backlog::read`).
- `src/http.rs`: `/` and page routes serve one HTML shell; `/assets/app.js`,
  `/assets/app.css`, `/assets/atlas/<file>` (the atlas modules, embedded;
  404 for other names); `GET /api/model` snapshot; `GET /api/logs` (every
  source's kept message and log lines, one JSON array); `GET /api/atlas`
  snapshot; **one** SSE `/api/stream` with `state`, `message`, `log`,
  `atlas`, `lagged` events.
- `GET /api/logs/vm?target=vm:<key>&service=&after=` (`src/access/routes.rs`):
  a page of the VM's journal through the control plane's `getWorker` and the
  worker's `readLogs` (`operate/thread.rs` `ReadLogs`): `{entries: [{seq,
  at_us, unit, priority, message}], next, dropped}`; no `after` reads the
  newest 200. Open without `[access]` (`Gate::Open`), logged in with it
  (`Gate::Login`). The command thread now always runs when `master_addr` is
  set (it serves this read); commands are still mounted only with login.
  Each read dials the control plane, like a command.
- `src/atlas/`: a thread (`client.rs`, Cap'n Proto on a `LocalSet`)
  reads `getTopology`, `getClusterStatus`, `getDirectory`, and per scope
  `listGenerations` and `getPlan` (lines of that scope only) every
  `[atlas] refresh_millis`, redialing after any failure. `graph.rs` builds
  the snapshot (`model.rs`): cards (`vm:<key>`, `machine:<id>`,
  `ingress:<machine>`, `external:internet`; orphan VMs get their own card),
  links (Internet to each routing ingress; each declared route from the
  worker's ingress to the VM, with the ingress counters summed over the
  VM's paths and req/s from the previous read; hops ingress, bridge, TAP,
  VM IP, only those known; each call between VMs, from the topology's
  declared `calls` and the called VM's `<service> <- <caller vm>` counters,
  which the route links leave out; a counted call no file declares is a
  link with `declared` false), groups (project scope, machine), drift,
  directory, history. Each fact carries `source` (`declared`, `observed`).
  Every change goes out as one `atlas` event (`delta.rs`: cards and links
  added or changed by id, removed ids, the rest whole when it changed).
  Each service card carries its effective facts (name, value, layer) and
  tags from the topology. Links carry the latency histogram of their counters; the link panel shows
  p50/p95/p99 (bucket bounds since each VM started). Flows from conntrack
  become `flow` (VM to VM directly) and `external` links with bytes,
  connections and verdicts; undeclared ones are dotted. Machine cards carry hardware facts from
  the last inventory (cpu, bios, each nic with its LLDP neighbour, each disk
  with SMART, power source) and the power now from worker status. Network
  devices get `device` cards (ports, model, state) and `wire` links
  to the machines LLDP names. The platform: a `control_plane` card
  (address, workers connected) and a `console` card (the connection the
  control plane logs as `client:<addr>`), with `control` links from each
  machine (observed when connected; a worker never seen draws quiet) and
  from the console to the control plane; the map draws them before
  anything is published. Cost: VM and
  machine cards carry `cost` (the split) and `cost_monthly`; the card panel
  shows one card's split or the sum of several, the group summary the sum
  of its VMs, also its declared data classes and worst p95. Open incidents
  (`getIncidents`) become `incident` facts on VM cards, listed in the
  owner panel.
- `assets/app.js`: the shell around the atlas, the only page (every path
  shows it; no navbar). It mounts the atlas, hands it the stream's `atlas`,
  `message`, `log` and `state` events, and holds the connection state and
  the login form.
- `assets/atlas/`: the atlas page at `/`, ES modules loaded by
  `index.html` (`main.js` mounts into the shell through
  `window.procuratorAtlas`).
  - **Graph** (`graph.js`): server cards become map nodes per detail level
    (Projects: one card per scope; Apps: per scope and service set; VMs;
    Services: VM cards with one row per service port, links attach to the
    port) and group (None, Project, Machine, Network = the machine's
    subnet, Owner = a directory team named after the project, Zone = DMZ
    for ingress, App tier for VMs, Management for machines; Internet and
    physical network always apart; spread apps in "several machines" or
    "several subnets"). Links aggregate per node pair and layer and keep
    their flows. Layers: app calls (`route`, `ingress`, `call`), physical
    (machine to what it hosts), platform control (`control`: workers and
    the console to the control plane; machine cards show with this layer
    or the physical one, grouped "Platform" with the platform cards unless
    the physical layer is on), and the spec's other layers, empty until
    their data exists. The left panel groups the toggles: Apps (app calls,
    database, queues, external APIs), Platform (platform control), Other
    (physical, telemetry). The layout puts the control plane one column
    after what connects to it.
  - **Live platform traffic** (`live.js`): `message` events (and the
    backlog's) map their `from`/`to` to cards (`cp` the control plane,
    `worker:<id>` the machine, the console's own `client:<addr>` the
    console card; other clients are counted as unmapped) and count per card
    pair and method: count, calls/min over 5 min, last call, p50/p95,
    failures with the last reason. `main.js` puts them on `control` edges
    (`edge.calls`, label `N calls/min`); every live call runs a dot along
    its link from caller to callee (1.2 s, red when failed). Machine cards
    carry a tag from the `state` snapshot: `♥ N s` (age of the worker's
    last state line) or `stale N s`. A 500 ms tick refreshes edges, the
    drawer and, every second, the selected item's inspector (not while the
    user works in it). The server still marks a connected worker's link
    observed with zero counters; the calls say what crossed it.
  - **Logs** (`logs.js`): the selection's lines. Nothing selected: every
    source; control plane: `cp`; machine: `worker:<id>`; VM or app card:
    worker lines naming the VM plus the journal of the VM the card acts on
    (`pickVm`, polled every 2.5 s while shown, at most 2 per selection);
    link: both ends; group: its members, no journals; console card: each
    source's health (connected, error, lines, unparsed, last line). Call
    lines show as dim lines of the service that logged them. A card whose
    source is missing or failing says so. The drawer (top-bar "Logs",
    under the map) has a level floor, a text filter and pause, and keeps
    the newest 500; the card's Logs tab shows 40 lines, links and groups
    a Logs section of 8. The backlog (`/api/logs`) loads once at mount.
  - **Layout** (`layout.js`): flow (longest-path depth from the Internet;
    cards without links sit with their group; groups packed per depth rank,
    wrapping into columns; columns of over 24 cards wrap) or radial (rings
    by hops from the selected card or the Internet). Pins per level win.
  - **Canvas** (`canvas.js`): 2D canvas; draws only what is on screen and
    only on request; compact cards (name and status dot) below zoom 0.45;
    link labels (protocol and port number, req/s when measured) from zoom
    0.8, on "label every link", on hover, on the selection and on query
    matches; undeclared links dotted; minimap with the viewport, click or
    drag to move. Colours from the Ledger tokens.
  - **Input** (`select.js`): a press that moves under 4 px is a click; cards
    win over links (8 px hit band, or the label), links over groups (header
    or empty space inside; the header's right end collapses). Dragging a
    card or a group header moves and pins it; dragging elsewhere pans; the
    wheel zooms at the cursor; Escape clears the selection.
  - **Inspectors** (`inspect.js`): card (Overview with a Heartbeat section
    on machines: last state line, live or stale, host memory, load, VMs;
    Links, Logs, Hardware, Owner), link (Flow, Latency, Security, Route
    with hops per flow, Logs; a platform link: Calls per method,
    Connection, Logs), group (Summary, traffic across the boundary,
    machine or project facts, members, inbound, outbound, Logs, Collapse);
    nothing selected shows live generations, convergence and drift. Every value is tagged `declared`,
    `observed` or `directory`.
  - **Query** (`query.js`): `upstream:` `downstream:` `near:` `path:a>b`
    (`*` for any), filters `owner:` `status:` `kind:` `on:` `port:` `auth:`
    `project:` (exact name) `data:` `change:` `tag:`, `undeclared` and
    `declared`, plain words on names; one answer line; non-matches fade or
    hide, and "fit" then fits the matches.
  - **Facts** (from each service's effective facts and tags):
    `owner:` the owner fact's directory team, else the project's team (also
    the Owner grouping and the Owner tab, which names the layer); `auth:`,
    `data:` (each class), `tag:`; Zone grouping by the `zone` fact; card
    inspector rows per fact tagged `declared · <layer>`, weak auth
    (`none`, `password`, `public`) flagged; a route or call link's Security
    section shows the target service's auth and data classes, which also
    drive `path:` weakest hops.
  - **Settings** (level, grouping, card colour, layout, layers, pins,
    collapsed groups, query, environment) persist in localStorage
    (`procurator.atlas`); "Re-layout" drops pins and collapses. The view
    fits on every layout change until the user pans or zooms.
  - Overlays (`assets/atlas/overlays.js`): the 12 pills under the top
    bar (default traffic and health), stackable; `overlay()` gives the canvas
    per link width, colour, dark base, halo and moving dots, per card tags,
    status dot, amber border, glow (open incident) and dashed outline
    (depends on one), per group header text (cost, on-call), and the left
    panel's options (slowest links, data classes, cost per team, change
    against previous / oldest kept / pending plan, removed VMs) plus "Overlay
    data" naming each active overlay's missing source. Change reads
    `history[].diffs` (`getDiff` from every other kept generation to the
    current one, cached in the atlas thread) or `history[].plan`. Load is the
    CPU share between two refreshes. Card colour adds Auth, Change, Cost,
    Data. Link labels: "label every link" and the fields req/s, bit-rate
    (conntrack bytes between refreshes), p95, error rate, auth, interfaces
    (taps), route (`br`, `a ⇄ b via device`, `n routes`); slow or
    failing links keep their label at any zoom while latency or errors is
    on. Declared links draw first, undeclared ones dotted on top with an
    `undeclared` label prefix, listed as drift; their inspector shows the
    `calls` Nix to add. `procuratorAtlas.stats().overlay` and `label(id)`
    serve scripted checks.
  - Views (`views.js`): the dock under the map holds Topology, C4 (with
    its levels Context, Container, Component, Deployment), Physical and Cyber
    range, and "Mine". A view is the config form (`detail`, `groupBy`,
    `cardColour`, `layout`, `overlays`, `linkLabels`, `layers`, `filter`,
    lower-case ids; label aliases `rate`, `iface`); applying one sets the
    base picture and adds its overlays to those on (`settings.view` names it:
    built-in id, `shared:<name>`, `mine:<id>`, `builder`). C4 sets
    `notation`: cards say PERSON · USERS (the Internet), SOFTWARE SYSTEM,
    CONTAINER · <port names>, COMPONENT, CONTAINER INSTANCE, DEPLOYMENT NODE,
    EXTERNAL SYSTEM; links start with "Uses". Cyber range filters
    `path:internet>*` for its answer line. "Mine" lists config views (for
    everyone, anonymous included) and the user's own plus those shared with
    them, has "Save current" (name, share) and "Build a view…": the builder
    takes over the left panel, previews on the map live (overlays exact),
    prints `services.procurator.console.views."<name>" = { … };`, saves, or
    cancels back to the previous settings. `procuratorAtlas.stats().settings`
    and `kind(id)` serve scripted checks.
  - Commands (`commands.js`): each inspector's target (the card's VM,
    with a picker when it holds several; the machine; a link's VM end against
    its peer; a project group's scope) gets its catalogue: buttons with their
    fields, a confirm-by-name form for dangerous ones, "Preview plan" before
    rollback (rollback stays disabled until that generation was previewed),
    the answer under its command, a capture downloaded as pcap. A map refresh
    doesn't re-render the inspector while focus is in a command field. Team
    groups (group by owner) show on-call contacts and runbook links.

### Login, sessions, audit (`src/access/`)
- **Mechanism (repohub's model):** `console <config> token <user> [label]`
  (Nix: `procurator-console-token`, run as root) prints a 64-hex token once;
  the store keeps its SHA-256. `POST /api/login {token}` checks the token and
  that the user is in the directory the control plane serves (the atlas
  thread publishes it on a watch channel), then sets `procurator_session`
  (`HttpOnly; SameSite=Strict; Path=/; Max-Age`, `Secure` when
  `secure_cookie`). Session ids are also stored as digests; they expire after
  `session_hours` and survive a console restart.
- **Same-site guard:** login, logout, commands and view changes need
  `X-Procurator: 1`; a cross-site form cannot send it.
- **Re-checked on every request:** a user dropped from the directory loses
  access at the next refresh (403 `not in the directory`).
- **Commands:** `POST /api/commands/<name> {target, parameters}`. Allowed for
  members (nested groups included) of `command_groups`. `src/operate/`:
  `catalogue.rs` resolves the name and target against the current atlas
  snapshot (`vm:<key>` → worker, scope and VM; `machine:<worker>`;
  `scope:<project>/<environment>`; a link's peer node → its `ip` fact) and
  checks `parameters.confirm` for dangerous ones; `thread.rs` runs the call
  on its own thread (Cap'n Proto is `!Send`), dialing `[atlas] master_addr`
  per command with a 90 s limit. Worker calls go through the control plane:
  `getWorker(id)` returns the capability the worker registered, so the
  console never dials a worker. Answers: 200 `ok: …`, a pcap attachment
  (`application/vnd.tcpdump.pcap`), 400 `refused: …` (unknown command,
  wrong target, bad parameter, not confirmed), 502 `failed: …` (the
  control plane's or worker's error), 503 without a control plane. The
  rollback preview is `listGenerations` + `getPlan` on that generation's
  file, keeping the scope's own steps (other scopes' pending steps are
  counted, not listed). The audit line is the answer's first line.
- **Audit log:** SQLite table `audit` (at, user, action, target, parameters,
  result); UPDATE and DELETE raise through triggers. Every attempt is logged:
  allowed, denied (`denied: not logged in`, user `anonymous`; `not in a
  command group`; `not in the directory`) or failed. `GET /api/audit?limit=`
  (logged-in users; no page shows it).
- **UI:** the app bar holds the login form or the user's name and Log out.
  `window.procuratorMe` (`{login, user, groups, commands}`) and the
  `procurator-me` event let the atlas inspector show commands only to a
  command group, "Log in to run commands" otherwise.
- **Store:** `[access] db`, default `/var/lib/procurator-console/console.db`
  (`StateDirectory`, 0700). The service runs as a static
  `procurator-console` user (was DynamicUser) so the token tool can open the
  same file with `runuser`.
- **Views store:** `GET /api/views` answers `{shared, mine}`: `shared` from
  `[access] views` (`{name, settings}`, settings as JSON text), `mine` the
  user's own views plus others' shared `everyone` or `team` (`team`: the
  owner's groups when saved, matched against the reader's groups, nested
  included). `POST /api/views {name, share, settings}` upserts by owner and
  name (`share` me, team, everyone; name 1 to 80 characters);
  `DELETE /api/views/<id>` only the owner's. Without `[access]`, `mine` is
  empty and nothing saves.

## Nix
- `nix/modules/console.nix` (`services.procurator.console`): `settings` is the
  TOML (`settings.sources` = the flat source tables). User
  `procurator-console` in the `systemd-journal` group. `access.enable` adds
  the `[access]` defaults (`session_hours` 12, `command_groups` [],
  `secure_cookie` false) and `procurator-console-token`; `views` (attrs of
  view settings) become `access.views`.
- A host read through `journal_gateway` sets NixOS' `services.journald.gateway.enable` and opens port 19531.
- Package `console`: the crane build in `nix/packages.nix`, set as the module's `package` by `nixosModules.default` (no default in the module). No Nix eval test in the repo.

## Verified
- `cargo test`: control_plane 38, worker 79, console 13. Clippy `-D warnings`
  clean for the three crates.
- Manual e2e: real CP + worker logging to files; real journal-gatewayd
  (incl. disconnect + cursor resume); Chromium via puppeteer (map pulses,
  feeds update, no JS errors, repeated reloads don't stall).
- Heartbeats and logs in the atlas (2026-12-20): this tree's console on
  `127.0.0.1:8096` with the host's sources, puppeteer-core + nixpkgs
  Chromium, 25 s: worker-1 → control plane labelled `12 calls/min`, its
  inspector `heartbeat` p50 0.1 ms, no failures; worker-1 card `♥ 0 s` and
  Heartbeat section; drawer lines for all, worker-1, control plane (calls);
  console card lists the three sources with worker-2's `cannot reach
  gateway`; layer groups Apps, Platform, Other; Platform off leaves no
  platform link; no JS errors. `/api/logs/vm` answers 400 for a VM not on
  the map.
- Not done: building `console` through Nix/crane, `nix flake check`.

## Lessons
- Three SSE streams per page exhausted Chrome's six HTTP/1.1 connections per
  host after two reloads, stalling the page. Hence the single merged stream.

## Known gaps / next
- **App requests between services** move on the map only when a deployed
  app has traffic (ingress counters, spans, conntrack flows); with no VM
  deployed (the host on 2026-12-20) only platform links move. The VM
  journal read has not run against a real VM yet (needs
  `../plans/deploy-and-atlas.md` R01).
- **Stale worker card** was not checked by stopping worker-1 on the host;
  worker-2 (never seen) shows no tag.
- **worker-2 logs:** its `journal_gateway` source (`127.0.0.1:19532`)
  fails when the QEMU worker is not running.
- **Inside-VM data:** deferred; to discuss with the worker's VM
  logs (ideas: failed/restarting units, guest service logs, boot health via a
  guest journal-gatewayd).
- **Deployment units** aren't published, so every VM is "ungrouped". Units
  (a "master" flake grouping service flakes deployed together) are a
  separate plan.
- CH `vmm` lines carry the factory-minted VM id, not the desired key: the map
  draws them on the machine's VMM anchor, the VM page doesn't list them.
- No auth/TLS on the console (loopback by default) or on journal-gatewayd.

