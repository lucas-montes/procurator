{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.procurator.console;
  controlPlane = config.services.procurator.control-plane;
  toml = pkgs.formats.toml { };
  configFile = toml.generate "procurator-console.toml" cfg.settings;

  # console/src/config.rs. No default: `sources`. Optional: `atlas.master_addr`,
  # `access` (login, audit log, views; set by `access.enable`).
  defaults = {
    http_addr = "127.0.0.1:8095"; # loopback or a trusted network; TLS in front
    bootstrap_entries = 2000;
    stale_after_millis = 15000;
    # The map (`/api/atlas`): read from the control plane on this host when
    # it runs here; set `atlas.master_addr` for one elsewhere.
    atlas = {
      refresh_millis = 5000;
    }
    // lib.optionalAttrs controlPlane.enable { master_addr = controlPlane.settings.addr; };
  }
  // lib.optionalAttrs cfg.access.enable {
    access = {
      db = "/var/lib/procurator-console/console.db";
      session_hours = 12;
      # Directory groups whose members may run commands.
      command_groups = [ ];
      # True once the console is served over HTTPS.
      secure_cookie = false;
      # Views for everyone (`console.views`): name and settings as JSON.
      views = lib.mapAttrsToList (name: view: {
        inherit name;
        settings = builtins.toJSON view;
      }) cfg.views;
    };
  };

  # `procurator-console-token <user> [label]`: prints a login token once
  # (run as root); the store keeps only its digest.
  token = pkgs.writeShellScriptBin "procurator-console-token" ''
    exec ${pkgs.util-linux}/bin/runuser -u procurator-console -- \
      ${cfg.package}/bin/console ${configFile} token "$@"
  '';
in
{
  options.services.procurator.console = {
    enable = lib.mkEnableOption "the Procurator web console";
    package = lib.mkOption { type = lib.types.package; };
    access.enable = lib.mkEnableOption ''
      console login (tokens from `procurator-console-token`), the audit log
      and saved views; without it the console is read-only and anonymous
    '';
    views = lib.mkOption {
      type = lib.types.attrsOf (lib.types.attrsOf lib.types.anything);
      default = { };
      example = {
        "Payments on-call" = {
          detail = "vm";
          groupBy = "machine";
          cardColour = "health";
          layout = "flow";
          overlays = [ "traffic" "health" "latency" "errors" "owner" "incident" ];
          linkLabels = [ "proto" "rate" "p95" ];
          layers = [ "http" "data" "external" ];
          filter = "owner:payments";
        };
      };
      description = ''
        Atlas views shared with everyone, as the view builder prints them
        (needs `access.enable`).
      '';
    };
    settings = lib.mkOption {
      inherit (toml) type;
      description = "The console's TOML config, over the defaults above.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.procurator.console.settings = lib.mapAttrsRecursive (_: lib.mkDefault) defaults;

    users.users.procurator-console = {
      isSystemUser = true;
      group = "procurator-console";
      # Read access to the local journal.
      extraGroups = [ "systemd-journal" ];
    };
    users.groups.procurator-console = { };

    environment.systemPackages = lib.optional cfg.access.enable token;

    systemd.services.procurator-console = {
      description = "Procurator console (web UI)";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      # `journalctl`, for `journal_local` sources.
      path = [ pkgs.systemd ];

      serviceConfig = {
        ExecStart = "${cfg.package}/bin/console ${configFile}";
        Restart = "on-failure";
        RestartSec = "5s";

        User = "procurator-console";
        Group = "procurator-console";
        # The SQLite store (tokens, sessions, audit log, views).
        StateDirectory = "procurator-console";
        StateDirectoryMode = "0700";
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        # `file` sources may live under /home.
        ProtectHome = "read-only";
      };
    };
  };
}
