# mkVm eval test: real NixOS evaluation of VMs in both root modes (full
# disk, store image) with volumes and files. No image is built and nothing
# boots; it checks the filesystems, the boot files and what runners read.
#
# Run:
#   nix build .#checks.x86_64-linux.vm-eval
#
# Returns true on success, throws on failure.
{
  nixpkgs,
  system,
}: let
  pkgs = nixpkgs.legacyPackages.${system};
  inherit (pkgs) lib;
  helpers = import ./lib.nix {inherit lib;};
  inherit (helpers) assertEq;
  mkVm = import ../lib/mkVm.nix {inherit pkgs nixpkgs system;};

  probe = pkgs.writeText "probe" "hello";

  common = {
    procurator.vm.files = [
      {
        src = probe;
        dst = "/root/probe.txt";
      }
    ];
    procurator.vm.volumes.data = {
      mountPoint = "/var/lib/data";
      sizeMiB = 64;
    };
  };

  diskVm = mkVm {modules = [common];};
  storeVm = mkVm {
    modules = [
      common
      {procurator.vm.storeImage.enable = true;}
    ];
  };
  writableVm = mkVm {
    modules = [
      common
      {
        procurator.vm.storeImage = {
          enable = true;
          writable = true;
        };
      }
    ];
  };
  badVolume = mkVm {
    modules = [
      {
        procurator.vm.volumes."this-name-is-far-too-long" = {
          mountPoint = "/x";
          sizeMiB = 1;
        };
      }
    ];
  };

  sizedVm = mkVm {
    name = "sized";
    modules = [
      {
        procurator.vm = {
          cpus = 4;
          memoryMiB = 2048;
        };
      }
    ];
  };
  # Why: fromJSON refuses strings that refer to store paths.
  sizedFile = builtins.fromJSON (builtins.unsafeDiscardStringContext (import ../lib/deployment.nix {inherit pkgs;} {
      vms.sized = {
        worker = "w";
        inherit (sizedVm) nixos;
      };
    }).text);

  fs = vm: vm.nixos.config.fileSystems;
  params = vm: vm.nixos.config.boot.kernelParams;
  failed = vm: map (a: a.message) (lib.filter (a: !a.assertion) vm.nixos.config.assertions);
  hasInfix = lib.hasInfix;

  volumeEntry = [
    {
      name = "data";
      sizeMiB = 64;
      fsType = "ext4";
      mountPoint = "/var/lib/data";
    }
  ];
