# The writable root disk a worker boots a VM from: one ext4 filesystem on
# /dev/vda, built as system.build.rawImage (and qcow2Image) with the files
# listed in procurator.vm.files copied in. The runner copies it per VM.
# Off when procurator.vm.storeImage.enable is set (./store-image.nix).
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.procurator.vm;

  buildImage = format:
    import "${pkgs.path}/nixos/lib/make-disk-image.nix" {
      inherit pkgs lib config format;
      contents =
        map (f: {
          source = f.src;
          target = f.dst;
        })
        cfg.files;
      diskSize = "auto";
      # Free space on top of the closure; data that must last goes on volumes.
      additionalSpace = "${toString cfg.rootDiskFreeMiB}M";
      partitionTableType = "none";
      installBootLoader = false;
      copyChannel = false;
    };
in {
  options.procurator.vm.rootDiskFreeMiB = lib.mkOption {
    type = lib.types.ints.positive;
    default = 128;
    description = ''
      Free space left in the full root disk for what the VM writes to `/`
      (logs, state not kept on a volume). Every VM start copies the disk.
    '';
  };

  options.procurator.vm.files = lib.mkOption {
    type = lib.types.listOf (lib.types.submodule {
      options = {
        src = lib.mkOption {
          type = lib.types.path;
          description = "File or directory to copy.";
        };
        dst = lib.mkOption {
          type = lib.types.str;
          description = "Absolute path in the VM's root disk.";
        };
      };
    });
    default = [];
    example = lib.literalExpression ''[ { src = ./test.py; dst = "/root/test.py"; } ]'';
    description = ''
      Files placed in the VM: copied into the root disk image, or, with a
      store image, copied from the store at every boot.
    '';
  };

  config = lib.mkIf (!config.procurator.vm.storeImage.enable) {
    boot.kernelParams = ["root=/dev/vda" "rw"];

    fileSystems."/" = {
      device = "/dev/vda";
      fsType = "ext4";
      autoResize = true;
      # reduce unnecessary writes
      options = ["noatime"];
    };

    system.build = {
      rawImage = buildImage "raw";
      qcow2Image = buildImage "qcow2";
    };
  };
}
