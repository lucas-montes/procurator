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
#   ./vm/resources.nix    procurator.vm.cpus, procurator.vm.memoryMiB
#   ./vm/dns-filter.nix   optional DNS allow-list (procurator.vm.dnsFilter)
#   ./vm/kernel-modules.nix  only the kernel modules a VM can use
#                         (procurator.vm.kernelModules.{slim,keep})
#   ./vm/guest-agent.nix  the journal to the worker over vsock: logs and
#                         health checks (procurator.vm.guestAgent)
#
#   vm = procurator.libs.${system}.mkVm { modules = [ ./vm.nix ]; };
#   vm.nixos       # the NixOS system (what libs.deployment takes as `nixos`)
#   vm.boot        # { kernel, initramfs, cmdline, volumes } plus
#                  # `disk` (root disk) or `storeDisk` (store image)
#   vm.hypervisor  # everything a runner passes to cloud-hypervisor, as data
#   vm.runner      # a launcher built from vm.hypervisor (../vmRunner.nix)
#   vm.artifacts   # a directory with vmlinux, initrd, cmdline, volumes.json,
#                  # hypervisor.json and rootfs.img or store.img
{
  pkgs,
  nixpkgs,
  system,
}: {
  modules ? [],
  nixos ? null,
  # names the runner (run-<name>)
  name ? "vm",
}: let
  inherit (pkgs) lib;

  vmModules = [
    ./vm/base.nix
    ./vm/disk-image.nix
    ./vm/store-image.nix
    ./vm/volumes.nix
    ./vm/resources.nix
    ./vm/dns-filter.nix
    ./vm/kernel-modules.nix
    ./vm/guest-agent.nix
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

  # The VM's side of a cloud-hypervisor call, as data. Disks, in order:
  #   root    copy `source` per start, writable   (full-disk VMs)
  #   store   attach `source` read-only, shared   (store-image VMs)
  #   volume  a disk file of sizeMiB, kept, with virtio serial = `serial`
  # The runner adds what depends on the host: tap, MAC, procurator.ip/gw/pfx
  # and where disk copies and volume files live.
  # Every disk is raw and says so: cloud-hypervisor ≥ 52 blocks writes to
  # sector 0 of an auto-detected image, which breaks mkfs on a new volume.
  hypervisor = {
    inherit (boot) kernel initramfs cmdline;
    inherit (config.procurator.vm) cpus memoryMiB;
    disks = map (d: d // {imageType = "raw";}) (
      (
        if useStoreImage
        then [
          {
            role = "store";
            source = boot.storeDisk;
            readonly = true;
          }
        ]
        else [
          {
            role = "root";
            source = boot.disk;
            readonly = false;
          }
        ]
      )
      ++ map (v: {
        role = "volume";
        inherit (v) name sizeMiB fsType;
        serial = v.name;
        readonly = false;
      })
      volumes
    );
  };
in {
  nixos = built;
  inherit boot hypervisor;

  runner = import ./vmRunner.nix {inherit pkgs name hypervisor;};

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
    printf '%s' '${builtins.toJSON hypervisor}' > "$out/hypervisor.json"
  '';
}
