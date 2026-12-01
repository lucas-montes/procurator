# EXPERIMENTAL prototype of `libs.<system>.mkSystem` (see ./options.nix).
#
#   shop = procurator.libs.${system}.mkSystem {
#     name = "shop";
#     modules = [ ./procurator ];
#   };
#   shop.environments.<env>.config     # the evaluated services and vms
#   shop.environments.<env>.vms.<vm>   # mkVm results (nixos, boot, runner, ...)
#   shop.check                         # fails on schema errors in any environment
#   shop.releases.<env>                # format 2 release file (./release.nix)
{
  pkgs,
  mkVm,
}: {
  name,
  modules,
  environments ? ["local" "staging" "prod"],
}: let
  inherit (pkgs) lib;

  evaluate = env:
    (lib.evalModules {
      modules =
        [
          ./options.nix
          {
            procurator = {
              inherit name;
              environment = env;
            };
          }
        ]
        ++ modules;
      specialArgs = {inherit pkgs;};
    })
    .config;

  checked = env: let
    config = evaluate env;
    errors = config.procurator.errors;
  in
    if errors != []
    then throw "procurator system ${name} (${env}):\n  ${lib.concatStringsSep "\n  " errors}"
    else lib.foldr lib.warn config config.procurator.warnings;

  # Keys of a VM that are not procurator.vm.* options.
  ownKeys = ["services" "nixos" "labels" "worker" "_module"];

  build = env: let
    config = checked env;
  in {
    inherit config;
    vms =
      lib.mapAttrs (vmName: vm:
        mkVm {
          name = "${name}-${env}-${vmName}";
          modules = [
            (import ./vm.nix {
              inherit lib pkgs vmName;
              system = config;
            })
            {procurator.vm = removeAttrs vm ownKeys;}
            {procurator.vm.storeImage.enable = lib.mkDefault true;}
            vm.nixos
          ];
        })
      config.vms;
  };

  built = lib.genAttrs environments build;

  release = env:
    import ./release.nix {inherit lib pkgs;} {
      inherit name;
      environment = env;
      inherit (built.${env}) config vms;
    };
  released = lib.genAttrs environments release;
in {
  environments = built;

  # Format 2 release file per environment (./release.nix): what a repo's
  # `procuratorRelease.<env>` flake output exposes for the CI.
  releases = lib.mapAttrs (_: r: r.file) released;
  # The same, as Nix data (tests, other tooling).
  releaseData = lib.mapAttrs (_: r: r.data) released;

  # Forces every environment's schema checks and computed values (hosts,
  # ports), without building any VM.
  check = pkgs.runCommand "procurator-system-${name}-check" {
    summary = builtins.toJSON (lib.mapAttrs (_: e:
      lib.mapAttrs (_: s: {
        inherit (s) host;
        ports = lib.mapAttrs (_: p: p.port) s.ports;
      })
      e.config.services)
    built);
  } "echo \"$summary\" > $out";
}
