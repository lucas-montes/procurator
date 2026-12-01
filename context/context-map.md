# Context Map

Quick navigation for AI sessions working on Procurator.

## Core Context Files
- [overview.md](overview.md) - Project overview and current state
- [glossary.md](glossary.md) - Terminology and definitions
- [architecture.md](architecture.md) - System architecture (TODO)
- [patterns.md](patterns.md) - Coding patterns and conventions (TODO)

## Domain-Specific Context
- [control-plane/](control-plane/) - Control plane pull-assignment node state
- [worker/](worker/) - Worker pull reconciliation, guest channel (logs, health checks) in `pull-reconcile.md`, app ingress (`ingress.md`), public proxy
- [console/console.md](console/console.md) - Read-only console as built: decisions, service-side logging, crate layout, Nix, verification, known gaps
- [vcs/](vcs/) - VCS/version control system (git porcelain)
- [stack/](stack/) - Stack CLI module layout and behavior
  - [stack/lifecycle.md](stack/lifecycle.md) — Service lifecycle monitoring and restart
  - [stack/healthcheck.md](stack/healthcheck.md) — Healthcheck system (schema + runner)
- [dev/local-dev.md](dev/local-dev.md) - Running every service by hand: `dev/` configs and ports, the `cargo run` monolith, `nix run .#dev-worker-<n>` (test-only QEMU workers, isolated stores), the dev cluster, gotchas
- [decisions/](decisions/README.md) - Durable decisions, indexed in `decisions/README.md`; open design: repohub's own view of running services
- [plans/](plans/) - Implementation plans and task tracking
- [specs/](specs/) - Technical specifications (e.g. Nix schema)
  - [specs/ci-service.md](specs/ci-service.md) — CI service target design: flake checks, per-check logs, cache reuse, `procurator.nix` config, ports, security (progress: [plans/ci-service.md](plans/ci-service.md))
  - [specs/system-model.md](specs/system-model.md) — System model: C4 schema in Nix compiled to a release the control plane places on workers; prior art, the ideas mkVm copies from microvm.nix, manual testing (progress: [plans/system-model.md](plans/system-model.md))
  - [specs/log-events.md](specs/log-events.md) — Log convention (`log.schema = 1`): message, state and change lines the console parses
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
  - NixOS: `nix/modules/ci-service.nix` (`remoteBuilders` → `nix.buildMachines`), `nix/modules/ci-builder.nix` (remote builder host)
  - Deploy format: `nix/lib/deployment.nix` (`libs.<system>.deployment`, test `nix/tests/deployment-fast.nix`)
