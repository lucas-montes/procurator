{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.procurator.cache;
  toml = pkgs.formats.toml { };

  # cache/src/config.rs. No default: `caches`. Optional: `admin_token_sha256`.
  defaults = {
    addr = "0.0.0.0:8081"; # plain HTTP: terminate TLS in front of it
    storage_dir = "/var/lib/procurator-cache";
    gc = {
      interval_secs = 3600;
      orphan_grace_secs = 86400;
    };
    stats = {
      flush_secs = 60;
      retention = [
        {
          resolution_secs = 60;
          keep_secs = 604800;
        }
        {
          resolution_secs = 3600;
          keep_secs = 7776000;
        }
      ];
    };
  };

  # Under each `caches.<name>`. No default: `visibility`, `sign_key_file`.
  cacheDefaults = {
    kind = "nix";
    store_dir = "/nix/store";
    priority = 30;
    max_size = "0"; # unlimited
    retention_days = 0; # until space is needed
  };

  settings = cfg.settings // {
    caches = lib.mapAttrs (_: cache: cacheDefaults // cache) cfg.settings.caches;
  };
in
{
  options.services.procurator.cache = {
    enable = lib.mkEnableOption "the Procurator artifact cache";
    package = lib.mkOption { type = lib.types.package; };
    settings = lib.mkOption {
      inherit (toml) type;
      description = "The cache's TOML config, over the defaults above.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.procurator.cache.settings = lib.mapAttrsRecursive (_: lib.mkDefault) defaults;

    # A fixed user, so it can own the signing keys.
    users.users.procurator-cache = {
      isSystemUser = true;
      group = "procurator-cache";
    };
    users.groups.procurator-cache = { };

    systemd.services.procurator-cache = {
      description = "Procurator artifact cache";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];

      serviceConfig = {
        User = "procurator-cache";
        Group = "procurator-cache";
        ExecStart = "${cfg.package}/bin/cache --config ${toml.generate "procurator-cache.toml" settings}";
        Restart = "on-failure";
        RestartSec = "10s";
        StateDirectory = "procurator-cache";
        StateDirectoryMode = "0750";

        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
      };
    };
  };
}
