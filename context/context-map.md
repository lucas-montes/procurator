# Context Map

Quick navigation for AI sessions working on Procurator.

## Core Context Files
- [overview.md](overview.md) - Project overview and current state
- [glossary.md](glossary.md) - Terminology and definitions
- [architecture.md](architecture.md) - System architecture (TODO)
- [patterns.md](patterns.md) - Coding patterns and conventions (TODO)

## Domain-Specific Context
- [control-plane/](control-plane/) - Control plane node state: sessions, reports, reconciler, history pull
- [worker/](worker/) - Worker runtime: register, heartbeat, what it serves back, the command executor and applied specs, observation (metrics sampling and buffer, health prober, events), VM creation, guest channel (logs) in `runtime.md`, app ingress (`ingress.md`), public proxy
- [console/console.md](console/console.md) - Console as built: the atlas (spec `specs/console-atlas.md`), log pages, login, audited commands and views; decisions, service-side logging, crate layout, Nix, verification, known gaps
- [vcs/](vcs/) - VCS/version control system (git porcelain)
- [stack/](stack/) - Stack CLI module layout and behavior
  - [stack/lifecycle.md](stack/lifecycle.md) — Service lifecycle monitoring and restart
  - [stack/healthcheck.md](stack/healthcheck.md) — Healthcheck system (schema + runner)
- [dev/local-dev.md](dev/local-dev.md) - Running things by hand (stub: the old `dev/` setup was deleted; rewritten by `plans/platform-local.md` T14)
- [decisions/](decisions/README.md) - Durable decisions, indexed in `decisions/README.md`; open design: repohub's own view of running services
- [plans/](plans/) - Implementation plans and task tracking
- [research/orchestrators.md](research/orchestrators.md) - How Kubernetes, Nomad, Borg, Omega, Mesos, Sparrow, xDS and others deliver work to nodes and place it; papers. Input to the delivery choice in `decisions/deployment-pipeline.md` P2 (option D taken)
- [research/vm-runtime-spike.md](research/vm-runtime-spike.md) - Evidence for schema 3's runtime: virtiofs store, live resize, systemd over vsock D-Bus, transient units and credentials, per-unit accounting; boot time cut from 11 s to about 3 s, and what cut it
- [specs/](specs/) - Technical specifications (e.g. Nix schema)
  - [specs/ci-service.md](specs/ci-service.md) — CI service target design: flake checks, per-check logs, cache reuse, `procurator.nix` config, ports, security
  - [specs/deployment-schema.md](specs/deployment-schema.md) — Deployment file schema 3 (`procuratorDeployment`): VMs, placement, services, routes, health, `revision`; publish by store path, per-scope generations (Nix profiles), the `deployment` crate pipeline (Model graph IR, diff, Plan), worker commands and reports, labels. Decisions: `decisions/deployment-schema-v3.md`, `decisions/deployment-pipeline.md`. Plan: `plans/deploy-and-atlas.md`
  - [specs/directory.md](specs/directory.md) — Directory: users, groups (nested), on-call (list or rotation), runbooks; declared in Nix (`services.procurator.directory`), loaded and validated at control-plane start (`control_plane/src/people/`), read by `Master.getDirectory` / `pcr-test cp directory`.
  - [specs/system-model.md](specs/system-model.md) — System model: C4 schema in Nix compiled to a release the control plane places on workers; prior art, the ideas mkVm copies from microvm.nix, manual testing (its Nix and plan were deleted 2026-12-04; ideas kept for the project-infra plan)
  - [specs/log-events.md](specs/log-events.md) — Log convention (`log.schema = 1`): message, state and change lines the console parses
  - [specs/request-spans.md](specs/request-spans.md) — Request spans and conntrack flows (verdicts, `getFlowSeries`). Spans apps log (OpenTelemetry names), traceparent/baggage propagation, worker counters + latency histogram + recent spans, `getTrace`, keyed `getRequestSeries`
  - [specs/console-atlas.md](specs/console-atlas.md) — Console atlas (built): auto-laid-out map of every component and flow, levels to services+ports, grouping, stackable overlays, rich clickable links and groups, views and user views, commands, and the data each needs. Choices: `decisions/console-atlas.md` (accepted)
  - [specs/observability-ui.md](specs/observability-ui.md) — What the console and repohub show: identifiers, the per-project service map, per-service data, DORA and adjacent metrics, history in each service, app logs through the worker; open questions
