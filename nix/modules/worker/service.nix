# The worker as a NixOS service: its user and the hardened systemd unit.
# Options, config file and launcher: options.nix.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.procurator.worker;
  inherit (cfg.settings) proxy vmm;

  # Whether host:port binds loopback only.
  isLoopback =
    addr:
    let
      m = builtins.match "(.*):([0-9]+)" addr;
      host = if m == null then "" else builtins.head m;
    in
    lib.hasPrefix "127." host || host == "[::1]" || host == "localhost";
in
{
  config = lib.mkIf cfg.enable {
    assertions = [
      {
        # The secret is in the world-readable store: with the default one, a
        # public proxy would accept anyone's tokens.
        assertion = isLoopback proxy.public_listen_addr || proxy.jwt_hs256_secret != "change-me";
        message = ''
          services.procurator.worker: settings.proxy.public_listen_addr (${proxy.public_listen_addr})
          is not loopback and settings.proxy.jwt_hs256_secret is the default.
          Set a secret, or bind the proxy to loopback for testing.
        '';
      }
    ];

    users.users.procurator-worker = {
      isSystemUser = true;
      group = "procurator-worker";
      description = "Procurator worker";
      # kvm: /dev/kvm; netdev: /dev/net/tun (both given by vmm.nix).
      extraGroups = [
        "kvm"
        "netdev"
      ];
    };
    users.groups.procurator-worker = { };

    # They must exist before the unit's namespace is set up (ReadWritePaths).
    systemd.tmpfiles.rules = [
      "d ${vmm.state_dir} 0750 procurator-worker procurator-worker -"
      "d ${vmm.runtime_dir} 0750 procurator-worker procurator-worker -"
    ];

    systemd.services.procurator-worker = {
      description = "Procurator worker";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];

      serviceConfig = {
        User = "procurator-worker";
        Group = "procurator-worker";
        ExecStart = lib.getExe cfg.launcher;
        Restart = "on-failure";
        RestartSec = "10s";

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
        ReadWritePaths = [
          vmm.state_dir
          vmm.runtime_dir
        ];
      };
    };
  };
}
