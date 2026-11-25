# Turns a NixOS description of a VM into what a Procurator worker boots.
#
# The VM itself (packages, services, users, files) is yours: pass NixOS
# modules (files, attrsets, or a flake's nixosModules.*) as `modules`, or an
# existing `nixosConfigurations.<name>` as `nixos`. Procurator adds only:
#   ./vm/base.nix         boot setup, network from the kernel command line
#   ./vm/disk-image.nix   a full root disk, copied per VM (the default)
#   ./vm/store-image.nix  or a shared read-only store image
#                         (procurator.vm.storeImage.{enable,writable})
#   ./vm/volumes.nix      persistent disks (procurator.vm.volumes)
#   ./vm/dns-filter.nix   optional DNS allow-list (procurator.vm.dnsFilter)
#
#   vm = procurator.libs.${system}.mkVm { modules = [ ./vm.nix ]; };
#   vm.nixos      # the NixOS system (what libs.deployment takes as `nixos`)
#   vm.boot       # { kernel, initramfs, cmdline, volumes } plus
#                 # `disk` (root disk) or `storeDisk` (store image)
#   vm.artifacts  # a directory with vmlinux, initrd, cmdline, volumes.json
#                 # and rootfs.img or store.img
{
  pkgs,
  nixpkgs,
  system,
}: {
  modules ? [],
  nixos ? null,
}: let
  inherit (pkgs) lib;

  vmModules = [
    ./vm/base.nix
    ./vm/disk-image.nix
    ./vm/store-image.nix
    ./vm/volumes.nix
    ./vm/dns-filter.nix
  ];

  built =
    if nixos == null
    then
      nixpkgs.lib.nixosSystem {
        inherit system;
        modules = vmModules ++ modules;
      }
    else nixos.extendModules {modules = vmModules ++ modules;};

  inherit (built) config;
  useStoreImage = config.procurator.vm.storeImage.enable;
  common = import ./vmBoot.nix {inherit lib;} config;

  # One entry per declared volume: the runner attaches a disk file of
  # sizeMiB with virtio serial = name (the guest formats it if blank).
  volumes =
    lib.mapAttrsToList (name: v: {
      inherit name;
      inherit (v) sizeMiB fsType mountPoint;
    })
    config.procurator.vm.volumes;

  boot =
    common
    // {inherit volumes;}
    // (
      if useStoreImage
      then {
        storeDisk = "${config.system.build.storeImage}";
        # regInfo cannot be in boot.kernelParams: the registration depends
        # on the system, and the system on its kernel parameters.
        cmdline = "${common.cmdline} regInfo=${config.system.build.regInfo}/registration";
      }
      else {disk = "${config.system.build.rawImage}/nixos.img";}
    );
in {
  nixos = built;
  inherit boot;

  # The worker and `pcr-worker-test` read these files. `cmdline` is the
  # image's own part; the runner appends procurator.ip=/gw=/pfx=.
  artifacts = pkgs.runCommand "pcr-worker-artifacts" {} ''
    mkdir -p "$out"
    cp -a ${boot.kernel} "$out/vmlinux"
    cp -a ${boot.initramfs} "$out/initrd"
    ${
      if useStoreImage
      then ''cp -a ${boot.storeDisk} "$out/store.img"''
      else ''cp -a ${boot.disk} "$out/rootfs.img"''
    }
    printf '%s' '${boot.cmdline}' > "$out/cmdline"
    printf '%s' '${builtins.toJSON volumes}' > "$out/volumes.json"
  '';
}
