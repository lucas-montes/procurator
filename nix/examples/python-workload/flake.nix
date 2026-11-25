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
    vm = pLibs.mkVm {modules = [./vm.nix];};
    inherit (vm) boot artifacts;

    # Dev/test launcher. Creates tap0 (if missing), attaches it to br0, runs the VM, then cleans up.
    # Requires root (sudo nix run .#runVm). In production the worker manages TAPs dynamically.
    runVm = pkgs.writeShellScriptBin "run-vm" ''
      set -euo pipefail

      KERNEL="${boot.kernel}"
      INITRD="${boot.initramfs}"
      STORE_DISK="${boot.disk}"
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

      DISK="$(mktemp ./nixos-vm.XXXXXX.img)"
      echo "Copying disk image to writable location: $DISK"
      cp --reflink=auto "$STORE_DISK" "$DISK"

      # Clean up disk and TAP on exit.
      cleanup() {
        rm -f "$DISK"
        ip link delete "$TAP" 2>/dev/null || true
      }
      trap cleanup EXIT

      echo "=== Cloud Hypervisor VM ==="
      echo "  Kernel:  $KERNEL"
      echo "  Initrd:  $INITRD"
      echo "  Disk:    $DISK"
      echo "  Cmdline: $CMDLINE"
      echo "  TAP:     $TAP -> $BRIDGE"
      echo ""

      # Sometimes, depending on the version of ch I need to specify image_type
      ${pkgs.cloud-hypervisor}/bin/cloud-hypervisor \
        --kernel "$KERNEL" \
        --initramfs "$INITRD" \
        --cmdline "$CMDLINE" \
        --disk path="$DISK",image_type="raw" \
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
