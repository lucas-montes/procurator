# NixOS system-eval test for the monolith: CI, repohub and the cache in one
# `procurator` process. Pure evaluation of the NixOS module system (no build,
# no VM), like services-system-eval.nix.
#
# Requires `pkgs` with the flake overlay applied (pkgs.procurator etc.).
#
# Returns true on success; throws on the first broken assertion.
{ lib, pkgs }:
let
  nixosEval = lib.nixosSystem {
    system = pkgs.stdenv.hostPlatform.system;
    modules = [
      {
        nixpkgs.pkgs = pkgs;
        system.stateVersion = "25.11";
        fileSystems."/" = {
          device = "/dev/vda";
          fsType = "ext4";
        };
        boot.loader.grub.device = "/dev/vda";
      }
      ../modules
      {
        services.procurator.monolith = {
          enable = true;
          controlPlaneConfig = "/etc/procurator/control-plane.json";
        };
        services.procurator.ci.hookTokenSha256 =
          "b7ff8f415fc04e0c9781a901017fec23e51ae03c5a041b9d69c0447b4cefa22d";
        services.procurator.cache.caches.public = {
          visibility = "public";
          signKeyFile = "/run/secrets/public.key";
        };
        services.procurator.gitServer.enable = true;
      }
    ];
  };

  cfg = nixosEval.config;
  unit = cfg.systemd.services.procurator;
  execStart = toString unit.serviceConfig.ExecStart;

  assert' = msg: cond:
    if cond
    then true
    else builtins.throw "ASSERTION FAILED: ${msg}";

  # Forces the whole config (option types, merges, assertions consumers).
  assertionsClear =
    let failed = builtins.filter (a: !a.assertion) cfg.assertions;
    in
      if failed == []
      then true
      else builtins.throw ("ASSERTIONS FAILED: " + builtins.toJSON (map (a: a.message) failed));
in
assertionsClear
&& assert' "the monolith unit runs the root binary with a config file"
  (lib.hasInfix "/bin/procurator --config " execStart)
&& assert' "the monolith runs as the shared procurator user"
  (unit.serviceConfig.User == "procurator" && unit.serviceConfig.Group == "procurator")
&& assert' "the three service units are replaced"
  (!cfg.systemd.services.procurator-ci.enable
    && !cfg.systemd.services.procurator-cache.enable
    && !cfg.systemd.services.procurator-repohub.enable)
&& assert' "the services use the procurator user"
  (cfg.services.procurator.ci.user == "procurator"
    && cfg.services.procurator.cache.user == "procurator"
    && cfg.services.procurator.repohub.user == "procurator")
&& assert' "the shared user is in the git group (repos)"
  (lib.elem "git" cfg.users.users.procurator.extraGroups)
&& assert' "the shared user keeps its home for nix caches"
  (cfg.users.users.procurator.home == "/var/lib/procurator-ci")
&& assert' "the monolith may write the CI, repohub and cache state"
  (lib.all (p: lib.elem p unit.serviceConfig.ReadWritePaths) [
    "/var/lib/procurator-ci"
    "/var/lib/procurator-repohub"
    "/var/lib/procurator-cache"
    "/var/lib/git-server"
  ])
&& assert' "the monolith config is the three services' files plus the control plane"
  (lib.hasInfix "procurator.toml" execStart)
&& assert' "the CI environment keeps git's safe.directory setting"
  (unit.environment.GIT_CONFIG_VALUE_0 == "*")
