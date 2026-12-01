# EXPERIMENTAL. The NixOS module for one VM of a system: its services as
# systemd units (apps) or NixOS services (ready-made), their names in
# /etc/hosts, ports in the firewall, volumes as procurator.vm.volumes.
{
  lib,
  pkgs,
  system, # the evaluated system (config of options.nix)
  vmName,
}: let
  catalogue = import ./catalogue.nix {inherit lib;};
  vm = system.vms.${vmName};
  here = lib.filterAttrs (n: _: lib.elem n vm.services) system.services;

  entry = s:
    catalogue.${s.use}
    or {
      at = [s.use];
      unit = "${s.use}.service";
      port = _: {};
      dataDir = null;
      extra = {};
    };

  unitOf = name: let
    s = system.services.${name};
  in
    if s.use != null
    then (entry s).unit
    else "pcr-${name}.service";

  restartOf = s:
    if s.oneShot
    then "no"
    else if s.restart == null
    then "on-failure"
    else
      {
        never = "no";
        on-failure = "on-failure";
        always = "always";
      }
      .${s.restart};

  command = s:
    if s.cmd == null
    then lib.escapeShellArg (lib.getExe s.package)
    else if lib.isList s.cmd
    then lib.escapeShellArgs s.cmd
    else s.cmd;

  # Same-VM dependencies are ordered by systemd; other VMs are not reachable
  # in this prototype.
  localDeps = s: lib.filter (d: lib.elem d vm.services) s.dependsOn;

  appUnit = name: s: {
    "pcr-${name}" = {
      description = "Procurator service ${name}";
      wantedBy = ["multi-user.target"];
      after = map unitOf (localDeps s) ++ ["network.target"];
      requires = map unitOf (localDeps s);
      path = s.packages ++ lib.optional (s.package != null) s.package ++ [pkgs.bash pkgs.coreutils];
      environment = s.env;
      script = "exec ${command s}";
      serviceConfig =
        {
          User = "pcr-${name}";
          Group = "pcr-${name}";
          Restart = restartOf s;
          RestartSec = 2;
        }
        // lib.optionalAttrs (s.src != null) {WorkingDirectory = "${s.src}";}
        // lib.optionalAttrs s.oneShot {
          Type = "oneshot";
          RemainAfterExit = true;
        };
    };
  };

  readyMade = name: s: let
    e = entry s;
    pkgAttr = "${s.use}_${s.version}";
    package = lib.optionalAttrs (s.version != null) {
      package =
        pkgs.${pkgAttr}
        or (throw "services.${name}: no package pkgs.${pkgAttr} for use = \"${s.use}\", version = \"${s.version}\"");
    };
    ports = lib.attrValues s.ports;
    portCfg = lib.optionalAttrs (ports != []) (e.port (lib.head ports).port);
    # Prototype limit: a volume of a ready-made service must sit on the
    # module's own data dir (no data-dir rewiring yet).
    badVolumes = lib.filter (v: v.path != e.dataDir) (lib.attrValues s.volumes);
  in
    if badVolumes != []
    then throw "services.${name}: volumes of `use = \"${s.use}\"` must use path = \"${toString e.dataDir}\" (prototype limit)"
    else
    lib.setAttrByPath e.at (lib.mkMerge [
      {enable = true;}
      package
      portCfg
      e.extra
      s.config
    ]);

  # Health checks run in the guest, next to the service, Compose-style:
  #   ["CMD" prog args...]  exec          ["CMD-SHELL" "script"]  sh -c
  #   "script"              sh -c         ["NONE"]                no check
  # Each run logs its result as journal fields; the guest agent streams the
  # journal to the worker, which reports health in its heartbeats
  # (worker/src/guest/journal.rs reads these exact field names).
  healthCommand = test:
    if lib.isList test
    then
      if test == [] || lib.head test == "NONE"
      then null
      else if lib.head test == "CMD"
      then lib.escapeShellArgs (lib.tail test)
      else if lib.head test == "CMD-SHELL"
      then "sh -c ${lib.escapeShellArg (lib.concatStringsSep " " (lib.tail test))}"
      else lib.escapeShellArgs test
    else "sh -c ${lib.escapeShellArg test}";

  # What a check finds on PATH: the service's tools, and for a ready-made
  # service its package (pg_isready, redis-cli, ...).
  readyPackage = s:
    if s.version != null
    then pkgs."${s.use}_${s.version}" or null
    else pkgs.${s.use} or null;
  checkTools = s:
    s.packages
    ++ lib.optional (s.package != null) s.package
    ++ lib.optional (s.use != null && readyPackage s != null) (readyPackage s);

  checked = lib.filterAttrs (_: s: s.healthcheck != null && healthCommand s.healthcheck.test != null) here;

  healthUnit = name: s: let
    hc = s.healthcheck;
  in {
    "pcr-health-${name}" = {
      description = "Health check of ${name}";
      after = [(unitOf name)];
      path = checkTools s ++ [pkgs.bash pkgs.coreutils pkgs.util-linux];
      environment = s.env;
      serviceConfig =
        {
          Type = "oneshot";
          # Consecutive failures, across runs.
          RuntimeDirectory = "pcr-health-${name}";
          RuntimeDirectoryPreserve = true;
        }
        // lib.optionalAttrs (s.use == null) {
          User = "pcr-${name}";
          Group = "pcr-${name}";
        }
        // lib.optionalAttrs (s.src != null) {WorkingDirectory = "${s.src}";};
      # Why absolute paths for its own tools: the service's tools come first on
      # PATH, and e.g. busybox's `logger` has no --journald.
      script = ''
        state="$RUNTIME_DIRECTORY/failures"
        failures=$(${pkgs.coreutils}/bin/cat "$state" 2>/dev/null || echo 0)
        if output=$(${pkgs.coreutils}/bin/timeout ${toString hc.timeout_secs} ${healthCommand hc.test} 2>&1); then
          failures=0
          status=passing
        else
          failures=$((failures + 1))
          if [ "$failures" -ge ${toString hc.retries} ]; then status=failing; else status=retrying; fi
        fi
        echo "$failures" > "$state"
        output=$(printf '%s' "$output" | ${pkgs.coreutils}/bin/tr '\n' ' ' | ${pkgs.coreutils}/bin/head -c 512)
        ${pkgs.util-linux}/bin/logger --journald <<EOF
        MESSAGE=health ${name} $status: $output
        SYSLOG_IDENTIFIER=procurator-health
        PROCURATOR_HEALTH_SERVICE=${name}
        PROCURATOR_HEALTH_STATUS=$status
        PROCURATOR_HEALTH_FAILURES=$failures
        PROCURATOR_HEALTH_OUTPUT=$output
        EOF
      '';
    };
  };

  healthTimer = name: s: {
    "pcr-health-${name}" = {
      wantedBy = ["timers.target"];
      timerConfig = {
        OnBootSec = s.healthcheck.interval_secs;
        OnUnitInactiveSec = s.healthcheck.interval_secs;
        AccuracySec = "1s";
      };
    };
  };

  apps = lib.filterAttrs (_: s: s.use == null) here;
  readies = lib.filterAttrs (_: s: s.use != null) here;

  volumeName = svc: vol: "${svc}-${vol}";
