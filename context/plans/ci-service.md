# Plan: ci-service

## Change summary

Rebuilds `ci_service` from a broken scaffold into a hexagonal service
(`domain` / `application` / `adapters`, like `cache`) that runs every flake
check of each push, reuses the binary cache, stores and streams per-check
logs, pushes what it built, notifies webhooks and deploys passing runs to the
control plane. The design and every decision is in
[`../specs/ci-service.md`](../specs/ci-service.md); this plan tracks the build
order of that spec (steps 1–10) plus the gaps the finished steps left.

Workflow: one step at a time; each step is committed after the user approves
it.

## Acceptance criteria

Numbering follows the spec. Status as of 2026-11-17.

- [x] AC1: A passing push ends in `run.succeeded` with one `passed` check and
      a stored log per attribute; a NixOS VM test covers git-server, CI and
      cache together.
  - Status: done. Unit tested (`pipeline_caches_skips_builds_and_logs_per_derivation`)
    and VM tested (`nixos-ci-e2e`, T11).
- [x] AC2: The same commit again, outputs cached, builds nothing.
  - Validate: `cargo test -p ci_service all_cached_passes_without_building`;
    checked by hand end to end on 2026-11-16 (rerun of the same commit).
- [x] AC3: One failing and one passing check → `failed`, the passing one is
      still built (`--keep-going`), `check.failed` names the right attribute.
  - Validate: `cargo test -p ci_service webhooks_get_exactly_the_events_they_want`
- [x] AC4: `reruns = 2` builds a failing check 3 times and records 3 tries;
      capped by `max_reruns`.
  - Validate: `cargo test -p ci_service -- failed_checks_are_rerun reruns_and_timeouts_are_capped`
- [x] AC5: No builder for a system → `skipped`; a cache miss goes to a remote
      builder of that system, else the CI host, and the check records which.
  - Validate: `cargo test -p ci_service cached_wins_then_buildable_then_skipped`;
    `nix build .#checks.x86_64-linux.ci-builder-fast`. Not tested: a real
    build over SSH.
- [x] AC6: A user without access gets 403 on runs and logs.
  - Validate: `cargo test -p ci_service only_users_with_access_read_a_repos_runs_and_logs`;
    `cargo test -p procurator repohub_decides_who_reads_and_where_outputs_go` (real repohub).
    Private repos: owner and project members only; public: anyone (T09).
- [x] AC7: A `run.failed` webhook gets exactly one POST per failed run; a
      down URL is retried then given up without blocking others.
  - Validate: `cargo test -p ci_service -- webhooks_get_exactly a_down_webhook_is_retried`
- [x] AC8: `nixConfig` with `sandbox = false`, or IFD, cannot change settings
      or build during evaluation.
  - Status: done. Options on every `nix-eval-jobs` call; `nixos-ci-e2e` proves the IFD
    check is refused and a flake's `nixConfig.sandbox = false` changes nothing.
- [x] AC9: Application tested with in-memory adapters only; `domain/` imports
      no `tokio`, `axum` or `sqlx`.
  - Validate: `cargo test -p ci_service --lib application`;
    `grep -rn 'tokio\|axum\|sqlx' ci_service/src/domain` prints nothing.
- [x] AC10: Changing only `src/` between two pushes evaluates the config once.
  - Validate: config cached by blob id (`adapters/nix/config_source.rs`),
    `cargo test -p ci_service config`.
- [x] AC11: The monolith runs CI, repohub and cache in one process; a UI log
      read reaches `ci_service::Service` directly and access goes through
      `RepohubAccess`.
  - Status: done. `RepohubAccess` (root crate, `src/access.rs`) calls repohub's `AccessService` directly (T09).
- [x] AC12: A run on `deploy.branch` with `deploy.url` delivers its
      deployment once (embedded control plane in the monolith, POST
      otherwise), retried until it succeeds.
  - Validate: `cargo test -p ci_service deploy`;
    `cargo test -p control_plane -- deploys_number_generations embedded`;
    checked by hand with the real monolith on 2026-11-16.
- [x] AC13: `cargo test -p ci_service` builds none of `repohub`, `cache`,
      `control_plane`.
  - Validate: `grep -n 'repohub\|cache\|control_plane' ci_service/Cargo.toml`
    prints no dependency.

### Full validation

