{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.procurator.console;
  toml = pkgs.formats.toml { };

  # console/src/config.rs. No default: `sources`. Optional: `repohub_url`.
  defaults = {
    http_addr = "127.0.0.1:8095"; # no auth: loopback or a trusted network
    bootstrap_entries = 2000;
    stale_after_millis = 15000;
  };
in
{
  options.services.procurator.console = {
    enable = lib.mkEnableOption "the Procurator read-only web console";
    package = lib.mkOption { type = lib.types.package; };
    settings = lib.mkOption {
      inherit (toml) type;
      description = "The console's TOML config, over the defaults above.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.procurator.console.settings = lib.mapAttrsRecursive (_: lib.mkDefault) defaults;

    systemd.services.procurator-console = {
      description = "Procurator console (read-only web UI)";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      # `journalctl`, for `journal_local` sources.
      path = [ pkgs.systemd ];

      serviceConfig = {
        ExecStart = "${cfg.package}/bin/console ${toml.generate "procurator-console.toml" cfg.settings}";
        Restart = "on-failure";
        RestartSec = "5s";

        DynamicUser = true;
        # Read access to the local journal.
        SupplementaryGroups = [ "systemd-journal" ];
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        # `file` sources may live under /home.
        ProtectHome = "read-only";
      };
    };
  };
}