in
  # Full disk (default): ext4 root on /dev/vda, no store image.
  assert assertEq "disk: root" ((fs diskVm)."/".device) "/dev/vda";
  assert assertEq "disk: root= param" (lib.elem "root=/dev/vda" (params diskVm)) true;
  assert assertEq "disk: boot keys" (lib.attrNames diskVm.boot) ["cmdline" "disk" "initramfs" "kernel" "volumes"];
  assert assertEq "disk: no regInfo" (hasInfix "regInfo=" diskVm.boot.cmdline) false;
  #
  # Store image: tmpfs root, erofs by label, store bound read-only.
  assert assertEq "store: root" ((fs storeVm)."/".fsType) "tmpfs";
  assert assertEq "store: ro-store" {
    inherit ((fs storeVm)."/nix/.ro-store") device fsType neededForBoot;
  } {
    device = "/dev/disk/by-label/nix-store";
    fsType = "erofs";
    neededForBoot = true;
  };
  assert assertEq "store: bind" (lib.elem "bind" (fs storeVm)."/nix/store".options) true;
  assert assertEq "store: no rw-store" ((fs storeVm) ? "/nix/.rw-store") false;
  assert assertEq "store: no root= param" (lib.elem "root=/dev/vda" (params storeVm)) false;
  assert assertEq "store: boot keys" (lib.attrNames storeVm.boot) ["cmdline" "initramfs" "kernel" "storeDisk" "volumes"];
  assert assertEq "store: regInfo on cmdline" (hasInfix "regInfo=/nix/store/" storeVm.boot.cmdline) true;
  assert assertEq "store: files copied at boot"
  (lib.elem "C+ /root/probe.txt - - - - ${probe}" storeVm.nixos.config.systemd.tmpfiles.rules)
  true;
  assert assertEq "store: compressed" storeVm.nixos.config.procurator.vm.storeImage.compression "lz4hc";
  assert assertEq "store: no nix" storeVm.nixos.config.nix.enable false;
  #
  # Writable store: overlay over the image, upper on tmpfs.
  assert assertEq "writable: overlay" ((fs writableVm)."/nix/store".overlay.lowerdir) ["/nix/.ro-store"];
  assert assertEq "writable: rw-store" ((fs writableVm)."/nix/.rw-store".fsType) "tmpfs";
  assert assertEq "writable: nix" writableVm.nixos.config.nix.enable true;
  #
  # Small closure in every mode: no docs, nixpkgs source or installer tools.
  assert assertEq "slim" (let c = diskVm.nixos.config; in {
    docs = c.documentation.enable;
    nixPath = c.nixpkgs.flake.setNixPath;
    registry = c.nixpkgs.flake.setFlakeRegistry;
    installerTools = c.system.disableInstallerTools;
    defaultPackages = c.environment.defaultPackages;
    nix = c.nix.enable;
  }) {
    docs = false;
    nixPath = false;
    registry = false;
    installerTools = true;
    defaultPackages = [];
    nix = true;
  };
  # The aggregated tree is a buildEnv; `pkgs` lists what it links in.
  assert assertEq "slim: kernel modules tree" (hasInfix "-modules-vm" diskVm.nixos.config.system.modulesTree.drvAttrs.pkgs) true;
  assert assertEq "slim: no default initrd modules" diskVm.nixos.config.boot.initrd.includeDefaultModules false;
  assert assertEq "slim: root disk free space" diskVm.nixos.config.procurator.vm.rootDiskFreeMiB 128;
  #
  # Volumes, in both modes: found by virtio serial, formatted when blank.
  assert assertEq "volume: mount" {
    inherit ((fs storeVm)."/var/lib/data") device fsType autoFormat;
  } {
    device = "/dev/disk/by-id/virtio-data";
    fsType = "ext4";
    autoFormat = true;
  };
  assert assertEq "volume: disk mode" ((fs diskVm)."/var/lib/data".device) "/dev/disk/by-id/virtio-data";
  assert assertEq "volume: boot entry" storeVm.boot.volumes volumeEntry;
  assert assertEq "volume: name check" (failed badVolume) [
    "procurator.vm.volumes.this-name-is-far-too-long: the name must be 1-20 characters of [A-Za-z0-9_-] (it is the disk's virtio serial)"
  ];
  #
  # Format 1 deployments refuse store-image VMs.
  assert assertEq "deployment: refuses store image"
  (builtins.tryEval (import ../lib/deployment.nix {inherit pkgs;} {
      vms.x = {
        worker = "w";
        inherit (storeVm) nixos;
      };
    }).text).success
  false;
  #
  # Hypervisor spec: disks by role, resources, the same cmdline as boot.
  assert assertEq "hypervisor: store disks" (map (d: {inherit (d) role readonly;}) storeVm.hypervisor.disks) [
    {
      role = "store";
      readonly = true;
    }
    {
      role = "volume";
      readonly = false;
    }
  ];
  assert assertEq "hypervisor: store source" (lib.head storeVm.hypervisor.disks).source storeVm.boot.storeDisk;
  assert assertEq "hypervisor: disk roles" (map (d: d.role) diskVm.hypervisor.disks) ["root" "volume"];
  assert assertEq "hypervisor: root source" (lib.head diskVm.hypervisor.disks).source diskVm.boot.disk;
  assert assertEq "hypervisor: volume serial" (lib.last storeVm.hypervisor.disks).serial "data";
  assert assertEq "hypervisor: raw disks" (lib.unique (map (d: d.imageType) (storeVm.hypervisor.disks ++ diskVm.hypervisor.disks))) ["raw"];
  assert assertEq "hypervisor: cmdline" storeVm.hypervisor.cmdline storeVm.boot.cmdline;
  assert assertEq "hypervisor: default resources" {inherit (diskVm.hypervisor) cpus memoryMiB;} {
    cpus = 1;
    memoryMiB = 1024;
  };
  assert assertEq "hypervisor: declared resources" {inherit (sizedVm.hypervisor) cpus memoryMiB;} {
    cpus = 4;
    memoryMiB = 2048;
  };
  assert assertEq "deployment: resources from the VM" (map (v: {inherit (v) cpus memoryMiB;}) sizedFile.vms) [
    {
      cpus = 4;
      memoryMiB = 2048;
    }
  ];
  assert assertEq "runner: name" sizedVm.runner.name "run-sized";
  #
  # Same kernel and initrd in both modes; the system differs.
  assert assertEq "same kernel" storeVm.boot.kernel diskVm.boot.kernel;
    true