- `cargo test -p ci_service` (97 pass on 2026-11-16)
- `cargo test -p control_plane` (32 pass)
- `cargo clippy -p ci_service -p control_plane --all-targets -- -D warnings`
- `cargo clippy -p procurator --no-deps -- -D warnings` (`repo_outils` has
  its own existing clippy errors, hence `--no-deps`)
- `nix build .#checks.x86_64-linux.{ci-service-fast,ci-builder-fast,deployment-fast,services-system-eval,control-plane-fast}`

### Context sync

- `ci_service/README.md` — layout, API, config, deploy, `## Status`.
- `context/specs/ci-service.md` — build order status, open questions.
- `context/context-map.md`, `context/overview.md` — module map, current work.
- `context/control-plane/node-state.md` — `Deploy` event, embedded mode.

## Task context synchronization lifecycle

- Every task carries `pending | synced | blocked`. A completed task must be
  `synced` before another task starts.
- For `blocked`, record **Blocker**, **Required action**, **Retry
  condition**.

## Constraints and non-goals

- **Constraints:** `.claude/CLAUDE.md` rules (private fields and functions,
  getters only for read fields, no `pub(crate)`/`pub(super)`, no needless
  `clone`/`to_string`, little `Arc`/`Mutex`, `impl Future` returns, no
  `type` aliases, code-free `mod.rs`, no python); clippy `all` + `pedantic`
  denied; `ci_service` depends on no other service crate; security options
  on every evaluation (no `accept-flake-config`, CI user not trusted, no
  IFD, restrict-eval).
- **Non-goals now:** editing config from a UI, a `deploy` schema beyond
  `url` and `branch`, cancelling concurrent runs.

## Task stack

- [x] T01: `Skeleton: domain, ports, SQLite run queue, run API` (status:done)
  - Done: domain types, ports, in-memory adapters, `RunStore` on SQLite,
    claim with `RETURNING`, stale-run recovery, run API, new hook payload.
  - Completed: 2026-11-15 (`2aff473`)
  - Context synchronization: synced

- [x] T02: `Evaluate and build` (status:done)
  - Done: `nix-eval-jobs` + one `nix build --keep-going`, internal-json
    parsing per derivation, per-check status and logs, buildable systems
    from `nix config show`, `max_concurrent_runs` workers, NixOS module PATH,
    `git` group, `safe.directory`.
  - Completed: 2026-11-15 (`4b8d66d`)
  - Context synchronization: synced

- [x] T03: `Repo config: procurator.nix` (status:done)
  - Done: read by blob from the checked commit, evaluated alone and
    restricted, fully validated, cached by blob id; `ci.checks`,
    `ci.reruns`, `ci.timeouts`, service caps.
  - Completed: 2026-11-16 (`30a5d02`)
  - Context synchronization: synced

- [x] T04: `Push what a run built to the cache` (status:done)
  - Done: `nix copy --no-recursive` of built outputs with netrc, owner's
    private cache unless `ci.cache` says public, push failure is a warning;
    NixOS `cache.*` options.
  - Completed: 2026-11-16 (`f8569cb`)
  - Context synchronization: synced

- [x] T05: `Events: outbox and webhooks` (status:done)
  - Done: `deliveries` outbox written with the final status, dispatcher,
    webhook adapter with backoff, URLs from `secrets_file`, `run.recovered`.
  - Completed: 2026-11-16 (`00be6ea`)
  - Context synchronization: synced

- [x] T06: `Monolith, access, live and dependency logs, retention` (status:done)
  - Done: `Access` port on every read (`OpenAccess` only), SSE follow with
    sequence numbers, dependency logs per check, log retention task, root
    `procurator` binary running CI + repohub + cache.
  - Completed: 2026-11-16 (`d931b26`)
  - Context synchronization: synced

- [x] T07: `Remote builders (NixOS)` (status:done)
  - Done: `services.procurator.ci.remoteBuilders` → `nix.buildMachines`;
    `services.procurator.ciBuilder` builder host; `ci-builder-fast` check.
  - Completed: 2026-11-16 (`8533bac`)
  - Context synchronization: synced

