# Decision: configs are files passed explicitly; the control plane's is TOML

Date: 2026-11-29. Status: accepted (user).

## Control plane config is TOML

- **What:**
  - `control_plane::config::Config::read` parses TOML (`toml = "0.8"`), the same as the CI, repohub, cache and monolith configs; its `log` section too.
  - The NixOS module renders it with `pkgs.formats.toml` (`nix/modules/control-plane.nix`). TOML has no null, so a worker's optional `addr` is dropped when null.
  - The monolith option `services.procurator.monolith.controlPlaneConfig` points at a `.toml`.
- **Why:** one format for every service config. The user asked for it before running the monolith by hand.
- **The console is TOML too (2026-11-30, user):**
  - `console::config::Config::from_file` parses TOML.
  - A source is a flat `[[sources]]` table: `kind = "file" | "journal_gateway" | "journal_local"` and that kind's fields sit next to `name` and `service` (`#[serde(tag = "kind")]`, flattened).
  - `nix/modules/console.nix` renders it with `pkgs.formats.toml`; `extraSources` takes the same flat shape.
  - `dev/console.toml` and `dev/console-qemu.toml` comment every key.
- **Not TOML:** the worker (`dev/worker.json`, `nix/lib/worker.nix`) is still JSON.

## No defaults or fallbacks in code for local runs

- **What:**
  - The monolith is started as `cargo run -- --config dev/procurator.toml`; `src/main.rs` accepts only `--config <path>`.
  - Local configs live in `dev/` and are committed.
- **Why:** the user rejected a debug-only `const DEV_CONFIG` fallback in `src/main.rs` ("no const in the code"). Running locally means passing the path.
- **How to apply:** to make a local run work, add or change files under `dev/`, never a default in a binary.
