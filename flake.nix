{
  description = "Procurator an orchestrator framework for your cluster";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";
    rust-overlay.url = "github:oxalica/rust-overlay";
    flake-utils.url = "github:numtide/flake-utils";
    naersk.url = "github:nix-community/naersk";
    sce.url = "github:crocoder-dev/shared-context-engineering";
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      flake-utils,
      naersk,
      sce,
      ...
    }:
    {
      # Adds pkgs.cache, pkgs.ci_service, pkgs.worker, pkgs.cli,
      # pkgs.control_plane and pkgs.repohub to a consumer's pkgs set so the
      # NixOS modules' package defaults resolve out of the box.
      overlays.default = final: _: import ./nix/flake/overlay.nix {
        pkgs = final;
        src = self;
        inherit naersk;
      };

      stack = {
        logs = {
          dir = "./.procurator/logs";
          max_lines = 5000;
        };

        watch = {
          enable = false;
        };

        services = {
          cache = {
            cmd = "cargo run -p cache -- --config ./cache/example.toml";
            src = ".";
            ports = [ 8081 ];
            restart = "always";
            healthcheck = {
              test = "curl -fsS http://127.0.0.1:8081/healthz >/dev/null";
              interval_secs = 5;
              timeout_secs = 3;
              retries = 8;
            };
          };

          ci_service = {
            cmd = "cargo run -p ci_service -- --config ./ci_service/example.toml";
            src = ".";
            ports = [ 8082 ];
            dependsOn = [ "cache" ];
            restart = "always";
            healthcheck = {
              test = "curl -fsS http://127.0.0.1:8082/health >/dev/null";
              interval_secs = 5;
              timeout_secs = 3;
              retries = 8;
            };
          };

          repohub = {
            cmd = "cargo run -p repohub -- --config ./repohub/example.toml";
            src = ".";
            ports = [ 8083 ];
            dependsOn = [ "ci_service" ];
            restart = "always";
            healthcheck = {
              test = "curl -fsS http://127.0.0.1:8083/ >/dev/null";
              interval_secs = 5;
              timeout_secs = 3;
              retries = 8;
            };
          };
        };
      };
    }
    // flake-utils.lib.eachDefaultSystem (
      system:
      let
        overlays = [ (import rust-overlay) ];
        pkgs = import nixpkgs {
          inherit system overlays;
        };

        workspaceRoot = import ./nix/flake/workspaceRoot.nix {
          inherit pkgs;
          src = ./.;
        };

        rust-bin-custom = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" ];
        };

        packageSet = import ./nix/flake/packages.nix {
          inherit pkgs workspaceRoot naersk;
        };

        workerLib = import ./nix/lib/worker.nix { inherit pkgs; };

        appSet = import ./nix/flake/apps.nix {
          inherit pkgs flake-utils workerLib;
          packages = packageSet;
        };

        # Every service on two VMs (needs KVM, nested on the worker):
        # push → CI → cache → control plane → worker → VM → console.
        # The check runs it; `nix run .#dev-cluster` boots it to play with.
        devCluster =
          let
            overlaidPkgs = pkgs.extend (
              final: _: import ./nix/flake/overlay.nix {
                pkgs = final;
                src = ./.;
                inherit naersk;
              }
            );
          in
          overlaidPkgs.testers.runNixOSTest (import ./nix/tests/dev-cluster {
            pkgs = overlaidPkgs;
            inherit nixpkgs;
          });
        # `nix run .#dev-worker-<n>`: test-only workers in QEMU, each an
        # isolated stand-in for a remote server, for the `cargo run` monolith.
        devWorker = import ./nix/dev/worker-vm.nix {
          pkgs = pkgs.extend (
            final: _: import ./nix/flake/overlay.nix {
              pkgs = final;
              src = ./.;
              inherit naersk;
            }
          );
          inherit nixpkgs;
        };
        # One line per worker, each sized like a different server. A new
        # one also goes in dev/control-plane.toml (`[[workers]]`, or it gets
        # no VMs), dev/console*.toml and dev/repohub.toml (`worker_addrs`).
        # dev-worker-1 is the no-root stand-in for the host worker
        # (dev/worker.json, also worker-1): run one or the other.
        devWorkers = map (spec: {
          name = "dev-worker-${toString spec.index}";
          value = devWorker spec;
        }) [
          { index = 1; cores = 2; memoryMiB = 4096; diskMiB = 20480; }
          { index = 2; cores = 2; memoryMiB = 3072; diskMiB = 15360; }
          { index = 3; cores = 4; memoryMiB = 6144; diskMiB = 40960; }
        ];
      in
      {
        nixosModules.procurator = import ./nix/modules;

        libs = import ./nix/lib {
          inherit pkgs nixpkgs system;
        };

        packages = packageSet // {
          default = packageSet.worker;
        } // builtins.listToAttrs devWorkers;

        apps = appSet.apps // {
          dev-cluster = {
            type = "app";
            program = "${devCluster.driverInteractive}/bin/nixos-test-driver";
            meta.description = "Boot the dev cluster (monolith + worker VMs) in the test driver's REPL";
          };
        } // builtins.listToAttrs (map (worker: {
          inherit (worker) name;
          value = {
            type = "app";
            program = "${worker.value}/bin/procurator-${worker.name}";
            meta.description = "Boot ${worker.name}, a test-only worker in an isolated QEMU VM, for the `cargo run` monolith (dev/)";
          };
        }) devWorkers);

        devShells.default = import ./nix/flake/shell.nix {
          inherit pkgs rust-bin-custom;
          sce = sce.packages.${system}.default;
        };

        checks =
          let
            # Pure-eval module tests (see nix/tests/*-fast.nix): force the
            # evaluation inside a check derivation, no builds, no VM.
            fastTest = name: file:
              pkgs.runCommand name {
                result = toString (
                  import file { lib = pkgs.lib; }
                );
              } "touch $out";
          in
          let
            # Pure NixOS eval: all five services composed into one real
            # system. Proves the modules wire their units/users/configs
            # under real option semantics (no build, no VM).
            services-system-eval =
              let
                overlaidPkgs = pkgs.extend (
                  final: _: import ./nix/flake/overlay.nix {
                    pkgs = final;
                    src = ./.;
                    inherit naersk;
                  }
                );
              in
              pkgs.runCommand "nixos-services-eval" {
                result = import ./nix/tests/services-system-eval.nix {
                  lib = nixpkgs.lib;
                  pkgs = overlaidPkgs;
                };
              } "touch $out";

            # rustfmt and clippy over the whole workspace. Why naersk: the
            # sandbox has no network, and naersk vendors the crates from
            # Cargo.lock, as for the packages.
            rust-lints = (pkgs.callPackage naersk {}).buildPackage {
              pname = "procurator-rust-lints";
              version = "0.1.0";
              src = workspaceRoot;
              mode = "clippy";
              cargoBuildOptions = opts: opts ++ ["--workspace" "--all-targets" "--all-features"];
              cargoClippyOptions = _: ["-D" "warnings"];
              nativeBuildInputs = [pkgs.pkg-config pkgs.capnproto pkgs.rustfmt];
              buildInputs = [pkgs.openssl];
              preBuild = ''
                cargo fmt --all -- --check
              '';
            };
          in
          {
            inherit rust-lints services-system-eval;

            # mkVm in both root modes (disk, store image) with volumes;
            # NixOS eval only, no image built.
            vm-eval = pkgs.runCommand "vm-eval" {
              result = import ./nix/tests/vm-eval.nix { inherit nixpkgs system; };
            } "touch $out";

            # mkSystem release format 2 (nix/lib/system/release.nix); eval only.
            system-release = pkgs.runCommand "system-release" {
              result = import ./nix/tests/system-release.nix { inherit nixpkgs system; };
            } "touch \$out";

            nixos-worker-fast = fastTest "nixos-worker-fast" ./nix/tests/worker-service-fast.nix;
            nixos-cache-fast = fastTest "nixos-cache-fast" ./nix/tests/cache-fast.nix;
            nixos-ci-service-fast = fastTest "nixos-ci-service-fast" ./nix/tests/ci-service-fast.nix;
            nixos-ci-builder-fast = fastTest "nixos-ci-builder-fast" ./nix/tests/ci-builder-fast.nix;
            deployment-fast = fastTest "deployment-fast" ./nix/tests/deployment-fast.nix;
            nixos-repohub-fast = fastTest "nixos-repohub-fast" ./nix/tests/repohub-fast.nix;
            nixos-control-plane-fast = fastTest "nixos-control-plane-fast" ./nix/tests/control-plane-fast.nix;
            nixos-console-fast = fastTest "nixos-console-fast" ./nix/tests/console-fast.nix;

            # Real VM test (needs KVM): git server, CI and cache on one node,
            # with real builds. Slow; build it on its own.
            nixos-ci-e2e = import ./nix/tests/ci-e2e.nix {
              pkgs = pkgs.extend (
                final: _: import ./nix/flake/overlay.nix {
                  pkgs = final;
                  src = ./.;
                  inherit naersk;
                }
              );
            };

            # Slow (two VMs, a nested one, real deploy); build it on its own.
            nixos-dev-cluster = devCluster;

            # The monolith composed as a NixOS system (eval only).
            nixos-monolith-eval =
              let
                overlaidPkgs = pkgs.extend (
                  final: _: import ./nix/flake/overlay.nix {
                    pkgs = final;
                    src = ./.;
                    inherit naersk;
                  }
                );
              in
              pkgs.runCommand "nixos-monolith-eval" {
                result = import ./nix/tests/monolith-system-eval.nix {
                  lib = nixpkgs.lib;
                  pkgs = overlaidPkgs;
                };
              } "touch $out";
          };
      }
    );
}
