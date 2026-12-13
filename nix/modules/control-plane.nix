{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.procurator.control-plane;
  toml = pkgs.formats.toml { };
  configFile = toml.generate "procurator-control-plane.toml" cfg.settings;
  configPath = "/etc/procurator/control-plane.toml";

  # control_plane/src/config.rs. No default: `addr`. Optional: `metrics`.
  defaults = {
    hostname = config.networking.hostName;
    workers = [ ];
    state_log_interval_millis = 10000;
  };
in
{
  options.services.procurator.control-plane = {
    enable = lib.mkEnableOption "the Procurator control plane";
    package = lib.mkOption { type = lib.types.package; };
    settings = lib.mkOption {
      inherit (toml) type;
      description = "The control plane's TOML config, over the defaults above.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.procurator.control-plane.settings = lib.mapAttrsRecursive (_: lib.mkDefault) defaults;

    # The config lives at a fixed path, so the unit below does not change when
    # the config does. A config change reloads (SIGHUP) instead of restarting.
    # A binary change changes ExecStart, which restarts the unit as usual.
    environment.etc."procurator/control-plane.toml".source = configFile;

    users.users.procurator-control-plane = {
      isSystemUser = true;
      group = "procurator-control-plane";
    };
    users.groups.procurator-control-plane = { };

    systemd.services.procurator-control-plane = {
      description = "Procurator control plane";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      reloadTriggers = [ configFile ];

      serviceConfig = {
        User = "procurator-control-plane";
        Group = "procurator-control-plane";
        ExecStart = "${cfg.package}/bin/control_plane ${configPath}";
        ExecReload = "${pkgs.coreutils}/bin/kill -HUP $MAINPID";
        Restart = "on-failure";
        RestartSec = "10s";
        StateDirectory = "procurator-control-plane";

        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
      };
    };
  };
}
