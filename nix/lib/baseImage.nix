# Procurator's base VM image (context/specs/deployment-schema.md, "The VM
# is a base, the services run on it"): every VM boots it, and the worker
# creates the services on it as systemd units at run time. There is no
# disk: the root is in memory and /nix/store is the worker's store.
#
#   base = procurator.lib.${system}.baseImage;
#   base.kernel    # store path of the kernel
#   base.initrd    # store path of the initrd
#   base.cmdline   # the image's part; the worker appends procurator.ip= etc.
#   base.dir       # kernel, initrd and cmdline in one directory
#
# What the worker relies on (nix/lib/vm/runtime.nix):
# - virtiofs tag `store` for /nix/store;
# - systemd's D-Bus on vsock port 5000;
# - READY=1 to the host on vsock port 5001;
# - the journal on vsock port 1024 (nix/lib/vm/guest-agent.nix).
{
  pkgs,
  nixpkgs,
  system,
}: let
  inherit (pkgs) lib;

  built = nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      ./vm/base.nix
      ./vm/kernel-modules.nix
      ./vm/guest-agent.nix
      ./vm/runtime.nix
      {
        nixpkgs.pkgs = pkgs;
        networking.hostName = "procurator-vm";
      }
    ];
  };
  inherit (built) config;

  kernel = "${config.boot.kernelPackages.kernel}/${config.system.boot.loader.kernelFile}";
  initrd = "${config.system.build.initialRamdisk}/${config.system.boot.loader.initrdFile}";
  cmdline = lib.concatStringsSep " " (
    config.boot.kernelParams ++ ["init=${config.system.build.toplevel}/init"]
  );

  # Symlinks, not copies: the store already holds the files.
  dir = pkgs.runCommand "procurator-base-image" {} ''
    mkdir -p $out
    ln -s ${kernel} $out/kernel
    ln -s ${initrd} $out/initrd
    printf '%s' '${cmdline}' > $out/cmdline
  '';
in {
  inherit dir kernel initrd cmdline;
}
