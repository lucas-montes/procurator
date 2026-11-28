{
  pkgs,
  nixpkgs,
  system,
}:

let
  # a VM from your NixOS modules, plus the files a worker boots it with
  mkVm = import ./mkVm.nix { inherit pkgs nixpkgs system; };

  # worker config builder — shared between apps.nix (dev) and service.nix (NixOS module)
  workerLib = import ./worker.nix { inherit pkgs; };

  # a repo's `procuratorDeployment` output, read by the CI and deployed
  deployment = import ./deployment.nix { inherit pkgs; };

  # kernel, initramfs and cmdline of a VM's NixOS config
  vmBoot = import ./vmBoot.nix { inherit (pkgs) lib; };

  # EXPERIMENTAL: a whole system (services + VMs) from one definition
  # (context/specs/system-model.md); a prototype to try the schema
  mkSystem = import ./system { inherit pkgs mkVm; };
in
{
  inherit mkVm workerLib deployment vmBoot mkSystem;
}