- [tmp/](tmp/) - Session scratch space

## Codebase Map

### CLI (`cli/`)
- `cli/pcr/main.rs` - CLI entry point with clap derive
- `cli/pcr/vcs/cli.rs` - VCS commands (project/repo/agent operations)
- `cli/pcr/stack/` - Stack management commands
  - `cli/pcr/stack/cli.rs` - CLI dispatch (start only)
  - `cli/pcr/stack/config.rs` - Flake config types, parsing, validation
  - `cli/pcr/stack/health.rs` - Healthcheck runner (parse_test, run_healthcheck)
  - `cli/pcr/stack/service.rs` - Type-state services, manifest, supervisor, healthcheck integration
  - `cli/pcr/stack/logging.rs` - Log writers (terminal, file, both)
  - `cli/pcr/stack/watch.rs` - File watcher for hot-reload
- `cli/pcr/agents/` - Workspace lifecycle command stubs (`up`/`down`/`stop`/`start`/`restart`; placeholders only). Real agent workspace prep (clone + branch) lives in `vcs/cli.rs`'s `agent` subcommand, not here.

### Git Utilities (`repo_outils/`)
- `repo_outils/src/git/repo.rs` - GitRepo operations plus `RepoCache` local mirror acceleration
- `repo_outils/src/git/process.rs` - Process-oriented repository path helpers
- `repo_outils/src/nix/` - Nix-related utilities

### Other Crates
- `autonix/` - Nix automation and analysis
- `repohub/` - Repository hub service; delivery pages (runs, run, deployments, service, cache, project map and insights): [repohub/delivery-pages.md](repohub/delivery-pages.md). `src/adapters/cluster/`: Cap'n Proto client of the control plane and workers; `src/adapters/delivery/`: pages, HTTP adapters; `src/application/delivery/`: the `CiReads`/`CacheReads` ports; `src/domain/insights.rs`: DORA math
- `control_plane/` - Coordination service
- `worker/` - Background job execution
- `ci_service/` - CI service, hexagonal like `cache` (spec: `specs/ci-service.md`)
  - `ci_service/src/domain/` - `run.rs` (run identity, lifecycle), `check.rs` (check statuses, cached/buildable/skipped rule, run outcome), `log.rs` (numbered lines tagged by run/check/derivation), `repo_config.rs` (per-run settings, service caps, log retention), `event.rs` (events of a finished run, webhook fan-out, deploy delivery), `deploy.rs` (deploy branch, `procuratorDeployment` file validation), `access.rs` (credential, principal)
  - `ci_service/src/application/` - `Service` use cases, `service/pipeline.rs` (worker), `service/logs.rs` (stored/followed logs, dependency logs per check), `service/live.rs` (per-run broadcast), `service/outbox.rs` (dispatcher), `service/retention.rs`, `ports.rs` (`RunStore`, `Builder`, `ConfigSource`, `Notifier`, `SecretStore`, `Access`, `Clock`)
  - `ci_service/src/adapters/` - `sqlite.rs`, `memory.rs` (held to `store_contract.rs`), `nix/` (`NixBuilder`: nix-eval-jobs, nix build, internal-json, systems, requisites; `GitConfigSource`: procurator.nix), `webhook.rs` (`WebhookNotifier`, `HttpDeploy`), `notify.rs` (`Routed`), `secrets.rs`, `access.rs` (`OpenAccess`), `system.rs`, `http/` (incl. SSE)
  - `ci_service/src/runtime.rs` - production wiring shared by `src/main.rs` and the monolith
  - NixOS: `nix/modules/ci.nix` (not imported by `nix/modules/default.nix` until a later plan)
