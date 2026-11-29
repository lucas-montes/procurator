# Repo Outils — Git & Nix Utilities

## What

A shared utility library for Git repository management and Nix operations. Provides `GitRepo` (working-copy clone/pull/push/branch via `git2`, with a local bare-mirror cache) and `RepoPath`/`create_bare_repo`/`clone_into_bare` (bare-repo creation, path management, SSH URL generation, and Nix-compatible `git+file://` URLs). Also includes Nix helpers: flake metadata (`FlakeMetadata`), and `push_commit`, which builds a commit and uploads what this machine built to a binary cache.

## Why

The intent is a single place for git/Nix plumbing so no consumer — `cli` (local use), `repohub` (web UI), `ci_service` (build pipeline), or `worker` — reimplements it. In practice today, usage is narrower than that; see Status.

## Key Types

- **`GitRepo`** / **`filter_submodules`** — `git2`-backed working-copy operations (clone/pull/push/branch/submodules). Clones go through a private local bare-mirror cache.
- **`RepoPath`** / **`create_bare_repo`** / **`clone_into_bare`** — bare-repository path management, creation, and URL formatting (SSH, Nix `git+file://`).
- **`nix::FlakeMetadata`** — a flake's description and output names (`nix flake metadata` / `nix flake show`).
- **`nix::push_commit`** / **`nix::read_cache_url`** — build a commit and push the paths built here to the binary cache named in the repo's config.

## Status

Partially realized against the "shared plumbing" goal. Checked against actual call sites across the workspace:

- **`FlakeMetadata`**, **`RepoPath`**, **`create_bare_repo`**, **`clone_into_bare`** are used only by `repohub`. The git/bare-repo side is meant to also serve `ci_service`/`worker` for a unified, cache-aware way of pulling artifacts, but that isn't built yet.
- **`GitRepo`**, **`filter_submodules`**, **`push_commit`**, **`read_cache_url`** are used only by `cli`.
- `ci_service` does not use this crate.

Open question: whether a unified artifact-pulling/cache layer across `worker`/`ci_service`/`repohub` is actually needed, or whether Nix's own substituter mechanism (`nix copy`, `nix build` against a configured cache) already covers it without this abstraction. Not yet decided.
