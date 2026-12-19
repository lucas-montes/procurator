# Console (as built)

Read-only web UI that shows the cluster live. The log pages are built
**only from the logs the services already write**; the atlas data (`src/atlas/`,
plan T19) is read from the control plane's `Master` RPC. It performs no
actions.
Log convention:
`specs/log-events.md`. User-facing doc: `console/README.md`.

## Decisions (agreed with the user)
- Read-only: "the console does nothing, only shows information".
- Log pages: data only from parsing each service's own `tracing` JSON logs.
  No shared telemetry crate, no logs pushed to the control plane. The atlas
  reads the control plane instead (`../decisions/console-atlas.md`).
- Real-time only, no history. A short bootstrap read-back at startup rebuilds
  current state from the periodic state lines.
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
  Messages and logs are live only (older than `LIVE_SLACK_MS` = 2 s are not
  fanned out, so the bootstrap doesn't replay old traffic).
- `src/http.rs`: `/` and page routes serve one HTML shell; `/assets/app.js`,
  `/assets/app.css`; `GET /api/model` snapshot; `GET /api/atlas` snapshot;
  **one** SSE `/api/stream` with `state`, `message`, `log`, `atlas`, `lagged`
  events.
- `src/atlas/` (T19): a thread (`client.rs`, Cap'n Proto on a `LocalSet`)
  reads `getTopology`, `getClusterStatus`, `getDirectory`, and per scope
  `listGenerations` and `getPlan` (lines of that scope only) every
  `[atlas] refresh_millis`, redialing after any failure. `graph.rs` builds
  the snapshot (`model.rs`): cards (`vm:<key>`, `machine:<id>`,
  `ingress:<machine>`, `external:internet`; orphan VMs get their own card),
  links (Internet to each routing ingress; each declared route from the
  worker's ingress to the VM, with the ingress counters summed over the
  VM's paths and req/s from the previous read; hops ingress, bridge, TAP,
  VM IP, only those known), groups (project scope, machine), drift,
  directory, history. Each fact carries `source` (`declared`, `observed`).
  Every change goes out as one `atlas` event (`delta.rs`: cards and links
  added or changed by id, removed ids, the rest whole when it changed).
  Not yet: declared calls (T21), spans and flows (T23, T24), effective
  facts and zones (T22), hardware (T25).
- `assets/app.js`: client routing, SVG map with pulses per message kind,
  machine/unit/VM/sources pages, client-side filtering.

## Nix
- `nix/modules/console.nix` (`services.procurator.console`): `settings` is the
  TOML (`settings.sources` = the flat source tables). DynamicUser in the
  `systemd-journal` group.
- A host read through `journal_gateway` sets NixOS' `services.journald.gateway.enable` and opens port 19531.
- Package `console`: the crane build in `nix/packages.nix`, set as the module's `package` by `nixosModules.default` (no default in the module). No Nix eval test in the repo.

## Verified
- `cargo test`: control_plane 38, worker 79, console 13. Clippy `-D warnings`
  clean for the three crates.
- Manual e2e: real CP + worker logging to files; real journal-gatewayd
  (incl. disconnect + cursor resume); Chromium via puppeteer (map pulses,
  feeds update, no JS errors, repeated reloads don't stall).
- Not done: building `console` through Nix/crane, `nix flake check`.

## Lessons
- Three SSE streams per page exhausted Chrome's six HTTP/1.1 connections per
  host after two reloads, stalling the page. Hence the single merged stream.

## Known gaps / next
- **Inside-VM data (plan T15):** deferred; to discuss with the worker's VM
  logs (ideas: failed/restarting units, guest service logs, boot health via a
  guest journal-gatewayd).
- **Deployment units** aren't published, so every VM is "ungrouped". Units
  (a "master" flake grouping service flakes deployed together) are a
  separate plan.
- CH `vmm` lines carry the factory-minted VM id, not the desired key: the map
  draws them on the machine's VMM anchor, the VM page doesn't list them.
- No auth/TLS on the console (loopback by default) or on journal-gatewayd.

## Overview, placement, VM origin (2026-12-01)
- **Needs attention** (overview): machines silent or never seen, and every VM not `running` (`missing`, `failed`, `orphan`…), longest first, with time in state.
- **Placement** (`/placement`, replaces Units): per machine, whether it is up to date (every desired VM running, nothing else) and each VM with state, time in state, desired, IP, CPU, memory.
- **VM page:** "For" (time in state) and "Deployed by": its scope's current generation and revision, from the `deployment` state lines.
- **Model:** the `cluster` state line carries `repo` and `run` (`../specs/log-events.md`); each VM keeps when its status changed, each desired key when it became desired (`state_age_s` in the snapshot).
