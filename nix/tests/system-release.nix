# Release format 2 eval test (nix/lib/system/release.nix): a two-VM system
# with an app, a ready-made service, a volume, a health check and
# relationships. NixOS is evaluated, nothing is built or booted.
#
# Run:
#   nix build .#checks.x86_64-linux.system-release
#
# Returns true on success, throws on failure.
{
  nixpkgs,
  system,
}: let
  pkgs = nixpkgs.legacyPackages.${system};
  inherit (pkgs) lib;
  helpers = import ./lib.nix {inherit lib;};
  inherit (helpers) assert' assertEq;
  mkVm = import ../lib/mkVm.nix {inherit pkgs nixpkgs system;};
  mkSystem = import ../lib/system {inherit pkgs mkVm;};

  demo = mkSystem {
    name = "demo";
    environments = ["prod"];
    modules = [
      ({config, ...}: {
        services.web = {
          cmd = "python -m http.server ${toString config.services.web.ports.http.port}";
          packages = [pkgs.python3];
          ports.http = 8000;
          dependsOn = ["db"];
          healthcheck = {
            test = ["CMD-SHELL" "true"];
            interval_secs = 5;
          };
        };
        services.db = {
          use = "postgresql";
          ports.postgres = 5432;
          volumes.data = {
            path = "/var/lib/postgresql";
            sizeMiB = 128;
          };
        };
        vms.front = {
          services = ["web"];
          worker = "worker-1";
          cpus = 2;
        };
        vms.back = {
          services = ["db"];
          worker = "worker-2";
          labels = ["ssd"];
        };
      })
    ];
  };

  r = demo.releaseData.prod;
  vm = id: lib.findFirst (v: v.id == id) null r.vms;
  svc = n: lib.findFirst (s: s.name == n) null r.model.services;
  roles = v: map (d: d.role) v.disks;
in
  assertEq "version" r.version 2
  && assertEq "system" r.system "demo"
  && assertEq "environment" r.environment "prod"
  && assertEq "vm ids" (map (v: v.id) r.vms) ["back" "front"]
  && assertEq "front worker" (vm "front").worker "worker-1"
  && assertEq "front cpus" (vm "front").cpus 2
  && assertEq "back labels" (vm "back").labels ["ssd"]
  && assertEq "front disks" (roles (vm "front")) ["store"]
  && assertEq "back disks" (roles (vm "back")) ["store" "volume"]
  && assert' "store disk is read-only" (builtins.head (vm "back").disks).readonly
  && assertEq "volume serial" (builtins.elemAt (vm "back").disks 1).serial "db-data"
  && assertEq "volume size" (builtins.elemAt (vm "back").disks 1).sizeMiB 128
  && assert' "kernel is a store path" (lib.hasPrefix "/nix/store/" (vm "front").kernel)
  && assert' "cmdline carries regInfo" (lib.hasInfix "regInfo=" (vm "front").cmdline)
  && assertEq "web placement" (svc "web").vm "front"
  && assertEq "web kind" (svc "web").kind "app"
  && assertEq "web ports" (svc "web").ports {http = 8000;}
  && assertEq "web health" (svc "web").health {
    test = ["CMD-SHELL" "true"];
    intervalSecs = 5;
    timeoutSecs = 10;
    retries = 3;
  }
  && assertEq "db kind" (svc "db").kind "ready-made"
  && assertEq "db use" (svc "db").use "postgresql"
  && assertEq "db health" (svc "db").health null
  && assertEq "relationships" r.model.relationships [
    {
      from = "web";
      to = "db";
    }
  ]
  && assert' "release file is a derivation" (lib.isDerivation demo.releases.prod)
