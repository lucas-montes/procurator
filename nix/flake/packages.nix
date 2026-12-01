# Every Procurator Rust package, built with crane.
#
# Why crane: the workspace's dependencies are built once, in one derivation
# (`cargoArtifacts`), and every package and the clippy check start from it.
# A change to Procurator's own code rebuilds only Procurator's crates; the
# dependencies rebuild only when Cargo.lock or a Cargo.toml changes.
#
# Why the source filter: only what the Rust build reads is in `src`, so
# editing docs, context/, nix/ or examples/ rebuilds nothing.
{
  pkgs,
  workspaceRoot,
  crane,
}: let
  inherit (pkgs) lib;
  craneLib = crane.mkLib pkgs;

  root = toString workspaceRoot;
  # Non-Rust files the build reads: capnp schemas (commands/build.rs), SQL
  # migrations (sqlx::migrate!), askama templates (repohub, autonix), and
  # the assets compiled in with include_str! (ui/css, ui/js, console/assets).
  assetDirs = ["ui/css/" "ui/js/" "console/assets/" "repohub/templates/" "autonix/templates/"];
  src = lib.cleanSourceWith {
    src = workspaceRoot;
    name = "procurator-rust-source";
    filter = path: type: let
      rel = lib.removePrefix "${root}/" (toString path);
      base = baseNameOf rel;
    in
      type
      == "directory"
      || lib.hasSuffix ".rs" base
      || base == "Cargo.toml"
      || base == "Cargo.lock"
      || lib.hasSuffix ".capnp" base
      || lib.hasSuffix ".sql" base
      || lib.any (dir: lib.hasPrefix dir rel) assetDirs;
  };

  commonArgs = {
    inherit src;
    pname = "procurator-workspace";
    version = "0.1.0";
    strictDeps = true;
    nativeBuildInputs = [
      pkgs.pkg-config
      pkgs.capnproto
    ];
    buildInputs = [pkgs.openssl];
    doCheck = false;
  };

  # The workspace's dependencies, compiled once for every package below.
  cargoArtifacts = craneLib.buildDepsOnly commonArgs;

  mkRustPackage = cargoDir: let
    crate = craneLib.crateNameFromCargoToml {
      cargoToml = "${workspaceRoot}/${cargoDir}/Cargo.toml";
    };
  in
    craneLib.buildPackage (commonArgs
      // {
        inherit cargoArtifacts;
        inherit (crate) pname version;
        cargoExtraArgs = "--locked -p ${crate.pname}";
      });
in {
  packages = {
    cache = mkRustPackage "cache";
    ci_service = mkRustPackage "ci_service";
    worker = mkRustPackage "worker";
    cli = mkRustPackage "cli";
    control_plane = mkRustPackage "control_plane";
    console = mkRustPackage "console";
    repohub = mkRustPackage "repohub";
    # The root crate: the monolith, CI + repohub + cache in one binary.
    procurator = mkRustPackage ".";
  };

  # rustfmt and clippy over the whole workspace, on the shared dependencies.
  # flake.nix exposes it as checks.rust-lints.
  rust-lints = craneLib.cargoClippy (commonArgs
    // {
      inherit cargoArtifacts;
      pname = "procurator-rust-lints";
      cargoClippyExtraArgs = "--workspace --all-targets --all-features -- -D warnings";
      nativeBuildInputs = commonArgs.nativeBuildInputs ++ [pkgs.rustfmt];
      preBuild = ''
        cargo fmt --all -- --check
      '';
    });
}