- `service_runtime/` - services as systemd units over D-Bus (zbus, tokio). `ServiceRuntime` (`apply(UnitSpec, Action)`, `stop`, `status`, `units`, `metrics`, `subscribe`) and `Systemd` (`system()`, `session()`, `vsock(socket, port)`): transient `<name>.service` units in `procurator.slice` described `procurator: <name>`, `Restart=on-failure`, secrets via `SetCredential`; `${config}` → `<run>/procurator/<name>/config`, a link a transient oneshot swaps (`ln -sfn`). Files: `runtime.rs` (trait, types, `RuntimeError`), `systemd.rs`, `proxies.rs` (Manager, Unit, Service), `vsock.rs` (CONNECT handshake).
- `deployment/` - The deployment file (schema 3, `specs/deployment-schema.md`). Used by the control plane to read `register` and `heartbeat`.
  - **API:**
    - `Model::parse(&json)` (strings borrowed from the input) → `Model`; `Model::diff(&new)` → `Changes`;
    - `Cluster::new(&models, &workers)` (`Worker` + `Ceiling`); `Cluster::plan(&Applied, &Status)` → `Plan`;
    - `Settings::parse(&json)` (cluster fact defaults and tags) → `Settings::resolve(&model, is_group)` → `ServiceFacts` (`Fact`: name, `Value`, `Source` layer), error `FactsError` (`model/facts.rs`);
    - errors `ParseError` (`Invalid` = `Path` + `Rule`, allocation-free), `ClusterError`, `LedgerError`;
    - IDs `ScopeId`, `VmId`, `ServiceId`;
    - `Plan::steps()` → `Step` (`worker()`, `encode(Command builder)`); `Worker::read(Registration)`, `Status::read(Heartbeat)`, errors `ReportError`.
  - **Files:**
    - `src/model.rs`: the graph tables (VMs, volumes, services, secrets, ports, routes), typed indices for edges, lookups;
    - `src/model/resolve.rs`: the `*Source` serde types and every rule (check on borrowed data, then move into the graph);
    - `src/model/diff.rs`: the one field comparison with change classes, used by `diff` and `plan`;
    - `src/model/cluster.rs`: the union of scopes and the workers;
    - `src/model/cluster/plan.rs`: `Applied` (ledger), `Status` (runtime status), `Plan` and its steps;
    - `src/model/cluster/plan/encode.rs`: the only command encoder; `plan/report.rs`: the report decoders.
  - **Tests:** a `tests.rs` beside each module.
