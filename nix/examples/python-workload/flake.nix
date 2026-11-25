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
      name = "python-workload";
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
    # Dev/test launcher: creates tap69 on br0, then runs storeVm.runner, which
    # mkVm generates from the VM's own description (kernel, disks, volumes,
    # cpus, memory). Volume files stay in ./vm-state across runs.
    # Requires root (sudo nix run .#runVm). In production the worker manages TAPs.
    runVm = pkgs.writeShellScriptBin "run-vm" ''
      set -euo pipefail
      IP_BIN=${pkgs.iproute2}/bin/ip
      TAP="tap69"
      BRIDGE="br0"

      "$IP_BIN" link delete "$TAP" 2>/dev/null || true
      echo "Creating TAP device $TAP and attaching to $BRIDGE..."
      # https://www.networkmanager.dev/docs/api/latest/settings-tun.html
      "$IP_BIN" tuntap add dev "$TAP" mode tap vnet_hdr
      "$IP_BIN" link set "$TAP" master "$BRIDGE"
      "$IP_BIN" link set "$TAP" up
      trap '"$IP_BIN" link delete "$TAP" 2>/dev/null || true' EXIT

      TAP="$TAP" MAC=a4:a1:c2:00:00:01 IP=10.0.0.33 GW=10.0.0.1 PFX=8 \
        ${storeVm.runner}/bin/run-python-workload "$@"
    '';
  in {
    packages.${system} = {
      inherit runVm artifacts;
      storeArtifacts = storeVm.artifacts;
      # the generated launcher on its own (no tap: STATE_DIR, TAP, IP... from env)
      runner = storeVm.runner;
    };

    # What the CI deploys after a passing run on `deploy.branch` (needs
    # `deploy.url` set in this repo's procurator.nix).
    procuratorDeployment = pLibs.deployment {
      vms.python-workload = {
        worker = "worker-1";
        # cpus and memoryMiB come from procurator.vm in ./vm.nix
        inherit (vm) nixos;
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
