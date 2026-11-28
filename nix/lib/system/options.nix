# EXPERIMENTAL prototype of the system-model schema
# (context/specs/system-model.md, "Schema (v1)"; worked example in
# context/specs/system-model-example/). Built to try the design on a real
# app; names and behaviour may change.
#
# The user's files set `services` and `vms`. mkSystem sets `procurator.*`.
{
  config,
  lib,
  pkgs,
  ...
}: let
  inherit (lib) mkOption types;
  sys = config.procurator;

  # Ports without a number get one from `autoPortBase` upwards, in a stable
  # order (service name, then port name). Only `number` is read here, never
  # `port`, so services may reference each other's ports freely.
  autoPorts = let
    pending = lib.concatLists (lib.mapAttrsToList (svc: s:
      lib.concatMap (p: lib.optional (s.ports.${p}.number == null) "${svc}.${p}")
      (lib.attrNames s.ports))
    config.services);
  in
    lib.listToAttrs (lib.imap0 (i: key: lib.nameValuePair key (sys.autoPortBase + i)) pending);

  portType = svc:
    types.coercedTo types.port (n: {number = n;}) (types.submodule ({name, config, ...}: {
      options = {
        number = mkOption {
          type = types.nullOr types.port;
          default = null;
          description = "Fixed port number; null: assigned by Nix.";
        };
        port = mkOption {
          type = types.port;
          readOnly = true;
          default =
            if config.number != null
            then config.number
            else autoPorts."${svc}.${name}";
          description = "The port the service listens on (read it, don't set it).";
        };
      };
    }));

  serviceType = types.submodule ({
    name,
    config,
    ...
  }: {
    options = {
      cmd = mkOption {
        type = types.nullOr (types.either types.str (types.listOf types.str));
        default = null;
        description = "Command: a string (run by bash) or a list (exec).";
      };
      package = mkOption {
        type = types.nullOr types.package;
        default = null;
        description = "Package to run (its main program) or, with `cmd`, put on PATH.";
      };
      use = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "postgresql";
        description = "A ready-made NixOS service (`services.<use>`).";
      };
      version = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "16";
        description = "With `use`: picks pkgs.<use>_<version>.";
      };
      config = mkOption {
        type = types.attrsOf types.anything;
        default = {};
        description = "With `use`: the NixOS module's own options.";
      };
      src = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = "Working directory (copied to the store in VMs).";
      };
      packages = mkOption {
        type = types.listOf types.package;
        default = [];
        description = "Tools on PATH (for cmd and healthcheck).";
      };
      env = mkOption {
        type = types.attrsOf types.str;
        default = {};
      };
      ports = mkOption {
        type = types.attrsOf (portType name);
        default = {};
      };
      volumes = mkOption {
        type = types.attrsOf (types.submodule {
          options = {
            path = mkOption {type = types.str;};
            sizeMiB = mkOption {type = types.ints.positive;};
          };
        });
        default = {};
      };
      secrets = mkOption {
        type = types.attrsOf (types.submodule ({name, ...}: {
          options.path = mkOption {
            type = types.str;
            readOnly = true;
            default = "/run/secrets/${name}";
          };
        }));
        default = {};
      };
      dependsOn = mkOption {
        type = types.listOf types.str;
        default = [];
        description = "Start after these services, and allow connecting to them.";
      };
      oneShot = mkOption {
        type = types.bool;
        default = false;
      };
      restart = mkOption {
        type = types.nullOr (types.enum ["never" "on-failure" "always"]);
        default = null;
      };
      healthcheck = mkOption {
        type = types.nullOr (types.submodule {
          options = {
            test = mkOption {type = types.either types.str (types.listOf types.str);};
            interval_secs = mkOption {
              type = types.ints.positive;
              default = 30;
            };
            timeout_secs = mkOption {
              type = types.ints.positive;
              default = 10;
            };
            retries = mkOption {
              type = types.ints.positive;
              default = 3;
            };
          };
        });
        default = null;
      };
      dev.watch = mkOption {
        type = types.listOf types.str;
        default = [];
        description = "Local process mode only: restart on change.";
      };
      host = mkOption {
        type = types.str;
        readOnly = true;
        default = "${name}.${sys.environment}.${sys.name}.internal";
      };
    };
  });

  vmType = types.submodule {
    # Anything else is a procurator.vm.* option of mkVm (storeImage, files,
    # dnsFilter...).
    freeformType = types.attrsOf types.anything;
    options = {
      services = mkOption {type = types.listOf types.str;};
      cpus = mkOption {
        type = types.ints.positive;
        default = 1;
      };
      memoryMiB = mkOption {
        type = types.ints.positive;
        default = 1024;
      };
      labels = mkOption {
        type = types.listOf types.str;
        default = [];
      };
      worker = mkOption {
        type = types.nullOr types.str;
        default = null;
      };
      nixos = mkOption {
        type = types.deferredModule;
        default = {};
        description = "Extra NixOS config for this VM.";
      };
    };
  };

  placements = svc: lib.attrNames (lib.filterAttrs (_: vm: lib.elem svc vm.services) config.vms);
in {
  options = {
    services = mkOption {
      type = types.attrsOf serviceType;
      default = {};
    };
    vms = mkOption {
      type = types.attrsOf vmType;
      default = {};
    };

    procurator = {
      name = mkOption {
        type = types.strMatching "[a-z][a-z0-9-]*";
        internal = true;
      };
      environment = mkOption {
        type = types.strMatching "[a-z][a-z0-9-]*";
        internal = true;
      };
      autoPortBase = mkOption {
        type = types.port;
        default = 20000;
        internal = true;
      };
      errors = mkOption {
        type = types.listOf types.str;
        internal = true;
        readOnly = true;
      };
      warnings = mkOption {
        type = types.listOf types.str;
        internal = true;
        readOnly = true;
      };
    };
  };

  config.procurator = {
    errors = lib.concatLists (lib.mapAttrsToList (svc: s:
      let
        runs = lib.count (x: x) [(s.cmd != null || s.package != null) (s.use != null)];
        where = placements svc;
      in
        lib.optional (runs != 1) "services.${svc}: set `cmd` and/or `package`, or `use` (exactly one kind)"
        ++ lib.optional (lib.length where > 1) "services.${svc}: listed in several VMs (${lib.concatStringsSep ", " where})"
        ++ map (d: "services.${svc}.dependsOn: unknown service `${d}`")
        (lib.filter (d: !(config.services ? ${d})) s.dependsOn))
    config.services)
    ++ lib.concatLists (lib.mapAttrsToList (vm: v:
      map (s: "vms.${vm}.services: unknown service `${s}`")
      (lib.filter (s: !(config.services ? ${s})) v.services))
    config.vms);

    warnings =
      map (svc: "services.${svc}: in no VM, so it is not deployed")
      (lib.filter (svc: placements svc == []) (lib.attrNames config.services));
  };
}
