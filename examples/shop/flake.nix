{
  description = "Shop example: the system-model schema on a real app (EXPERIMENTAL)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";
    procurator.url = "path:../..";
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
  };
}
