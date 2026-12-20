# Plan: heartbeats and logs in the atlas, from the data the console already has

The user, 2026-12-20:
- "I can't see the heartbeats or logs."
- Put them in the atlas directly; do not restore the old log pages.
- No new data collection: show what is already collected.
- Platform traffic (the orchestrator's own calls) and app traffic in separate layers.
- See the logs of every machine or component that has logs.

Status: T01 done; T02 next.

## Why they are missing
984f279 deleted the log pages (Messages, machine/VM/unit pages, Sources; ~950 lines of `assets/app.js`) and the atlas had no replacement. The data kept flowing. Checked on the host 2026-12-20 (console on 6a45610):

| Data | Where it is now |
|---|---|
| Control plane log, worker-1 log | Sources connected (3 175 and 5 238 lines), `log` events on `/api/stream` |
| Heartbeats and other platform calls (`getTopology`, `getClusterStatus`, execute…) with method, from, to, outcome, latency | `message` events on `/api/stream` (from `msglog.rs`) |
| Worker status (healthy, age of last state line, host memory/load) | `state` events and `/api/model` `workers` |
| Source health (connected, error, lines, unparsed, last line age) | `/api/model` `sources` |
| VM/service app logs | worker `readLogs`, reached only by the VM inspector's `logs` command |

- `assets/app.js` handles only `atlas` events, so `log`, `message` and `state` are dropped in the browser.
- `src/atlas/graph.rs` `platform_cards` writes the `control` links with `Observed::new(0, …)`.
- worker-2's log source fails (`cannot reach gateway`, `127.0.0.1:19532`): the QEMU worker is not running. This is a host issue, not code.

## Target
- **Platform and Apps layers:** the left panel groups the layer toggles into Apps (App calls, Database access, Queues, External APIs), Platform (Platform control) and Other (Physical network, Telemetry). Named Platform/Apps because "External APIs" is already an app layer.
- **Platform links from `message` events:** `heartbeat`, `register`, `status`, `rpc`, `publish` and `vmm` kinds map to the link between their `from` and `to`:
  - `worker:<id>` → the machine card;
  - `cp` → the control plane card;
  - `client:<console addr>` → the console card.
  
  Each link shows the last call, calls/min per method, latency and failures, from a rolling window kept in the browser. A dot travels the link per call; failures are red. The traffic, latency and errors overlays read these numbers.
- **Machine cards:** the `state` worker facts: last heartbeat age (`age_s`), healthy or stale, host memory and load.
- **Logs per component:** the selection's logs in the atlas, from the `log` events (origin `cp`, `worker:<id>`):
  - nothing selected: all;
  - control plane, machine: its own lines;
  - link: both ends;
  - VM or service row: `readLogs` (the existing `logs` call);
  - console card: source health from `/api/model` `sources`.
  
  Level and text filter, pause. A card without a source says so.

## Decisions (the user, 2026-12-20)
- **D1, backlog:** the server keeps the last N lines per source (`model.rs`; the lines are already read and parsed) and serves them once when the page opens; live lines follow.
- **D2, where logs show:** both. A short tail in a "Logs" tab of the inspector (card, link, group), and a button that opens the full drawer under the map. The drawer follows the selection and shows all sources when nothing is selected.
- **D3, who reads VM and service logs:** a read, not a command. It follows the console's read rule: anyone when the console has no `[access]` (the host today, where command routes are not mounted), any logged-in user when it has one. No command group needed.
- **D4, platform links:** a dot per call (red on failure), plus calls/min per method, last call and latency on the link and in its inspector. Worker cards show the age of their last heartbeat and go stale.

## Tasks

### T01: Feed the atlas the events it drops
- **Boundaries:**
  - `assets/app.js` forwards `message`, `log` and `state` events and the `/api/model` snapshot to `window.procuratorAtlas`;
  - `assets/atlas/main.js` keeps them in bounded buffers (per link, per origin).
- **Done:** `procuratorAtlas.stats()` shows heartbeat counts per worker and log counts per origin on the host.
- **Verify:** browser on the host; no JS errors; one stream per page.
- **Status:** done 2026-12-20. `assets/atlas/live.js` keeps platform calls per card pair and method (count, calls/min over 5 min, last call, p50/p95, failures), 1000 lines per origin, the last `state` snapshot; `app.js` forwards `message`, `log`, `state`; `procuratorAtlas.stats().live` summarises. Evidence: this tree's console on `127.0.0.1:8096` with the host's sources, headless Chromium for 25 s: 27 messages, 5 heartbeats from `machine:worker-1`, 55 log lines from `worker:worker-1`, 18 state snapshots, pairs `machine:worker-1|platform:control-plane` and `platform:console|platform:control-plane`, no JS errors. 12 messages unmapped (other clients, e.g. the host's own console on 8095). `cargo clippy -p console -D warnings` clean.

### T02: Platform layers and live platform links
- **Boundaries:**
  - `assets/atlas/graph.js` `LAYERS` gets a group;
  - `main.js` groups the toggles;
  - endpoint → card mapping as in Target;
  - `canvas.js`/`overlays.js` draw dots and numbers on `control` links;
  - `inspect.js`: the link inspector lists methods with count, last call and latency, and failures with reason;
  - machine cards get the `state` facts;
  - `graph.rs` stops writing zero `Observed` on `control` links (the browser fills them).
- **Done:**
  - with Platform on, worker-1 ↔ control plane pulses at the heartbeat interval and its inspector shows heartbeat count, last call and latency;
  - the console link shows `getTopology` and the other reads;
  - stopping worker-1 turns its card stale and its link quiet;
  - with only Apps on, no platform link shows.
- **Verify:** `cargo clippy -p console -- -D warnings`, `cargo test -p console`; host check as above.

### T03: Logs in the atlas
- **Boundaries:**
  - `assets/atlas/logs.js` (new module) shows the selection's lines per Target, below the map;
  - VM and service rows: a read route (D3) over the existing worker call (`src/operate/thread.rs` `logs`, `readLogs` through `getWorker`), polled with `after`;
  - backlog in `model.rs` (D1) and one route answering it per source;
  - the inspector's Logs tab and the drawer (D2).
- **Done:**
  - selecting worker-1 or the control plane shows their lines live;
  - the console card shows each source's health (worker-2's error shows);
  - the python-server VM shows `hello`'s lines (needs `deploy-and-atlas.md` R01).
- **Verify:** clippy and tests for `console`; host browser check.

### T04: Validation and cleanup
- **Done:**
  - clippy `-D warnings` and tests for `console`;
  - update `../console/console.md` (the atlas reads the log model again; layers grouped), `console/README.md`, `../specs/console-atlas.md` (Platform/Apps layers; logs per card), `../context-map.md`;
  - delete this plan.
