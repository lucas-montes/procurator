{
  description = "Procurator: an orchestrator for your cluster";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
    sce.url = "github:crocoder-dev/shared-context-engineering";
  };

  outputs =
    {
      nixpkgs,
      rust-overlay,
      crane,
      sce,
      ...
    }:
    let
      # nixpkgs with rust-overlay, and the one Rust toolchain used by the dev
      # shell and by crane.
      pkgsFor =
        system:
        import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
      toolchainFor =
        pkgs: pkgs.rust-bin.stable.latest.default.override { extensions = [ "rust-src" ]; };

      # The Rust packages, built with crane on that toolchain (nix/packages.nix).
      packagesFor =
        system:
        let
          pkgs = pkgsFor system;
        in
        import ./nix/packages.nix {
          inherit pkgs;
          craneLib = (crane.mkLib pkgs).overrideToolchain toolchainFor;
        };

      system = "x86_64-linux";
      pkgs = pkgsFor system;

      # The base image every VM boots (nix/lib/baseImage.nix).
      baseImage = import ./nix/lib/baseImage.nix {
        inherit pkgs nixpkgs system;
      };
    in
    {
      lib.${system} = {
        inherit baseImage;
        # A deployment file's service entry (nix/lib/service.nix).
        service = import ./nix/lib/service.nix { inherit pkgs; };
        # A deployment file (nix/lib/deployment.nix).
        deployment = import ./nix/lib/deployment.nix { inherit pkgs baseImage; };
      };

      packages.${system} = packagesFor system // {
        base-image = baseImage.dir;
      };

      # Every Procurator role module. The modules have no package defaults;
      # this sets each one to the crane build for the host's system.
      nixosModules.default =
        { lib, pkgs, ... }:
        let
          packages = packagesFor pkgs.stdenv.hostPlatform.system;
        in
        {
          imports = [ ./nix/modules ];
          services.procurator = {
            worker.package = lib.mkDefault packages.worker;
            control-plane.package = lib.mkDefault packages.control_plane;
            console.package = lib.mkDefault packages.console;
            cache.package = lib.mkDefault packages.cache;
          };
        };

      # `nix run .#worker`: boots worker-2 in a QEMU VM (nix/dev/qemu-worker.nix).
      apps.${system}.worker = {
        type = "app";
        program = "${
          import ./nix/dev/qemu-worker.nix {
            inherit pkgs nixpkgs;
            packages = packagesFor system;
          }
        }/bin/worker";
      };

      devShells.${system}.default = pkgs.mkShell {
        name = "procurator";
        packages = [
          (toolchainFor pkgs)
          pkgs.pkg-config
          pkgs.capnproto
          pkgs.cloud-hypervisor
          sce.packages.${system}.default
        ];
        shellHook = ''
          export CARGO_MANIFEST_DIR="$PWD"
        '';
      };
    };
}
