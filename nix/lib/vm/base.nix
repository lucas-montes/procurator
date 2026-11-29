# Boot and runtime basics shared by every Procurator VM (worker workloads and
# CI builder VMs): cloud-hypervisor direct kernel boot and the network
# address read from the kernel command line. The root filesystem comes from
# ./disk-image.nix or ./store-image.nix.
{
  lib,
  pkgs,
  modulesPath,
  ...
}: {
  # Not profiles/qemu-guest.nix: cloud-hypervisor has no virtio-gpu, scsi
  # or 9p; the virtio modules it does use are listed below.
  imports = [
    # No docs, no default packages (perl, rsync, strace), no udisks.
    "${modulesPath}/profiles/minimal.nix"
  ];

  # Why: keeps the VM closure small (with ./kernel-modules.nix, 1.1 GiB →
  # ~530 MiB for an empty store-image VM).
  # Each line is mkDefault, so a VM that needs one back sets it.
  # No copy of the nixpkgs source in the closure (~190 MiB): it is only
  # there for `nix-shell -p` and `nix run nixpkgs#…` inside the VM.
  nixpkgs.flake = {
    setNixPath = lib.mkDefault false;
    setFlakeRegistry = lib.mkDefault false;
  };
  # nixos-rebuild-ng pulls Python (~110 MiB); VMs are replaced, not rebuilt.
  system.disableInstallerTools = lib.mkDefault true;

  # Boot configuration for Cloud Hypervisor (direct kernel boot)
  boot = {
    loader = {
      grub.enable = false;
      # remove boot menu delay
      timeout = 0;
    };
    initrd.availableKernelModules = [
      "virtio_pci"
      "virtio_blk"
      "virtio_net"
      "virtio_console"
    ];
    # The defaults are SATA, USB keyboards and LVM: none exist in a VM.
    initrd.includeDefaultModules = lib.mkDefault false;
    kernelModules = ["virtio_balloon" "virtio_rng"];
    kernelParams = [
      "console=ttyS0"
      # fsck = "file system check" — it verifies and repairs filesystem inconsistencies at boot. Skipping it (fsck.mode=skip) makes boot faster but risks undetected corruption after an unclean shutdown.
      "fsck.mode=skip"
      "quiet"

      "net.ifnames=0"
      "biosdevname=0"
    ];
  };

  networking = {
    hostName = lib.mkDefault "cloud-vm";
    useDHCP = false;
  };

  services = {
    # Off: its timer delayed boot (minimal.nix only sets it as a default).
    logrotate.enable = false;
    # limit journal disk usage to avoid long journal maintenance stalls
    journald = {
      extraConfig = "SystemMaxUse=50m";
    };
  };

  users.users.root = {
    # lingering means the user session manager keeps running even when no user is logged in. For a VM where root just runs a workload, this is unnecessary
    linger = false;
  };

  # https://wiki.archlinux.org/title/Improving_performance#Storage_devices
  # https://majiehong.com/post/2021-07-30_slow_nixos_startup/
  # Mask blocking wait-online / settle units that commonly delay boot.
  systemd.services = {
    oomd.enable = true; #This one we might want to keep it disabled?
    NetworkManager-wait-online.enable = false;
    systemd-udev-settle.enable = false;
    # this is the systemd user session manager for root (uid 0). It enables per-user systemd services, timers, and socket activation under the root user. If you don't run any user-level systemd units for root,
    "user@0".enable = false;

    # Parse procurator.* tokens from /proc/cmdline and apply them to eth0.
    # Runs before network.target so SSH and dnsmasq come up with a real address.
    procurator-netcfg = {
      description = "Apply procurator.ip=/gw=/pfx= from /proc/cmdline";
      wantedBy = ["network.target" "multi-user.target"];
      before = ["network.target"];
      after = ["systemd-udevd.service"];
      unitConfig.DefaultDependencies = false;
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
      };
      path = [pkgs.iproute2 pkgs.gawk];
      script = ''
        set -eu
        CMDLINE=$(cat /proc/cmdline)
        get() { echo "$CMDLINE" | awk -v k="$1" '{for(i=1;i<=NF;i++) if($i ~ "^"k"=") {sub("^"k"=","",$i); print $i; exit}}'; }
        IP=$(get procurator.ip)
        GW=$(get procurator.gw)
        PFX=$(get procurator.pfx)
        if [ -z "$IP" ] || [ -z "$GW" ] || [ -z "$PFX" ]; then
          echo "procurator-netcfg: missing procurator.ip/gw/pfx on cmdline" >&2
          exit 1
        fi
        # Wait briefly for eth0 to appear (virtio_net loads via udev in stage 2).
        for i in 1 2 3 4 5; do
          ip link show eth0 >/dev/null 2>&1 && break
          sleep 0.2
        done
        ip link set eth0 up
        ip addr replace "$IP/$PFX" dev eth0
        ip route replace default via "$GW" dev eth0
      '';
    };
  };

  system.stateVersion = "25.11";
}
