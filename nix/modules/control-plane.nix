{ config, lib, pkgs, ... }:

with lib;

let
  cfg = config.services.procurator.control-plane;
  clusterCfg = config.cluster.vms or {};

  # Derive peers from cluster config if using cluster-based setup
  derivedPeers =
    if cfg.peers != []
    then map (vm: clusterCfg.${vm}.deployment.addr) cfg.peers
    else cfg.peersAddr;

  # Derive deterministic worker inventory from cluster config.
  # Each entry renders as { id, addr, labels } matching the Rust
  # control_plane::config::WorkerEntry shape (addr/labels optional).
  derivedWorkers =
    if cfg.workers != []
    then map (vm: {
      id = vm;
      addr = clusterCfg.${vm}.deployment.addr;
      labels = clusterCfg.${vm}.labels;
    }) cfg.workers
    else cfg.workersAddr;

  # Why the filter: TOML has no null, and a worker's addr is optional.
  configFile = (pkgs.formats.toml { }).generate "procurator-control-plane.toml" ({
    hostname = cfg.hostname;
    addr = cfg.addr;
    workers = map (filterAttrs (_: v: v != null)) derivedWorkers;
    role = {
      Master = {
        peers_addr = derivedPeers;
      };
    };
  }
  // optionalAttrs (cfg.metrics.enable) {
    metrics = {
      inherit (cfg.metrics) database;
      retention = map (t: { resolution_secs = t.resolutionSecs; keep_secs = t.keepSecs; }) cfg.metrics.retention;
    };
  });
in {
  options.services.procurator.control-plane = {
    enable = mkEnableOption "Procurator control plane service";

    package = mkOption {
      type = types.package;
      default = pkgs.control_plane;
      defaultText = literalExpression "pkgs.control_plane";
      description = "The control_plane package to use.";
    };

    hostname = mkOption {
      type = types.str;
      default = config.networking.hostName;
      defaultText = literalExpression "config.networking.hostName";
      description = "Hostname for this control plane node.";
    };

    addr = mkOption {
      type = types.str;
      example = "0.0.0.0:8080";
      description = "Address and port for the control plane to bind to.";
    };

    metrics = {
      enable = mkEnableOption "metric history (heartbeat rollups, generations, VM events) in its own SQLite file";
      database = mkOption {
        type = types.str;
        default = "/var/lib/procurator-control-plane/metrics.sqlite";
        description = "The metrics database file.";
      };
      retention = mkOption {
        type = types.listOf (types.submodule {
          options = {
            resolutionSecs = mkOption { type = types.ints.positive; description = "One point per this many seconds."; };
            keepSecs = mkOption { type = types.ints.positive; description = "How long points of this resolution are kept."; };
          };
        });
        example = literalExpression "[ { resolutionSecs = 60; keepSecs = 604800; } { resolutionSecs = 3600; keepSecs = 7776000; } ]";
        description = "One tier per resolution. Reads use the finest tier that covers the asked range.";
      };
    };

    peers = mkOption {
      type = types.listOf types.str;
      default = [];
      example = [ "worker-1" "worker-2" ];
      description = ''
        List of VM names from cluster.vms to use as peers.
        Their deployment.addr will be used automatically.
        Takes precedence over peersAddr if both are set.
      '';
    };

    peersAddr = mkOption {
      type = types.listOf types.str;
      default = [];
      example = [ "192.168.1.11:8080" "192.168.1.12:8080" ];
      description = ''
        Direct list of peer control plane addresses for HA setup.
        Only used if peers is empty.
      '';
    };

    workers = mkOption {
      type = types.listOf types.str;
      default = [];
      example = [ "worker-1" "worker-2" ];
      description = ''
        List of VM names from cluster.vms with role "worker" to manage.
        Their deployment.addr and labels are used automatically.
        Takes precedence over workersAddr if both are set.
      '';
    };

    workersAddr = mkOption {
      type = types.listOf (types.submodule {
        options = {
          id = mkOption {
            type = types.str;
            example = "worker-1";
            description = "Worker id (matches the worker's worker_id).";
          };
          addr = mkOption {
            type = types.nullOr types.str;
            default = null;
            example = "192.168.1.11:8080";
            description = "Informational worker address (unused in pull mode).";
          };
          labels = mkOption {
            type = types.listOf types.str;
            default = [];
            description = "Scheduling labels (reserved for a later scheduler).";
          };
        };
      });
      default = [];
      example = [ { id = "worker-1"; addr = "192.168.1.11:8080"; } ];
      description = ''
        Direct list of workers to manage.
        Only used if workers is empty.
      '';
    };

    user = mkOption {
      type = types.str;
      default = "procurator-control-plane";
      description = "User account under which the control plane runs.";
    };

    group = mkOption {
      type = types.str;
      default = "procurator-control-plane";
      description = "Group under which the control plane runs.";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = all (vm: builtins.hasAttr vm clusterCfg) cfg.workers;
        message = "services.procurator.control-plane: `workers` contains names not found in `cluster.vms`.";
      }
    ];

    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      description = "Procurator control plane daemon user";
    };

    users.groups.${cfg.group} = {};

    systemd.services.procurator-control-plane = {
      description = "Procurator Control Plane";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];

      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;
        ExecStart = "${cfg.package}/bin/control_plane ${configFile}";
        Restart = "on-failure";
        RestartSec = "10s";

        # Security hardening
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ReadWritePaths = [ "/var/lib/procurator-control-plane" ];
        StateDirectory = "procurator-control-plane";
      };
    };
  };
}
