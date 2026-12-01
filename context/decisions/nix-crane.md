# Decision: the Rust crates are built with crane

Date: 2026-12-02. Status: done (user: "change the builders to crane or some other nixpackage that reuse older builds to speed up").

- **What:**
  - `nix/flake/packages.nix` builds every crate with crane (`github:ipetkov/crane/v0.23.4`) instead of naersk.
  - One `buildDepsOnly` for the workspace (`cargoArtifacts`); each package (`buildPackage -p <crate>`) and `checks.rust-lints` (`cargoClippy`, `cargo fmt --check` first) reuse it.
  - The source is filtered to what the build reads: `.rs`, `Cargo.toml`, `Cargo.lock`, `.capnp`, `.sql`, `ui/css/`, `ui/js/`, `console/assets/`, askama templates (`repohub/templates/`, `autonix/templates/`).
  - The file returns `{ packages; rust-lints; }`; the overlay takes `.packages`.
- **Why:** naersk built the dependencies again for every crate, and its source was the whole repo, so a README edit rebuilt all of Rust. Now a Rust change rebuilds Procurator's crates only; a docs or Nix change rebuilds nothing.
- **Pin:** crane 0.24 dropped nixpkgs-25.11 (it warns "requires at least nixpkgs-26.05"); the flake is on 25.11, so v0.23.x. Move to 0.24 with nixpkgs 26.05.
- **How to apply:** a new non-Rust file read at build time (`include_str!`, `include_bytes!`, `build.rs`, `sqlx::migrate!`, an askama `#[template]` directory) goes in the filter in `packages.nix`, or the Nix build fails while `cargo build` works.
