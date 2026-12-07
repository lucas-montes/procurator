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
      ];
    };
    users.groups.procurator-worker = { };

    systemd.services.procurator-worker = {
      description = "Procurator worker";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      # nix-store: the worker substitutes the boot files a VM names.
      path = [ pkgs.nix ];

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
