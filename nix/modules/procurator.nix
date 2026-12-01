# The monolith: CI, repohub and the cache in one process (the root
# `procurator` binary), instead of three services. Enable this instead of
# the three service modules' own units; their options still apply.
{ config, lib, pkgs, ... }:

with lib;

let
  top = config.services.procurator;
  cfg = config.services.procurator.monolith;
  ci = config.services.procurator.ci;
  cache = config.services.procurator.cache;
  repohub = config.services.procurator.repohub;
  tomlFormat = pkgs.formats.toml { };
  # Why: the monolith's config only names each service's own file.
  rootConfig = tomlFormat.generate "procurator.toml" ({
    ci = "${ci.configFile}";
    repohub = "${repohub.configFile}";
    cache = "${cache.configFile}";
  } // optionalAttrs (cfg.controlPlaneConfig != null) {
    control_plane = cfg.controlPlaneConfig;
  });
in {
  options.services.procurator.monolith = {
    enable = mkEnableOption "the monolith: CI, repohub and the cache in one process";

    package = mkOption {
      type = types.package;
      default = pkgs.procurator;
      defaultText = literalExpression "pkgs.procurator";
      description = "The root procurator package, which runs all three services.";
    };

    controlPlaneConfig = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/etc/procurator/control-plane.toml";
      description = ''
        The control plane's TOML config. Set, the control plane runs in the
        monolith and deploys go to it directly; unset, deploys are POSTed to
        each repo's deploy.url.
      '';
    };
  };

  config = mkIf cfg.enable {
    # Why: one account owns every service's state, so the three services run
    # as the shared procurator user and group.
    services.procurator.enable = true;

    services.procurator.ci = {
      enable = true;
      user = top.systemUser;
      group = top.systemGroup;
    };
    services.procurator.cache = {
      enable = true;
      user = top.systemUser;
      group = top.systemGroup;
    };
    services.procurator.repohub = {
      enable = true;
      user = top.systemUser;
      group = top.systemGroup;
    };

    # The three services' own units are replaced by the monolith's.
    systemd.services.procurator-ci.enable = false;
    systemd.services.procurator-cache.enable = false;
    systemd.services.procurator-repohub.enable = false;

    # Why: the three modules each name a home and a description for this
    # account; the monolith's are the ones that hold.
    users.users.${top.systemUser} = {
      description = mkForce "Procurator monolith service user";
      home = mkForce "/var/lib/procurator-ci";
    };

    systemd.services.procurator = {
      description = "Procurator monolith (CI, repohub, cache)";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];

      # Why: the same tools and environment the CI unit runs with.
      # PATH is left out: systemd derives it from `path` again here.
      path = config.systemd.services.procurator-ci.path;
      environment = removeAttrs config.systemd.services.procurator-ci.environment ["PATH"];

      serviceConfig = {
        Type = "simple";
        User = top.systemUser;
        Group = top.systemGroup;
        ExecStart = "${cfg.package}/bin/procurator --config ${rootConfig}";
        Restart = "on-failure";
        RestartSec = "10s";

        # Why: the monolith writes its own state, the cache's storage and
        # repohub's bare repos; everything else stays read-only.
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ReadWritePaths = [
          "/var/lib/procurator-ci"
          "/var/lib/procurator-repohub"
          cache.storageDir
          repohub.reposBasePath
        ];
      };
    };
  };
}
