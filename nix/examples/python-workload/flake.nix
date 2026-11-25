{
  description = "Python workload example for procurator worker";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";
    procurator.url = "path:../../..";
  };

  outputs = {
    self,
    nixpkgs,
    procurator,
    ...
  }: let
    system = "x86_64-linux";
    pkgs = import nixpkgs {inherit system;};
    pLibs = procurator.libs.${system};

    # The VM is described by ./vm.nix (any NixOS module); mkVm adds the boot
    # setup and root disk and gives back the system, its boot files and an
    # `artifacts` directory.
    #
    # `vm` has a full root disk: what format 1 deployments and today's worker
    # boot (the worker copies the disk per VM).
    vm = pLibs.mkVm {modules = [./vm.nix];};
    inherit (vm) artifacts;

    # `storeVm` is the same VM booted from a shared read-only store image
    # with a writable overlay, plus a persistent volume. Nothing is copied.
    storeVm = pLibs.mkVm {
      modules = [
        ./vm.nix
        {
          procurator.vm.storeImage = {
            enable = true;
            writable = true;
          };
          procurator.vm.volumes.data = {
            mountPoint = "/var/lib/data";
            sizeMiB = 1024;
          };
        }
      ];
    };
    inherit (storeVm) boot;

    # One blank sparse file per volume (kept across runs in ./volumes), each
    # attached with virtio serial = the volume's name; the guest formats it
    # on first boot.
    volumeArgs = pkgs.lib.concatMapStrings (v: ''
      [ -e "volumes/${v.name}.img" ] || truncate -s ${toString v.sizeMiB}M "volumes/${v.name}.img"
      DISKS+=("path=volumes/${v.name}.img,serial=${v.name}")
    '')
    boot.volumes;

    # Dev/test launcher. Creates tap69, attaches it to br0, runs the VM, then cleans up.
    # Requires root (sudo nix run .#runVm). In production the worker manages TAPs dynamically.
    runVm = pkgs.writeShellScriptBin "run-vm" ''
      set -euo pipefail

      KERNEL="${boot.kernel}"
      INITRD="${boot.initramfs}"
      STORE_DISK="${boot.storeDisk}"
      TAP="tap69"
      BRIDGE="br0"
      VM_IP="10.0.0.33"
      VM_GW="10.0.0.1"
      VM_PFX="8"

      CMDLINE="${boot.cmdline} procurator.ip=$VM_IP procurator.gw=$VM_GW procurator.pfx=$VM_PFX"

      # Set up TAP device and attach to bridge if not already done.
      # Requires root (script is typically run with sudo).
      if ip link show "$TAP" &>/dev/null; then
        ip link delete "$TAP" 2>/dev/null || true
      fi
      echo "Creating TAP device $TAP and attaching to $BRIDGE..."
      # https://www.networkmanager.dev/docs/api/latest/settings-tun.html
      ip tuntap add dev "$TAP" mode tap vnet_hdr
      ip link set "$TAP" master "$BRIDGE"
      ip link set "$TAP" up

      # The store image is attached read-only, straight from the Nix store.
      DISKS=("path=$STORE_DISK,readonly=on")
      mkdir -p volumes
      ${volumeArgs}

      # Clean up the TAP on exit; volumes stay.
      cleanup() {
        ip link delete "$TAP" 2>/dev/null || true
      }
      trap cleanup EXIT

      echo "=== Cloud Hypervisor VM ==="
      echo "  Kernel:  $KERNEL"
      echo "  Initrd:  $INITRD"
      echo "  Disks:   ''${DISKS[*]}"
      echo "  Cmdline: $CMDLINE"
      echo "  TAP:     $TAP -> $BRIDGE"
      echo ""

      # Sometimes, depending on the version of ch I need to specify image_type
      ${pkgs.cloud-hypervisor}/bin/cloud-hypervisor \
        --kernel "$KERNEL" \
        --initramfs "$INITRD" \
        --cmdline "$CMDLINE" \
        --disk "''${DISKS[@]}" \
        --console off \
        --serial tty \
        --cpus boot=2 \
        --memory size=1024M \
        --net tap="$TAP",mac=a4:a1:c2:00:00:01

      echo "=== Cloud Hypervisor VM stopped ==="
    '';
  in {
    packages.${system} = {
      inherit runVm artifacts;
      storeArtifacts = storeVm.artifacts;
    };

    # What the CI deploys after a passing run on `deploy.branch` (needs
    # `deploy.url` set in this repo's procurator.nix).
    procuratorDeployment = pLibs.deployment {
      vms.python-workload = {
        worker = "worker-1";
        inherit (vm) nixos;
        cpus = 2;
        memoryMiB = 1024;
      };
    };

    apps.${system} = {
      runVm = {
        type = "app";
        program = "${runVm}/bin/run-vm";
      };
    };
  };
}
