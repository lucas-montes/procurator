{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.procurator.worker;
  toml = pkgs.formats.toml { };
in
{
  imports = [ ./vmm.nix ];

  options.services.procurator.worker = {
    enable = lib.mkEnableOption "the Procurator worker";
    package = lib.mkOption { type = lib.types.package; };
    settings = lib.mkOption {
      inherit (toml) type;
      description = "The worker's TOML config, over the defaults in config.nix.";
    };
    # Hardware the inventory reports (plan T25). Off: those parts read "unknown".
    hardware = {
      lldp = lib.mkEnableOption "lldpd, so the inventory names each NIC's LLDP neighbour (`lldpcli`)";
      smart = lib.mkEnableOption "smartmontools on the worker's PATH; SMART stays unknown while the sandboxed worker may not open the disks";
      power = lib.mkEnableOption "reading RAPL's package energy counter (root-only by default) by the worker's group, for its power series";
    };
  };

  config = lib.mkIf cfg.enable {
    services.procurator.worker.settings = lib.mapAttrsRecursive (_: lib.mkDefault) (
      import ./config.nix {
        inherit pkgs;
        stateDir = "/var/lib/procurator-worker";
      }
    );

    users.users.procurator-worker = {
      isSystemUser = true;
      group = "procurator-worker";
      # /dev/kvm and /dev/net/tun (vmm.nix).
      extraGroups = [
        "kvm"
        "netdev"
      ]
      # lldpcli talks to lldpd's socket.
      ++ lib.optional cfg.hardware.lldp "_lldpd";
    };
    users.groups.procurator-worker = { };

    services.lldpd.enable = lib.mkIf cfg.hardware.lldp true;
    # The kernel keeps the counter root-only (energy side channels); the
    # worker's group may read package 0 only.
    systemd.tmpfiles.rules = lib.optional cfg.hardware.power
      "z /sys/class/powercap/intel-rapl:0/energy_uj 0440 root procurator-worker -";

    systemd.services.procurator-worker = {
      description = "Procurator worker";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      # nix-store: the worker substitutes the boot files a VM names. nft and
      # tcpdump: operator flow filters and captures on a VM's tap (plan T32).
      path = [
        pkgs.nix
        pkgs.nftables
        pkgs.tcpdump
      ]
      ++ lib.optional cfg.hardware.lldp pkgs.lldpd
      ++ lib.optional cfg.hardware.smart pkgs.smartmontools;

      serviceConfig = {
        User = "procurator-worker";
        Group = "procurator-worker";
        ExecStart = "${cfg.package}/bin/worker ${toml.generate "procurator-worker.toml" cfg.settings}";
        Restart = "on-failure";
        RestartSec = "10s";
        StateDirectory = "procurator-worker";
        StateDirectoryMode = "0750";

        # TAPs on the bridge (NET_ADMIN), raw packet I/O for cloud-hypervisor
        # (NET_RAW). Ambient, so cloud-hypervisor inherits them.
        AmbientCapabilities = [
          "CAP_NET_ADMIN"
          "CAP_NET_RAW"
        ];
        CapabilityBoundingSet = [
          "CAP_NET_ADMIN"
          "CAP_NET_RAW"
        ];
        DevicePolicy = "closed";
        DeviceAllow = [
          "/dev/net/tun rw"
          "/dev/kvm rw"
          "/dev/urandom r"
          "/dev/vhost-net rw"
        ];

        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
      };
    };
  };
}
