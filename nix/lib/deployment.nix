# A deployment file (context/specs/deployment-schema.md, schema 3): the
# whole desired state of one scope, `project` + `environment`, as one JSON
# file in the store. Publishing it (CI, or `pcr-test cp publish`) copies
# its closure to the cache, and that closure holds everything a worker
# needs: the base image, every package and every config file.
#
#   procurator.lib.${system}.deployment {
#     project = "shop";
#     environment = "dev";
#     self = self;                     # the revision: self.rev, self.dirtyRev or "unknown"
#     vms.web = {
#       worker = "worker-1";           # placement: static, on this worker
#       cpus = 1;
#       memoryMiB = 512;
#       volumes = [ { serial = "data"; sizeMiB = 1024; mount = "/var/lib/web"; } ];
#       services = [ (procurator.lib.${system}.service { … }) ];
#       tags = [ "pii" ];              # optional: facts for people and the atlas
#       facts = { zone = "eu-west"; };
#     };
#   }
#
# Each route of a service gets the host `<service>.<environment>.<project>`,
# so a service has at most one route. Every VM boots the base image
# (./baseImage.nix).
{
  pkgs,
  baseImage,
}: {
  project,
  environment,
  vms,
  self ? null,
}: let
  inherit (pkgs) lib;

  revision =
    if self == null
    then "unknown"
    else self.rev or self.dirtyRev or "unknown";

  route = service: port: {
    host = "${service.name}.${environment}.${project}";
    inherit port;
  };

  serviceEntry = service: let
    routes = service.routes or [];
  in
    assert lib.assertMsg (lib.length routes <= 1)
    "service ${service.name}: at most one route (its host is ${service.name}.${environment}.${project})";
      service // {routes = map (r: route service r.port) routes;};

  vmEntry = id: vm:
    assert lib.assertMsg ((vm.services or []) != []) "vm ${id}: no services"; {
      inherit id;
      placement = {
        strategy = "static";
        inherit (vm) worker;
      };
      inherit (vm) cpus memoryMiB;
      kernel = baseImage.kernel;
      initramfs = baseImage.initrd;
      cmdline = baseImage.cmdline;
      volumes = vm.volumes or [];
      services = map serviceEntry vm.services;
    }
    // lib.optionalAttrs ((vm.tags or []) != []) {inherit (vm) tags;}
    // lib.optionalAttrs ((vm.facts or {}) != {}) {inherit (vm) facts;};

  file = {
    version = 3;
    inherit project environment revision;
    vms = lib.mapAttrsToList vmEntry vms;
  };
in
  # Why toJSON with writeText: the store paths in the file keep their
  # string context, so they become the file's references.
  pkgs.writeText "procurator-deployment-${project}-${environment}.json" (builtins.toJSON file)
