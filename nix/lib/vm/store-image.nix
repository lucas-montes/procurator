# Boot from a read-only Nix store image instead of a full root disk.
#
# With procurator.vm.storeImage.enable, the system closure is packed into
# one erofs image (system.build.storeImage, label "nix-store") that every VM
# of this system can share read-only: the runner attaches it as a disk and
# copies nothing. `/` is a tmpfs, so anything written outside volumes is
# lost on reboot.
#
#   storeImage.writable = false  /nix/store is the image itself (read-only)
#   storeImage.writable = true   /nix/store is an overlay: the image below,
#                                a tmpfs above, so the VM can add paths
#                                (nix build, switch-to-configuration)
#
# The Nix database is loaded at boot from `regInfo=<path>` on the kernel
# command line (mkVm adds it to boot.cmdline): referring to the
# registration from inside the system would make it depend on itself.
#
# Same approach as nixpkgs' qemu-vm.nix (useNixStoreImage, writableStore).
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.procurator.vm.storeImage;
  files = config.procurator.vm.files;
  label = "nix-store";

  regInfo = pkgs.closureInfo {rootPaths = [config.system.build.toplevel];};

  # Store paths at the image root (mounted at /nix/.ro-store), fixed UUID and
  # timestamps so the image is reproducible.
  storeImage =
    pkgs.runCommand "procurator-vm-store.erofs" {
      nativeBuildInputs = [pkgs.gnutar pkgs.erofs-utils];
    } ''
      tar --create \
        --absolute-names \
        --verbatim-files-from \
        --transform 'flags=rSh;s|/nix/store/||' \
        --transform 'flags=rSh;s|~nix~case~hack~[[:digit:]]\+||g' \
        --files-from ${pkgs.closureInfo {rootPaths = [config.system.build.toplevel regInfo];}}/store-paths \
        | mkfs.erofs \
          --quiet \
          --force-uid=0 \
          --force-gid=0 \
          -L ${label} \
          -U 5c1e6a0e-0b5a-4d1c-9a5e-70c0a7a70e01 \
          -T 0 \
          --hard-dereference \
          ${lib.optionalString (cfg.compression != null) "-z${cfg.compression}"} \
          --tar=f \
          "$out"
    '';
in {
  options.procurator.vm.storeImage = {
    enable = lib.mkEnableOption ''
      booting from a shared read-only store image (system.build.storeImage)
      with `/` on tmpfs, instead of a per-VM copy of a full root disk
    '';

    compression = lib.mkOption {
      type = lib.types.nullOr (lib.types.enum ["lz4" "lz4hc" "zstd"]);
      default = "lz4hc";
      description = ''
        erofs compression of the store image, or null for none. lz4hc
        reads fastest; zstd is a few percent smaller. Both shrink the image
        by about a third.
      '';
    };

    writable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Put a tmpfs overlay over the store image so the VM can add store
        paths (build, switch generations). Added paths live in memory and are
        lost on reboot.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    # A read-only store never runs Nix: leaving it out saves ~90 MiB.
    nix.enable = lib.mkDefault cfg.writable;

    fileSystems = {
      "/" = {
        device = "tmpfs";
        fsType = "tmpfs";
        options = ["mode=755"];
      };
      "/nix/.ro-store" = {
        device = "/dev/disk/by-label/${label}";
        fsType = "erofs";
        neededForBoot = true;
        options = ["ro"];
      };
      "/nix/store" =
        if cfg.writable
        then {
          overlay = {
            lowerdir = ["/nix/.ro-store"];
            upperdir = "/nix/.rw-store/upper";
            workdir = "/nix/.rw-store/work";
          };
          neededForBoot = true;
        }
        else {
          device = "/nix/.ro-store";
          options = ["bind"];
          neededForBoot = true;
        };
      "/nix/.rw-store" = lib.mkIf cfg.writable {
        device = "tmpfs";
        fsType = "tmpfs";
        options = ["mode=0755"];
        neededForBoot = true;
      };
    };

    boot.initrd.availableKernelModules = ["erofs" "overlay"];

    # Only a writable store can take the registration (it creates
    # /nix/store/.links); a read-only VM never runs Nix itself.
    boot.postBootCommands = lib.mkIf (config.nix.enable && cfg.writable) ''
      if [[ "$(cat /proc/cmdline)" =~ regInfo=([^ ]*) ]]; then
        ${config.nix.package.out}/bin/nix-store --load-db < ''${BASH_REMATCH[1]}
      fi
    '';

    # `/` is empty at every boot: copy procurator.vm.files in from the store.
    systemd.tmpfiles.rules = lib.concatMap (f: [
      "d ${builtins.dirOf f.dst} - - - -"
      "C+ ${f.dst} - - - - ${f.src}"
    ])
    files;

    system.build = {
      inherit storeImage regInfo;
    };
  };
}
