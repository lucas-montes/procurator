# Glossary

## Git & VCS Terms
- **Repository (repo)**: A git repository, either standalone or as part of a project
- **Project**: A multi-repo git repository with submodules (main repo + submodules for docs, config, code, etc.)
- **Submodule**: A git repository embedded within another repository (managed via `.gitmodules`)
- **Clone**: Creating a local copy of a remote repository
- **Pull**: Fetching and merging remote changes (fetch + merge)
- **Push**: Uploading local commits to remote repository
- **Branch**: A parallel line of development in git

## Procurator-Specific Terms
- **pcr**: Procurator CLI binary name
- **VCS**: Version Control System - the git porcelain commands in `pcr vcs`
- **App**: The built artifact a service runs: a package (Kubernetes: image)
- **Service**: The smallest runnable unit: one process with its config, secrets, ports, routes, health and metrics, run as the systemd unit `<service>.service` in a VM (Kubernetes: container)
- **VM**: The placement unit: CPUs, memory, placement, volumes and services; key `<id>.<environment>.<project>` (Kubernetes: pod)
- **Project / environment (scope)**: The scope of one deployment file, e.g. `python-server` / `dev` (Kubernetes: namespace)
- **Deployment file**: `procuratorDeployment`, the schema 3 JSON a flake outputs, published to the control plane by store path (`specs/deployment-schema.md`)
- **Generation**: One entry of a scope's Nix profile on the control plane (a published deployment file); rollback switches the profile back
- **Model**: The validated graph IR of the deployment files (`deployment` crate); `diff` compares two
- **Plan**: The ordered steps (create, resize, start, reload, restart, update, stop, delete) that make the cluster match the Model, each with its reason; `cp plan` shows it and the reconciler runs it
- **Placement strategy**: How a VM picks its worker; only `static <worker>` exists
- **Base image**: The generic VM every VM boots (kernel, initrd, cmdline; the store over virtiofs); services are systemd units started in it over D-Bus
- **Session**: A worker's connection to the control plane, holding the `Worker` capability it registered; the control plane calls commands on it
- **Ledger**: What the control plane knows each worker applied; moves only on a command's `applied` reply
- **Cordon**: Marking a worker so the plan creates no new VM there (in memory; a restart forgets it)
- **Heartbeat**: A worker's periodic `heartbeat` call (its VMs by id and state, inventory version); the control plane pulls metrics and, when the version changed, the inventory back over the worker's session, for liveness, convergence and history
- **Convergence**: Per worker, its heartbeat's running VMs equal the VMs the current generations place there; reported as a percentage over declared workers
- **Desired state**: The current generation of every scope, as the Model (vs the observed state in heartbeats)
- **Project (pcr context)**: A multi-repo project managed by `pcr vcs project` commands
- **Repo (pcr context)**: A single repository managed by `pcr vcs repo` commands
- **Selective repos**: Using `--repos` flag to operate on specific submodules only
- **Exclude repos**: Using `--exclude` flag to skip certain submodules
- **Agent workspace**: A prepared directory for AI agent work (`<project-dir>/agents/<branch>/`) - co-located with project
- **Nix cache**: Binary cache for Nix derivations, configured in `flake.nix` via `nixConfig.extra-substituters`
- **Named cache**: One tenant of the `cache` service, declared as `[caches.<name>]` and served under `/<name>/`; has its own signing key, quota, and retention.
- **Visibility (cache)**: `public` (anonymous read, token write) or `private` (token read and write).
- **Grant (cache)**: A token's permission on one named cache, `read`, `write` or `root` (`root` includes `write`, which includes `read`; `root` manages GC roots); admin tokens bypass grants and manage tokens.
- **GC root (cache)**: A store hash rooted in one named cache; each GC pass keeps its whole closure (walked through the stored narinfos' `References`) from expiry and eviction. Managed through `/_api/v1/caches/<cache>/roots`.
- **Repo mirror cache**: Local bare mirror used to accelerate clones via `git clone --reference`; stored under `~/.cache/procurator/repo-cache/`.
- **Timing log**: Per-command duration log emitted after VCS command completion for runtime observability.

## Git2 Library Terms
- **git2**: Rust bindings for libgit2 (used instead of shelling out to git command)
- **AnnotatedCommit**: A git commit with additional metadata (used in merge operations)
- **FetchOptions**: Configuration for git fetch operations (callbacks, credentials, etc.)
- **RemoteCallbacks**: Callback functions for remote operations (e.g., authentication)

## Nix Terms
- **Flake**: A Nix expression with inputs/outputs (defined in `flake.nix`)
- **Derivation**: A build action in Nix
- **Substituter**: A binary cache server for Nix store paths

## Console & log convention
- **Console**: The `console` service: the atlas (the map, from the control plane), log pages built from the services' own logs (`specs/log-events.md`), and, with `[access]`, login, audited commands and saved views
- **Log source**: Where the console reads one service's logs: `file`, `journal_gateway` (systemd-journal-gatewayd) or `journal_local` (`journalctl -f`)
- **Message line**: A log line with `log.event = "msg"` describing one message between components (from, to, method, outcome, latency); written once, by the callee when it is ours, else by the caller
- **State line**: A periodic `log.event = "state"` line (`cluster`/`desired` from the control plane, `worker`/`vm` from workers) from which the console rebuilds current state
- **Change line**: A `log.event = "change"` line for a discrete event (new generation, VM created/deleted/failed)
- **Bootstrap window**: The recent lines each source reads back at console startup to rebuild state; never streamed to the UI (live-only view)
