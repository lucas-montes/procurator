# A repository's `procuratorDeployment` flake output: the file the CI reads
# after a passing run on the deploy branch and hands to the control plane
# (format version 1, validated by ci_service/src/domain/deploy.rs).
#
# Each VM is a NixOS system made with `mkVm` (direct kernel boot, raw root
# disk). The file references the kernel, initrd, toplevel and disk image, so
# building it builds them, and the CI pushes them to the cache with it.
#
#   vm = procurator.libs.${system}.mkVm { modules = [ ./vm.nix ]; };
#   procuratorDeployment = procurator.libs.${system}.deployment {
#     vms.web = { worker = "worker-1"; nixos = vm.nixos; cpus = 2; memoryMiB = 1024; };
#   };
{ pkgs, lib ? pkgs.lib }:
{ vms }:
let
  vmBoot = import ./vmBoot.nix { inherit lib; };

  entry = id: vm:
    let
      config = vm.nixos.config;
    in
    # Format 1 has no store image or volumes: the worker copies one disk.
    assert lib.assertMsg (!(config.procurator.vm.storeImage.enable or false))
      "deployment: VM ${id} uses procurator.vm.storeImage, which format 1 cannot carry; build it without the store image";
    {
      inherit id;
      inherit (vm) worker;
      inherit (vmBoot config) kernel initramfs cmdline;
      disk = "${config.system.build.rawImage}/nixos.img";
      # The entry wins, then the VM's procurator.vm.cpus/memoryMiB.
      cpus = vm.cpus or config.procurator.vm.cpus or 1;
      memoryMiB = vm.memoryMiB or config.procurator.vm.memoryMiB or 1024;
    };
in
pkgs.writeText "procurator-deployment.json" (builtins.toJSON {
  version = 1;
  vms = lib.mapAttrsToList entry vms;
})