in {
  networking.hostName = vmName;
  networking.hosts."127.0.0.1" = map (n: system.services.${n}.host) vm.services;

  networking.firewall.allowedTCPPorts =
    lib.concatMap (s: map (p: p.port) (lib.attrValues s.ports)) (lib.attrValues here);

  users.users = lib.mapAttrs' (n: _:
    lib.nameValuePair "pcr-${n}" {
      isSystemUser = true;
      group = "pcr-${n}";
    })
  apps;
  users.groups = lib.mapAttrs' (n: _: lib.nameValuePair "pcr-${n}" {}) apps;

  systemd.services = lib.mkMerge (lib.mapAttrsToList appUnit apps ++ lib.mapAttrsToList healthUnit checked);
  systemd.timers = lib.mkMerge (lib.mapAttrsToList healthTimer checked);

  services = lib.mkMerge (lib.mapAttrsToList readyMade readies);

  procurator.vm.volumes = lib.listToAttrs (lib.concatLists (lib.mapAttrsToList (svc: s:
    lib.mapAttrsToList (vol: v:
      lib.nameValuePair (volumeName svc vol) {
        mountPoint = v.path;
        inherit (v) sizeMiB;
      })
    s.volumes)
  here));

  # App volumes belong to the app's user; ready-made services' modules own
  # their data dirs themselves.
  systemd.tmpfiles.rules = lib.concatLists (lib.mapAttrsToList (svc: s:
    lib.mapAttrsToList (_: v: "d ${v.path} 0750 pcr-${svc} pcr-${svc} -") s.volumes)
  apps);
}
