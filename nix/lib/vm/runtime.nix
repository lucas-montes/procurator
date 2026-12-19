# What makes a Procurator VM a base the worker runs services on
# (context/specs/deployment-schema.md, "The VM is a base"; T02 findings
# S1–S9 in context/plans/deploy-and-atlas.md):
# - the root is in memory, and /nix/store is the worker's store, shared
#   read-only over virtiofs (tag `store`);
# - systemd's D-Bus is reachable from the host on vsock port `busPort`
#   (`systemd-stdio-bridge` per connection, no guest code); whoever can
#   open the VM's vsock socket controls its systemd as root, so the worker
#   keeps that socket to itself;
# - systemd sends READY=1 to the host on vsock port `notifyPort` (the
#   `vmm.notify_socket` credential) once the VM is up;
# - CPUs and memory added by hotplug are onlined, and memory can be
#   unplugged again (`memhp_default_state=online_movable`);
# - per-unit IP, memory and IO accounting are on for every unit;
# - boot is trimmed: no firewall, no journal catalog update, no setuid
#   wrappers, no Nix daemon (the initrd is systemd's, the only one in
#   nixpkgs).
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.procurator.vm.runtime;
in {
  options.procurator.vm.runtime = {
    busPort = lib.mkOption {
      type = lib.types.port;
      default = 5000;
      description = "The vsock port systemd's D-Bus listens on, for the worker.";
    };
    notifyPort = lib.mkOption {
      type = lib.types.port;
      default = 5001;
      description = "The host's vsock port systemd sends READY=1 to.";
    };
    rootSize = lib.mkOption {
      type = lib.types.str;
      default = "50%";
      description = "The in-memory root's size limit (tmpfs `size=`).";
    };
  };

  config = {
    fileSystems = {
      "/" = {
        device = "none";
        fsType = "tmpfs";
        options = ["mode=0755" "size=${cfg.rootSize}"];
      };
      "/nix/store" = {
        device = "store";
        fsType = "virtiofs";
        options = ["ro"];
        neededForBoot = true;
      };
    };

    # Volumes are formatted ext4 on their first mount (service_runtime's
    # `mount_volume` runs mkfs.ext4 in the guest).
    environment.systemPackages = [pkgs.e2fsprogs];

    boot = {
      initrd = {
        availableKernelModules = ["virtiofs"];
        # Why uncompressed: the initrd is read from the host's store, so
        # its size costs nothing, and unpacking it costs boot time.
        compressor = "cat";
        systemd.tpm2.enable = false;
        services.lvm.enable = false;
      };
      kernelModules = ["virtio_mem" "vmw_vsock_virtio_transport"];
      kernelParams = [
        "memhp_default_state=online_movable"
        # Why: without a known type and size, systemd queries the serial
        # console and waits for answers no one sends, at each start.
        "systemd.tty.term.console=vt220"
        "systemd.tty.rows.console=24"
        "systemd.tty.columns.console=80"
        "systemd.tty.term.ttyS0=vt220"
        "systemd.tty.rows.ttyS0=24"
        "systemd.tty.columns.ttyS0=80"
        "systemd.set_credential=vmm.notify_socket:vsock-stream:2:${toString cfg.notifyPort}"
      ];
    };

    # Hotplugged CPUs come up offline otherwise (finding S2).
    services.udev.extraRules = ''
      SUBSYSTEM=="cpu", ACTION=="add", ATTR{online}="1"
    '';

    systemd = {
      settings.Manager = {
        DefaultIPAccounting = true;
        DefaultMemoryAccounting = true;
        DefaultIOAccounting = true;
      };

      sockets.procurator-bus = {
        description = "systemd's D-Bus for the Procurator worker, on vsock";
        wantedBy = ["sockets.target"];
        socketConfig = {
          ListenStream = "vsock::${toString cfg.busPort}";
          Accept = true;
        };
      };
      services."procurator-bus@" = {
        description = "D-Bus bridge for one worker connection";
        serviceConfig = {
          ExecStart = "${config.systemd.package}/bin/systemd-stdio-bridge";
          StandardInput = "socket";
          StandardOutput = "socket";
          StandardError = "journal";
        };
      };

      # Boot trims (finding "Boot to READY=1 is about 11.0 s"): units a
      # VM without logins, consoles or kernel debugging never uses.
      services.systemd-journal-catalog-update.enable = false;
      services.lastlog2-import.enable = lib.mkForce false;
      suppressedSystemUnits = [
        "sys-kernel-debug.mount"
        "sys-kernel-tracing.mount"
        "sys-kernel-config.mount"
        "sys-fs-fuse-connections.mount"
        "dev-hugepages.mount"
      ];
      tpm2.enable = false;
    };

    networking = {
      firewall.enable = false;
      # No DNS servers are set in a VM yet; resolvconf only cost boot time.
      resolvconf.enable = false;
    };
    console.enable = false;
    # The clock comes from KVM (kvm-clock); no NTP.
    services.timesyncd.enable = false;
    # No NSS modules, so nothing needs the cache daemon.
    services.nscd.enable = false;
    system.nssModules = lib.mkForce [];
    # No logins: the serial console carries boot output only.
    systemd.services."serial-getty@ttyS0".enable = false;
    systemd.services."getty@tty1".enable = false;
    systemd.services."autovt@".enable = false;
    security.enableWrappers = false;
    nix.enable = false;
  };
}
