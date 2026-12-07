# Decision: the Rust crates are built with crane

Date: 2026-12-02, updated 2026-12-05 (lean root flake, `plans/platform-local.md` T03). Status: done (user: "change the builders to crane or some other nixpackage that reuse older builds to speed up").

- **What:**
  - `nix/packages.nix` builds every crate with crane (`github:ipetkov/crane`, unpinned); `flake.nix` calls it per system (`packagesFor`).
  - One package per `workspace.members` entry of the root `Cargo.toml`, named after the member's `package.name`.
  - One `buildDepsOnly` for the workspace (`cargoArtifacts`); each package (`buildPackage -p <crate>`) reuses it.
  - crane uses the rust-overlay toolchain (`rust-bin.stable.latest`, `overrideToolchain`), the same one as the dev shell: one toolchain everywhere.
  - Source: crane's `fileset.commonCargoSources` plus `.capnp` and `.sql` files and `ui/css/`, `ui/js/`, `console/assets/`, `repohub/templates/`, `autonix/templates/`.
  - The packages are exported as `packages.x86_64-linux`; `nixosModules.default` sets each module's `package` to them with `lib.mkDefault` (the modules have no package default, so they never depend on a hidden module argument).
- **Why:** naersk built the dependencies again for every crate, and its source was the whole repo, so a README edit rebuilt all of Rust. Now a Rust change rebuilds Procurator's crates only; a docs or Nix change rebuilds nothing.
- **Versions:** nixpkgs `nixos-26.11` and crane from its default branch (the user moved off 25.11 and the crane v0.23 pin, 2026-12-05).
- **How to apply:** a new non-Rust file read at build time (`include_str!`, `include_bytes!`, `build.rs`, `sqlx::migrate!`, an askama `#[template]` directory) goes in the fileset in `nix/packages.nix`, or the Nix build fails while `cargo build` works.
