# A Procurator VM image: the kernel, initrd, writable root disk and kernel
# command line a worker boots a VM with, in one directory (platform-local T10).
# Only the full root disk mode; the store-image mode is not here.
#
#   image = procurator.lib.${system}.vmImage { modules = [ ./vm.nix ]; };
#   image.dir      # a directory: kernel, initrd, rootfs.img, cmdline
#   image.kernel   # the same files, by path
#   image.initrd
#   image.disk
#   image.cmdline  # the image's part; the worker appends procurator.ip= etc.
#
# The VM itself is yours: `modules` are NixOS modules. The VM modules in
# ./vm add what a Procurator VM needs (boot, root disk, slim kernel modules,
# the journal to the worker over vsock).
{
  pkgs,
  nixpkgs,
  system,
}:
{
  modules ? [ ],
}:
let
  inherit (pkgs) lib;

  built = nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      ./vm/base.nix
      ./vm/disk-image.nix
      ./vm/kernel-modules.nix
      ./vm/guest-agent.nix
      {
        nixpkgs.pkgs = pkgs;
      }
      {
        # disk-image.nix reads this; the store image is not built here.
        options.procurator.vm.storeImage.enable = lib.mkOption {
          type = lib.types.bool;
          default = false;
          readOnly = true;
          description = "Always off: this builder makes the root disk only.";
        };
      }
    ] ++ modules;
  };
  inherit (built) config;

  kernel = "${config.boot.kernelPackages.kernel}/${config.system.boot.loader.kernelFile}";
  initrd = "${config.system.build.initialRamdisk}/initrd";
  disk = "${config.system.build.rawImage}/nixos.img";
  cmdline = lib.concatStringsSep " " (
    config.boot.kernelParams ++ [ "init=${config.system.build.toplevel}/init" ]
  );

  # Symlinks, not copies: the store already holds the files, and the worker
  # copies the root disk for each VM it starts.
  dir = pkgs.runCommand "procurator-vm-image" { } ''
    mkdir -p $out
    ln -s ${kernel} $out/kernel
    ln -s ${initrd} $out/initrd
    ln -s ${disk} $out/rootfs.img
    printf '%s' '${cmdline}' > $out/cmdline
  '';
in
{
  inherit dir kernel initrd cmdline;
  disk = "${dir}/rootfs.img";
}