- `nix/` - Nix lib, modules, tests (Procurator only; examples live in `examples/`); usage guide `nix/README.md`
  - `nix/lib/system/` (EXPERIMENTAL `libs.<system>.mkSystem`: services + VMs from one definition; example `examples/shop/`)
  - `nix/lib/mkVm.nix` + `nix/lib/vm/` (`base`, `disk-image`, `store-image`, `volumes`, `resources`, `dns-filter`, `kernel-modules`): VM artifacts from NixOS modules (`libs.<system>.mkVm`); `nix/lib/vmRunner.nix`: launcher generated from `vm.hypervisor`; check `vm-eval` (`nix/tests/vm-eval.nix`)
  - `nix/tests/dev-cluster/` (`default.nix` topology + test script, `app.nix` sample app): `checks.nixos-dev-cluster`, `nix run .#dev-cluster`
  - `nix/flake/packages.nix`: the Rust packages and `rust-lints`, crane (shared dependency build, filtered source; [decisions/nix-crane.md](decisions/nix-crane.md)); `nix/flake/apps.nix`: dev apps, `dev-worker-host` (worker-1 on `dev/worker.json` under sudo)
  - `nix/dev/worker-vm.nix`: `nix run .#dev-worker-<n>`, test-only workers in QEMU (own store, substitute from the monolith's cache) for the `cargo run` monolith
- `dev/` - local configs for `cargo run -- --config dev/procurator.toml` (CI, repohub, cache, control plane in TOML), the host worker and the console (JSON); see `dev/local-dev.md` in context
- `examples/` - self-contained example projects, each shaped like a user repo (code, its own `flake.nix`, VM NixOS files, `procurator.nix`):
  - `hello-python/` - today's loop: package + pytest, ruff, NixOS VM test, `mkVm` VM, `runVm` on br0, `procuratorDeployment` (format 1)
  - `python-workload/` - opencode VM for the worker and its proxy (`runVm`, artifacts)
  - `shop/` - EXPERIMENTAL system model (`mkSystem`): Python API + worker + migration, postgres, redis
- `src/` (root `procurator` crate) - the monolith: `main.rs` starts `ci_service::runtime`, repohub, the cache and optionally the control plane (`control_plane::start`) in one process; `config.rs` names their config files; `deploy.rs` (`ControlPlaneDeploy`: CI deploys published in process, with ingress routes; `Deploys`: in process or HTTP); `delivery.rs` (repohub's in-process CI and cache adapters)
- `control_plane/src/embedded.rs` - `start` (node + Cap'n Proto server on their own thread), `Publisher`, `DesiredVm`/`VmImage` (VM spec encoding)

### Design system (`ui/`)
One stylesheet, "Ledger", for the console and repohub ([decisions/ui-design-system.md](decisions/ui-design-system.md)).
- `ui/css/tokens.css` (colours, type, spacing; light and dark), `ui/css/components.css` (app bar, panel, table, pill, lineage, meter, log)
- `ui/src/lib.rs`: `ui::STYLESHEET`, served by both apps at `ui::STYLESHEET_PATH` (`/assets/ui.css`); `ui::CHARTS_JS` (`ui/js/`: uPlot 1.6.30 vendored + `charts.js`, draws `[data-chart]` JSON) at `/assets/charts.js`

### Console (`console/`)
Read-only web UI built only from the services' own JSON logs (no RPC, no pushed telemetry). See `console/README.md`.
- `console/src/sources/` - Log sources: `file.rs` (tracing-appender files, rotation), `gateway.rs` (journal-gatewayd, cursor resume), `journal_local.rs` (`journalctl -f`), `journal_entry.rs` (journal export JSON)
- `console/src/parse.rs` - Parses lines per `specs/log-events.md` (lenient for plain lines)
- `console/src/model.rs` - Single-owner live model: machines/VMs from state lines, live message/log fan-out, snapshot JSON
- `console/src/http.rs` - axum: UI shell, `/api/model`, one SSE `/api/stream`
- `console/assets/` - `index.html`, `app.js` (routing, map, pages), `app.css` (console-only rules; shared look from `ui/`)
- Service side: `control_plane/src/{logging,msglog}.rs`, `worker/src/{logging,msglog,metrics}.rs` write the convention lines; `nix/modules/{console,journal-gateway}.nix`

### Cache (`cache/`)
Embeddable artifact cache in a hexagonal layout: named public/private caches, token auth, Nix front-end only. Plain HTTP, no TLS.
- `cache/src/domain/` - Pure rules: `cache.rs` (names, visibility, spec), `digest.rs` (SHA-256, nix32), `access.rs` (principals, grants, authorize), `nix/` (narinfo, NAR file names, signing)
- `cache/src/application/` - `Service` with every use case (`nix.rs`, `tokens.rs`, `gc.rs`, `stats.rs`: hit/miss/upload counters flushed into retention tiers) and `ports.rs` (`BlobStore`, `Index`, `Clock`, `Entropy`); `maintenance.rs`: GC + stats loop
- `cache/src/adapters/` - `http/` (axum router: Nix routes under `/<cache>/`, token API under `/_api/v1/tokens`), `fs.rs` (disk blobs), `sqlite.rs` (index), `memory.rs` (in-memory blobs and index), `system.rs` (clock, randomness)
- `cache/src/config.rs`, `cache/src/main.rs` - TOML config and the composition root
- `cache/tests/` - `http.rs` (in-process router tests), `nix_e2e.rs` (real `nix copy`, `--ignored`)

## Current Work
- **Plan:** `plans/manual-flow-test.md` (the user, 2026-12-01): test push → deployment by hand on the monolith + three workers (host worker-1, QEMU `dev-worker-2`/`-3`, different sizes) with the shop; log what is missing or broken in its Findings table, then turn them into tasks (T09).
- **Plan:** `plans/system-model.md`
  - **In progress:**
    - T12, the local dev bundle: the git-push loop works; QEMU workers are now isolated (`nix run .#dev-worker-<n>`), and a full deploy onto one is not rerun yet; the `pcr cp` path waits on T11.
    - T13, the dev cluster: passes with KVM (2026-12-01, now deploying a format 2 app; `dev/local-dev.md` §3).
  - **Done:** T16 and T17 (smaller VM images).
  - **How to run things by hand:** `dev/local-dev.md`.
- **Plan:** `plans/observability-ui.md` (the user, 2026-12-01: "make everything" in `specs/observability-ui.md`, format 2 first)
  - **Done:** T01–T12 (live on dev-worker-2 and in the dev cluster with KVM).
- **Plan:** `plans/ci-service.md`
  - **Done:** T01–T09 and T11–T14.
  - **Blocked:** T10, VM isolation, waiting on approval of `specs/ci-isolation.md`.
  - **Decided 2026-11-30:** a deploy pushes the deployment's whole closure, `decisions/ci-deploy-push-scope.md`.
- **Plan:** `plans/control-plane-web-console.md` (T01–T14, T16 done, committed as 6817a90; T15 inside-VM data deferred pending discussion; summary in `console/console.md`): read-only `console` service, live map/machine/unit/VM/sources pages from JSON `tracing` logs (file / journal-gatewayd / journalctl); convention in `specs/log-events.md`
- **Completed plan:** `plans/cache-hexagonal-rewrite.md` (T01–T14 done; cache rewritten as a hexagonal library with named public/private caches and token auth)
- **Pending plan:** `plans/rust-log-env-var.md` (T01 done, T02 pending)
- **Completed plan:** `plans/control-plane-pull-assignments.md` (T01–T09 done; control-plane pull loop, worker poll/reconcile/heartbeat, Nix inventory, cross-crate e2e)
- **Completed plan:** `plans/healthcheck.md` (T01–T05 done)
- **Completed plan:** `plans/orchestrator-lifecycle.md` (T01–T04 done)
- **Completed plan:** `plans/source-file-watch.md` (T01–T05 done)
- **Completed plan:** `plans/hot-reload-watch-mode.md` (T01–T06 done)
- **Completed plan:** `plans/stack-refactor-implementation.md` (T01–T06 done, committed as 2d95d21)
- **Completed plan:** `plans/stack-lifecycle-improvement.md` (T01–T08 done, committed as 67e600c)
