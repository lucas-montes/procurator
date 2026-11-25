# Persistent disks a VM declares: procurator.vm.volumes.<name>.
#
# The runner (the worker, or a dev script) attaches one disk file per
# volume and sets its virtio serial to the volume's name; the guest mounts
# /dev/disk/by-id/virtio-<name> at `mountPoint` and formats it on first
# boot if it holds no filesystem yet. A blank sparse file of `sizeMiB` is
# therefore all the runner has to create. The volume outlives the VM:
# keeping the same file across redeploys keeps the data.
#
# Option names follow microvm.nix (mountPoint, size, fsType); the disk is
# found by serial instead of label because a fresh disk has no label yet.
{
  config,
  lib,
  ...
}: let
  volumes = config.procurator.vm.volumes;
in {
  options.procurator.vm.volumes = lib.mkOption {
    type = lib.types.attrsOf (lib.types.submodule {
      options = {
        mountPoint = lib.mkOption {
          type = lib.types.str;
          example = "/var/lib/postgresql";
          description = "Where the volume is mounted in the VM.";
        };
        sizeMiB = lib.mkOption {
          type = lib.types.ints.positive;
          description = "Size of the disk file the runner creates.";
        };
        fsType = lib.mkOption {
          type = lib.types.enum ["ext4" "xfs"];
          default = "ext4";
          description = "Filesystem made on first boot.";
        };
      };
    });
    default = {};
    example = lib.literalExpression ''{ data = { mountPoint = "/var/lib/data"; sizeMiB = 1024; }; }'';
    description = ''
      Persistent disks, attached by the runner with virtio serial = name.
      Names are at most 20 characters (the virtio-blk serial limit).
    '';
  };

  config = {
    assertions =
      lib.mapAttrsToList (name: _: {
        assertion = builtins.stringLength name <= 20 && builtins.match "[A-Za-z0-9_-]+" name != null;
        message = "procurator.vm.volumes.${name}: the name must be 1-20 characters of [A-Za-z0-9_-] (it is the disk's virtio serial)";
      })
      volumes;

    fileSystems = lib.mapAttrs' (name: v:
      lib.nameValuePair v.mountPoint {
        device = "/dev/disk/by-id/virtio-${name}";
        inherit (v) fsType;
        autoFormat = true;
        options = ["noatime" "x-systemd.device-timeout=10s"];
      })
    volumes;
  };
}