- [x] T08: `Deploy passing runs` (status:done)
  - Done: `deploy.url`/`deploy.branch` from the default branch;
    `procuratorDeployment` flake output built on the deploy branch,
    validated (`domain/deploy.rs`) and queued as a `Deploy` delivery;
    `Routed` notifier; `HttpDeploy` (standalone) and `ControlPlaneDeploy`
    (monolith, `control_plane::start` + `Publisher`, node numbers
    generations and skips the active intent); `libs.<system>.deployment`
    and `deployment-fast`; example in `nix/examples/python-workload`.
  - Decisions: keep `deploy.url` (no `deploy.enable`); deploy content is a
    flake output, not CI-only config.
  - Completed: 2026-11-16 (`b83d0eb`)
  - Context synchronization: synced

- [x] T09: `RepohubAccess: repohub credentials and visibility` (status:done)
  - Done: repohub has `api_tokens` (hashed), `repositories.visibility`, and
    `AccessService` (authenticate, can_read, visibility, create_token,
    set_visibility); admin CLI `repohub --config <p> token create <user> <label>`
    and `repo visibility <owner> <repo> <public|private>`. CI's `Access` gained
    `visibility`; the cache follows it (public repo → public cache). Standalone
    `ci_service` keeps `OpenAccess` (everything private).
  - Not done: the JWT or repohub-API adapter for a split deployment (step 9).
  - Context synchronization: synced

- [ ] T10: `Isolation: VM Builder adapter` (status:blocked)
  - Scope: a `Builder` adapter that builds each run in an ephemeral VM
    instead of on the host's Nix daemon.
  - Design: `context/specs/ci-isolation.md`, written 2026-11-20; four open
    decisions (evaluation in the VM, builder transport, launcher location,
    network policy).
  - Blocker: approval of the design (the plan's gate before code). Also KVM
    must be reachable from the Nix sandbox for its VM test.
  - Required action: approve the design or change the decisions.
  - Retry condition: approval recorded in the design file.
  - Context synchronization: pending design approval

- [x] T11: `End-to-end NixOS VM test` (status:done)
  - Done: `nix/tests/ci-e2e.nix` (flake check `nixos-ci-e2e`, needs KVM): git
    server, CI and cache on one node; a broken flake (failing, IFD and
    `nixConfig.sandbox = false`) ends `failed` with the passing check pushed to
    the cache; the fixed flake ends `passed` with that check `cached`; the same
    commit on another branch builds nothing. Found and fixed on the way: the CI
    host did not enable `nix-command flakes`.
  - Not done: the two-machine remote-builder SSH test (step 7 gap).
  - Context synchronization: synced

- [x] T12: `Hook fixes: port and token` (status:done)
  - Done: the hook posts to `ci.webhookUrl` (no hard-coded port) with a bearer
    token read from `gitServer.ciTokenFile`; `POST /api/runs` checks the token
    against `hook_token_sha256` (only the SHA-256 is stored); the NixOS module
    requires `hookTokenSha256`.
  - Context synchronization: synced

- [x] T13: `Monolith packaging` (status:done)
  - Done: `packages.procurator` (root crate) in the flake; `nix/modules/procurator.nix`
    (`services.procurator.monolith`): runs `procurator --config` with a TOML that
    names each service's config (new read-only `configFile` options), optional
    `controlPlaneConfig`; the three units are replaced, the services share the
    `procurator` user. Check `nixos-monolith-eval` (pure eval, real option
    semantics; a plan-style `procurator-fast.nix` was not written).
  - Not done: booting the monolith in a VM; the monolith unit is not yet
    covered by the e2e test (that runs the standalone binaries).
  - Context synchronization: synced

- [x] T14: `Deploy follow-ups` (status:done)
  - Done: (1) the deploy carries the repo and run id; a run older than the
    deployed one changes nothing and succeeds (control plane `NodeState::deploy`);
    (2) one repo per control plane: a deploy from another repo fails with
    `NodeError::OtherRepo`; (3) a store path a worker lacks is substituted with
    `nix-store --realise` before its VM is created (`worker/src/ch/factory.rs`);
    (4) a spec the control plane encodes decodes in the worker
    (`a_spec_the_control_plane_encodes_decodes_here`).
  - Not done: the worker host needs the cache as a substituter, which no module
    sets yet; a second repo's deploy is retried with backoff rather than given
    up, because the notifier has no permanent-failure case.
  - Context synchronization: synced

## Next

Next: approve or change the T10 design (context/specs/ci-isolation.md); T10 is blocked on that approval.
