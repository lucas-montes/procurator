# One crane package per workspace member of the root Cargo.toml, named after
# the member's `package.name`. The dependencies are built once, in
# `cargoArtifacts`, and every package starts from them.
{
  pkgs,
  craneLib,
}:
let
  inherit (pkgs) lib;
  root = ../.;

  # Cargo sources plus the non-Rust files the build reads: capnp schemas,
  # SQL migrations, templates and include_str! assets.
  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (craneLib.fileset.commonCargoSources root)
      (lib.fileset.fileFilter (f: f.hasExt "capnp" || f.hasExt "sql") root)
      ../ui/css
      ../ui/js
      ../console/assets
      ../repohub/templates
      ../autonix/templates
    ];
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
    buildInputs = [ pkgs.openssl ];
    doCheck = false;
  };

  cargoArtifacts = craneLib.buildDepsOnly commonArgs;

  crateOf =
    dir:
    let
      crate = (lib.importTOML (root + "/${dir}/Cargo.toml")).package;
    in
    lib.nameValuePair crate.name (
      craneLib.buildPackage (
        commonArgs
        // {
          inherit cargoArtifacts;
          pname = crate.name;
          version = crate.version or "0.1.0";
          cargoExtraArgs = "--locked -p ${crate.name}";
        }
      )
    );
in
lib.listToAttrs (map crateOf (lib.importTOML (root + "/Cargo.toml")).workspace.members)
