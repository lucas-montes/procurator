{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.procurator.control-plane;
  # The directory (context/specs/directory.md): users, groups, on-call,
  # runbooks. Platform-wide, so it sits beside the services, not in one.
  people = config.services.procurator.directory;
  json = pkgs.formats.json { };
  directoryFile = json.generate "procurator-directory.json" people;
  # Cluster facts (decision D4): defaults for every service and the tags
  # deployment files may list; tags become a list for the control plane.
  clusterFacts = config.services.procurator.facts;
  factsFile = json.generate "procurator-facts.json" {
    defaults = clusterFacts.defaults;
    tags = lib.mapAttrsToList (name: facts: { inherit name facts; }) clusterFacts.tags;
  };
  toml = pkgs.formats.toml { };
  configFile = toml.generate "procurator-control-plane.toml" cfg.settings;
  configPath = "/etc/procurator/control-plane.toml";

  # control_plane/src/config.rs. No default: `addr`. Optional: `metrics`,
  # `deployments.cache`.
  # Why the profiles live in the state directory, not under
  # /nix/var/nix/profiles: the service runs unprivileged with a read-only
  # system (ProtectSystem=strict).
  defaults = {
    hostname = config.networking.hostName;
    workers = [ ];
    state_log_interval_millis = 10000;
    # Pulls each worker's samples (metrics(since)): what cp status shows and
    # the history keeps. No finer than the workers' collect interval.
    metrics_pull_interval_millis = 15000;
    # Routers and switches polled over SNMP (control_plane/src/devices.rs):
    # `{ name; address; credentials = "<file>"; }`, the file a TOML of
    # `version = "2c"` and `community`, or `version = "3"`, `user`, `level`,
    # `auth_protocol`, `auth_password`, `priv_protocol`, `priv_password`.
    # Keep that file out of the Nix store (a secrets path).
    devices = [ ];
    devices_poll_interval_millis = 60000;
    # How long a VM stays failed or missing, or a service fails its health
    # check, before an incident opens (control_plane/src/incidents.rs).
    incident_after_millis = 60000;
    # No default: `cost` (control_plane/src/cost.rs), e.g.
    # `{ currency = "EUR"; electricity_per_kwh = 0.25; machines = [
    #   { id = "w1"; purchase = 1200; lifetime_months = 36; extras_monthly = 5; }
    #   { id = "w2"; monthly = 40; } ]; }`. Without it nothing is priced.
    deployments = {
      profiles_dir = "/var/lib/procurator-control-plane/profiles";
      retention = 10;
      commands_in_flight = 1;
    };
  };
  # The cache deployment files are realised from, when one is set.
  cache = lib.attrByPath [ "deployments" "cache" ] null cfg.settings;
in
{
  options.services.procurator.facts = {
    defaults = lib.mkOption {
      type = json.type;
      default = { };
      example = { zone = "eu-west"; auth = "jwt"; };
      description = ''
        Facts every service has unless a tag, its VM or itself sets them:
        `owner` (a directory group id), `zone`, `protocol`, `auth`, `data`
        (a list of classes), `external` (a list of `{ name, host, port }`).
      '';
    };
    tags = lib.mkOption {
      type = lib.types.attrsOf json.type;
      default = { };
      example = {
        internal-api = { protocol = "http"; auth = "jwt"; };
        pii = { data = [ "pii" ]; };
      };
      description = ''
        Named bundles of facts a deployment file lists on a VM or service
        (`tags`). A file listing an undefined tag is refused at publish.
      '';
    };
  };

  options.services.procurator.directory = lib.mkOption {
    type = lib.types.nullOr json.type;
    default = null;
    example = {
      users = [
        { id = "ana"; name = "Ana"; contacts = [ { kind = "email"; value = "ana@example.org"; } ]; }
        { id = "bo"; name = "Bo"; }
      ];
      groups = [
        { id = "platform"; name = "Platform"; members = [ "bo" ]; }
        {
          id = "payments";
          name = "Payments";
          members = [ "ana" ];
          groups = [ "platform" ];
          on_call = { users = [ "ana" "bo" ]; rotation = { start = 1797638400; shift_hours = 168; }; };
          runbooks = [ { title = "Payments down"; url = "https://runbooks.example.org/payments"; } ];
        }
      ];
    };
    description = ''
      Users (id, name, contacts), groups (members, nested `groups`,
      `on_call` with an optional rotation, runbooks). The control plane
      loads it at start and refuses to start on an unknown reference.
    '';
  };

  options.services.procurator.control-plane = {
    enable = lib.mkEnableOption "the Procurator control plane";
    package = lib.mkOption { type = lib.types.package; };
    settings = lib.mkOption {
      inherit (toml) type;
      description = "The control plane's TOML config, over the defaults above.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.procurator.control-plane.settings =
      lib.mapAttrsRecursive (_: lib.mkDefault) defaults
      // lib.optionalAttrs (people != null) { directory = lib.mkDefault "${directoryFile}"; }
      // { facts = lib.mkDefault "${factsFile}"; };

    # The config lives at a fixed path, so the unit below does not change when
    # the config does. A config change reloads (SIGHUP) instead of restarting.
    # A binary change changes ExecStart, which restarts the unit as usual.
    environment.etc."procurator/control-plane.toml".source = configFile;

    # Why: the service is not a trusted Nix user, so the daemon substitutes
    # from the cache only when nix.conf trusts it.
    nix.settings = lib.mkIf (cache != null) {
      trusted-substituters = [ "${lib.removeSuffix "/" cache.url}/${cache.name}" ];
      trusted-public-keys = lib.optional (cache ? public_key) cache.public_key;
    };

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
      # Why a restart: the directory, the facts and the devices are read once,
      # at start.
      restartTriggers = lib.optional (people != null) directoryFile ++ [
        factsFile
        (builtins.toJSON cfg.settings.devices)
      ];
      # nix-store and nix-env: publishing realises files and sets profiles;
      # snmpget and snmpbulkwalk poll the devices.
      path = [ config.nix.package ] ++ lib.optional (cfg.settings.devices != [ ]) pkgs.net-snmp;

      serviceConfig = {
        User = "procurator-control-plane";
        Group = "procurator-control-plane";
        ExecStart = "${cfg.package}/bin/control_plane ${configPath}";
        ExecReload = "${pkgs.coreutils}/bin/kill -HUP $MAINPID";
        Restart = "on-failure";
        RestartSec = "10s";
        StateDirectory = "procurator-control-plane";
        # Device credentials while a poll uses them (`snmp.conf`, mode 0600).
        RuntimeDirectory = "procurator-control-plane";
        RuntimeDirectoryMode = "0700";

        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
      };
    };
  };
}
