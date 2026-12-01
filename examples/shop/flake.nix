{
  description = "Shop example: the system-model schema on a real app (EXPERIMENTAL)";

  inputs = {
    procurator.url = "github:lucas-montes/procurator";
    # Why: one nixpkgs for the app and the VMs mkSystem builds.
    nixpkgs.follows = "procurator/nixpkgs";
  };

  outputs = {procurator, ...}: let
    system = "x86_64-linux";
    shop = procurator.libs.${system}.mkSystem {
      name = "shop";
      modules = [./procurator];
    };
    local = shop.environments.local;
  in {
    # nix run .#all : boot the `all` VM of the local environment
    # (STATE_DIR, SERIAL, TAP, IP... as for any mkVm runner).
    packages.${system} = {
      all = local.vms.all.runner;
      check = shop.check;
    };

    checks.${system}.procurator-system = shop.check;

    # What the CI deploys (format 2, one file per environment): the VMs and
    # the model (services, where they run, how they relate).
    procuratorRelease = shop.releases;
    # What a passing run on deploy.branch deploys (procurator.nix): the CI
    # reads one file, and a release says which environment it is.
    procuratorDeployment = shop.releases.prod;
  };
}