- `nix/` - Procurator's own Nix (examples live in `examples/`); being rebuilt by `plans/platform-local.md`
  - `flake.nix`: `packages.x86_64-linux` (the crane packages of `nix/packages.nix`; [decisions/nix-crane.md](decisions/nix-crane.md)), `nixosModules.default` (imports `nix/modules` and sets each service's `package` with `mkDefault` to those builds; the modules have no package default and no extra module argument) and the dev shell. No checks or apps yet
  - `nix/modules/`: `worker/`, `control-plane.nix`, `console.nix`, `cache.nix`. Each is a default config attrset (worker: `worker/config.nix`), the options `enable`/`package`/`settings` (the TOML itself, merged over the defaults), and the systemd unit. Defaults live only there, never in Rust ([decisions/dev-configs.md](decisions/dev-configs.md)). `worker/vmm.nix`: bridge, NAT, `netdev`. `ci.nix` and `repohub/` are on disk, not imported
  - `nix/lib/baseImage.nix` (`lib.<system>.baseImage`, package `base-image`): the base VM image every VM boots (kernel, initrd, cmdline; no disk), from `nix/lib/vm/` `base`, `kernel-modules`, `guest-agent` and `runtime` (in-memory root, `/nix/store` over virtiofs tag `store`, systemd D-Bus on vsock 5000, READY=1 to vsock 5001, hotplug onlining, accounting, boot trims). `nix/lib/service.nix` (`lib.<system>.service`): a deployment file's service entry, with the config file written from `settings`. `nix/lib/deployment.nix` (`lib.<system>.deployment`): the schema 3 file of one scope, with route hosts, the base image's boot files and the revision (`self.rev`, `self.dirtyRev` or `unknown`) filled in; its closure holds every path a worker needs. `nix/lib/vm/` `volumes`, `resources`, `dns-filter`: unused modules left from the deleted `mkVm`
- `examples/` - self-contained example projects, each shaped like a user repo (its own `flake.nix`):
  - `python-server/` - stdlib HTTP server (`/`, `/health`) with pytest; `service.nix` runs it as a NixOS service. Being rebuilt as the deploy example in `plans/platform-local.md` T13
  - `opencode/` - opencode VM for the worker and its proxy
  - `multi-repo/` - backend and frontend flakes (draft)
- `src/` (root `procurator` crate) - the monolith: `main.rs` starts `ci_service::runtime`, repohub, the cache and optionally the control plane (`control_plane::start`) in one process; `config.rs` names their config files; `deploy.rs` (`ControlPlaneDeploy`: CI deploys published in process, with ingress routes; `Deploys`: in process or HTTP); `delivery.rs` (repohub's in-process CI and cache adapters)
- `control_plane/src/embedded.rs` - `start` (node + Cap'n Proto server on their own thread), `Publisher` (publish by store path)
- `control_plane/src/reconcile/` - the reconciler: `reconciler.rs` (plan, dispatch, in-flight bound, backoff, move order), `ledger.rs` (applied commands, persisted), `executor.rs` (calls `execute` on worker sessions)
- `control_plane/src/deployments/` - publish by store path: `book.rs` (`Deployments`: publish, rollback, retention, reads), `profiles.rs` (a Nix profile per scope), `nix.rs` (realise, roots), `cache_roots.rs` (cache GC roots), `labels.rs` (store path → generation), `config.rs` (`[deployments]`)
- `control_plane/src/directory.rs` - `Sessions`: each registered worker's `Worker` capability, kept per connection (schema 3); `worker/src/session.rs` - the worker's `register` and `heartbeat` calls
- `control_plane/src/topology.rs` - `getTopology`: builds the `Topology` message from the node's scopes, registrations, heartbeat reports, inventories and drift
- `control_plane/src/facts.rs` - `FactRules`: the cluster's fact settings (`[facts]` file from `services.procurator.facts`) and the directory's group ids; checks published files, resolves facts into the topology.
- `control_plane/src/people/` - the directory (`specs/directory.md`): `directory.rs` (load, validate, nested members, on-call at a time), `wire.rs` (`getDirectory` encoding), `error.rs`

### Design system (`ui/`)
One stylesheet, "Ledger", for the console and repohub ([decisions/ui-design-system.md](decisions/ui-design-system.md)).
- `ui/css/tokens.css` (colours, type, spacing; light and dark), `ui/css/components.css` (app bar, panel, table, pill, lineage, meter, log)
- `ui/src/lib.rs`: `ui::STYLESHEET`, served by both apps at `ui::STYLESHEET_PATH` (`/assets/ui.css`); `ui::CHARTS_JS` (`ui/js/`: uPlot 1.6.30 vendored + `charts.js`, draws `[data-chart]` JSON) at `/assets/charts.js`

### Console (`console/`)
Web UI, read-only until login. Log pages from the services' own JSON logs; the atlas from the control plane's `Master` RPC (`src/atlas/`). See `console/README.md`.
- `console/src/access/` - login and audit: `secret.rs` (random tokens, SHA-256), `store.rs` (SQLite: tokens, sessions, append-only audit, views), `routes.rs` (`/api/login`, `/api/logout`, `/api/me`, `/api/audit`, `/api/commands/{name}`, `/api/views`)
- `console/src/operate/` - commands: `catalogue.rs` (name + target + parameters → a call; danger confirmation), `thread.rs` (runs calls on the control plane and, through `getWorker`, on workers)
- `console/src/sources/` - Log sources: `file.rs` (tracing-appender files, rotation), `gateway.rs` (journal-gatewayd, cursor resume), `journal_local.rs` (`journalctl -f`), `journal_entry.rs` (journal export JSON)
- `console/src/parse.rs` - Parses lines per `specs/log-events.md` (lenient for plain lines)
- `console/src/model.rs` - Single-owner live model: machines/VMs from state lines, live message/log fan-out, snapshot JSON
- `console/src/http.rs` - axum: UI shell, `/api/model`, `/api/atlas`, one SSE `/api/stream` (`state`, `message`, `log`, `atlas` delta events)
- `console/src/atlas/` - the map's data: `client.rs` (thread reading `getTopology`, `getClusterStatus`, `getDirectory`, `listGenerations` and `getPlan` every `[atlas] refresh_millis`; snapshot + deltas), `graph.rs` (cards, links with hops, groups, drift, directory, history), `model.rs` (the JSON), `delta.rs` (SSE `atlas` event)
- `console/assets/` - `index.html`, `app.js` (the shell around the atlas, the only page: connection state, login), `app.css` (console-only rules; shared look from `ui/`)
- `console/assets/atlas/` - the atlas page at `/`, ES modules served from `/assets/atlas/<file>`: `main.js` (state, controls, top bar, settings in localStorage, the views dock, Mine menu and builder), `views.js` (built-in views, view ⇄ settings, Nix text, C4 notation), `graph.js` (aggregation per level and group, collapse, layers, delta apply), `layout.js` (flow and radial, pins, group boxes), `canvas.js` (2D canvas drawing, pan, zoom, fit, minimap, only what is on screen), `select.js` (hit tests, click versus drag), `inspect.js` (card, link and group inspectors with source tags), `commands.js` (each inspector's commands, confirm by name, rollback preview, pcap download, on-call and runbook links), `query.js` (tokens and the answer line), `atlas.css`
- Service side: `control_plane/src/{logging,msglog}.rs`, `worker/src/{logging,msglog,metrics}.rs` write the convention lines; `nix/modules/console.nix`

### Cache (`cache/`)
Embeddable artifact cache in a hexagonal layout: named public/private caches, token auth, Nix front-end only. Plain HTTP, no TLS.
- `cache/src/domain/` - Pure rules: `cache.rs` (names, visibility, spec), `digest.rs` (SHA-256, nix32), `access.rs` (principals, grants, authorize; permissions `read` < `write` < `root`), `nix/` (narinfo with its reference hashes, NAR file names, signing)
- `cache/src/application/` - `Service` with every use case (`nix.rs`, `tokens.rs`, `roots.rs` (GC roots), `gc.rs` (walks rooted closures, then expiry and eviction skip them), `stats.rs`: hit/miss/upload counters flushed into retention tiers) and `ports.rs` (`BlobStore`, `Index`, `Clock`, `Entropy`); `maintenance.rs`: GC + stats loop
- `cache/src/adapters/` - `http/` (axum router: Nix routes under `/<cache>/`, token API under `/_api/v1/tokens`, GC roots under `/_api/v1/caches/<cache>/roots`), `fs.rs` (disk blobs), `sqlite.rs` (index; `roots` table), `memory.rs` (in-memory blobs and index), `system.rs` (clock, randomness)
- `cache/src/config.rs`, `cache/src/main.rs` - TOML config and the composition root
- `cache/tests/` - `http.rs` (in-process router tests), `nix_e2e.rs` (real `nix copy`, `--ignored`)
- **Plan:** `plans/platform-local.md` (the user, 2026-12-04): rebuild the platform's Nix. Control plane, cache and console on the host (`~/.dotfiles/services/procurator.nix`), worker-1 on the host (NixOS unit `procurator-worker`), worker-2 in QEMU with its own store (`nix run .#worker`); then deploy `examples/python-server` through the control plane with `pcr-test cp` and test workers directly with `pcr-test worker` (`devtools/`). Tool reference: [devtools/README.md](../devtools/README.md). No end-to-end scenario is kept there yet (see the plan). Decision: `decisions/cp-worker-separate.md`.
  - **The CI deploys** a `procuratorDeployment` output (`decisions/ci-deploy-push-scope.md`), now schema 3 built by `lib.<system>.deployment`, published by store path. CI VM isolation (`specs/ci-isolation.md`) is still waiting on approval.
- **Active plan:** `plans/deploy-and-atlas.md` (the user, 2026-12-15/16): deployment pipeline (schema 3) and console atlas, both built; what remains is the end-to-end run on a cluster built from this tree (the python-server example, then every check that needs a VM).
- **Pending plan:** `plans/rust-log-env-var.md` (T01 done, T02 pending)
- **Completed plan:** `plans/healthcheck.md` (T01–T05 done)
- **Completed plan:** `plans/orchestrator-lifecycle.md` (T01–T04 done)
- **Completed plan:** `plans/source-file-watch.md` (T01–T05 done)
- **Completed plan:** `plans/hot-reload-watch-mode.md` (T01–T06 done)
- **Completed plan:** `plans/stack-refactor-implementation.md` (T01–T06 done, committed as 2d95d21)
- **Completed plan:** `plans/stack-lifecycle-improvement.md` (T01–T08 done, committed as 67e600c)
