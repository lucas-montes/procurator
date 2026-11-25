# Turns a NixOS description of a VM into what a Procurator worker boots.
#
# The VM itself (packages, services, users, files) is yours: pass NixOS
# modules (files, attrsets, or a flake's nixosModules.*) as `modules`, or an
# existing `nixosConfigurations.<name>` as `nixos`. Procurator adds only the
# boot setup (./vm/base.nix), the root disk (./vm/disk-image.nix) and the
# optional DNS allow-list (./vm/dns-filter.nix, procurator.vm.dnsFilter).
#
#   vm = procurator.libs.${system}.mkVm { modules = [ ./vm.nix ]; };
#   vm.nixos      # the NixOS system (what libs.deployment takes as `nixos`)
#   vm.boot       # { kernel, initramfs, cmdline, disk } store paths
#   vm.artifacts  # a directory with vmlinux, initrd, rootfs.img, cmdline
{
  pkgs,
  nixpkgs,
  system,
}: {
  modules ? [],
  nixos ? null,
}: let
  vmModules = [
    ./vm/base.nix
    ./vm/disk-image.nix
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

  boot =
    import ./vmBoot.nix {inherit (pkgs) lib;} built.config
    // {disk = "${built.config.system.build.rawImage}/nixos.img";};
in {
  nixos = built;
  inherit boot;

  # The worker and `pcr-worker-test` read these four files. `cmdline` is the
  # image's own part; the worker appends procurator.ip=/gw=/pfx=.
  artifacts = pkgs.runCommand "pcr-worker-artifacts" {} ''
    mkdir -p "$out"
    cp -a ${boot.kernel} "$out/vmlinux"
    cp -a ${boot.initramfs} "$out/initrd"
    cp -a ${boot.disk} "$out/rootfs.img"
    printf '%s' '${boot.cmdline}' > "$out/cmdline"
  '';
}
