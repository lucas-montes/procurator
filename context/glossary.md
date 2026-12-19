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
- **Generation**: A monotonic number identifying one published desired state (commit + intent hash + VM specs); workers track the last generation they applied
- **Heartbeat**: A worker's periodic `heartbeat` call (its VMs by id and state, inventory version); the control plane pulls metrics and, when the version changed, the inventory back over the worker's session, for liveness, convergence and history
- **Convergence**: The state where every declared worker reports the active generation with a matching running set; reported as a percentage over declared workers
- **Explicit placement**: v1 scheduling rule — every desired VM pins a target worker id; unknown targets are rejected, never silently dropped
- **Desired state**: The control plane's per-generation VM assignments served to polling workers (vs observed state reported back via heartbeats)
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
- **Console**: The read-only `console` service; builds its whole view by parsing the services' own logs (see `specs/log-events.md`)
- **Log source**: Where the console reads one service's logs: `file`, `journal_gateway` (systemd-journal-gatewayd) or `journal_local` (`journalctl -f`)
- **Message line**: A log line with `log.event = "msg"` describing one message between components (from, to, method, outcome, latency); written once, by the callee when it is ours, else by the caller
- **State line**: A periodic `log.event = "state"` line (`cluster`/`desired` from the control plane, `worker`/`vm` from workers) from which the console rebuilds current state
- **Change line**: A `log.event = "change"` line for a discrete event (new generation, VM created/deleted/failed)
- **Bootstrap window**: The recent lines each source reads back at console startup to rebuild state; never streamed to the UI (live-only view)
