# The writable root disk a worker boots a VM from: one ext4 filesystem on
# /dev/vda, built as system.build.rawImage (and qcow2Image) with the files
# listed in procurator.vm.files copied in.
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
      additionalSpace = "512M";
      partitionTableType = "none";
      installBootLoader = false;
      copyChannel = false;
    };
in {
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
    description = "Files copied into the root disk image.";
  };

  config = {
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
