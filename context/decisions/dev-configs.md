# Decision: configs are files passed explicitly; the control plane's is TOML

Date: 2026-11-29. Status: accepted (user).

## Control plane config is TOML

- **What:**
  - `control_plane::config::Config::read` parses TOML (`toml = "0.8"`), the same as the CI, repohub, cache and monolith configs; its `log` section too.
  - The NixOS module renders `services.procurator.control-plane.settings` with `pkgs.formats.toml` (`nix/modules/control-plane.nix`).
- **Why:** one format for every service config. The user asked for it before running the monolith by hand.
- **The console is TOML too (2026-11-30, user):**
  - `console::config::Config::from_file` parses TOML.
  - A source is a flat `[[sources]]` table: `kind = "file" | "journal_gateway" | "journal_local"` and that kind's fields sit next to `name` and `service` (`#[serde(tag = "kind")]`, flattened).
  - `nix/modules/console.nix` renders `settings` with `pkgs.formats.toml`.
- **All modules (2026-12-06, user):** `settings` is the TOML itself, with no Nix option per key and no renaming. Default values live only in the module's config attrset; the Rust config structs have none, so a value missing from the file stops startup. Why: one place for defaults, and the least code.

## No defaults or fallbacks in code for local runs

- **What:** every binary takes its config path explicitly (the monolith: `--config <path>`; the control plane, worker and console: the first argument). No binary has a built-in default path or a debug-only fallback.
- **Why:** the user rejected a debug-only `const DEV_CONFIG` fallback in `src/main.rs` ("no const in the code"). Running locally means passing the path.
- **How to apply:** local configs come from Nix (the NixOS modules, or the dev launchers in `plans/platform-local.md`), never from a default in a binary. The hand-written `dev/` directory was deleted on 2026-12-04.
