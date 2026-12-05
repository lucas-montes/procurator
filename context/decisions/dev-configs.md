# Decision: configs are files passed explicitly; the control plane's is TOML

Date: 2026-11-29. Status: accepted (user).

## Control plane config is TOML

- **What:**
  - `control_plane::config::Config::read` parses TOML (`toml = "0.8"`), the same as the CI, repohub, cache and monolith configs; its `log` section too.
  - The NixOS module renders it with `pkgs.formats.toml` (`nix/modules/control-plane.nix`). TOML has no null, so a worker's optional `addr` is dropped when null.
- **Why:** one format for every service config. The user asked for it before running the monolith by hand.
- **The console is TOML too (2026-11-30, user):**
  - `console::config::Config::from_file` parses TOML.
  - A source is a flat `[[sources]]` table: `kind = "file" | "journal_gateway" | "journal_local"` and that kind's fields sit next to `name` and `service` (`#[serde(tag = "kind")]`, flattened).
  - `nix/modules/console.nix` renders it with `pkgs.formats.toml`; `extraSources` takes the same flat shape.
  - Every key is documented on the module option that renders it.
- **The worker's TOML:** `nix/modules/worker/options.nix` renders `services.procurator.worker.settings` with `pkgs.formats.toml`; the option names are the Rust field names (`worker/src/config.rs`, `worker/src/ch/factory.rs`), so there is no Nix-to-Rust renaming.

## No defaults or fallbacks in code for local runs

- **What:** every binary takes its config path explicitly (the monolith: `--config <path>`; the control plane, worker and console: the first argument). No binary has a built-in default path or a debug-only fallback.
- **Why:** the user rejected a debug-only `const DEV_CONFIG` fallback in `src/main.rs` ("no const in the code"). Running locally means passing the path.
- **How to apply:** local configs come from Nix (the NixOS modules, or the dev launchers in `plans/platform-local.md`), never from a default in a binary. The hand-written `dev/` directory was deleted on 2026-12-04.
