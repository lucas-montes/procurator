# A system's release for one environment (format 2): the only thing the CI
# hands to the control plane. Everything a worker needs to boot each VM,
# plus the model (services, where they run, how they relate) that repohub's
# service map reads. Validated by ci_service/src/domain/release.rs.
#
#   {
#     "version": 2, "system": "shop", "environment": "prod",
#     "vms": [{ "id", "worker", "labels", "kernel", "initramfs", "cmdline",
#               "cpus", "memoryMiB", "services",
#               "disks": [{ "role": "store"|"root"|"volume", "source"?,
#                           "readonly", "serial"?, "sizeMiB"?, "imageType" }] }],
#     "model": { "services": [{ "name", "vm", "kind": "app"|"ready-made",
#                               "use", "ports": { <name>: <port> },
#                               "health": null | { "test", "intervalSecs",
#                                                  "timeoutSecs", "retries" },
#                               "oneShot" }],
#                "relationships": [{ "from", "to" }] }
#   }
#
# The file refers to every kernel, initrd and disk by store path, so
# building it builds every VM and its closure holds them all.
{
  lib,
  pkgs,
}: {
  name,
  environment,
  config, # the evaluated system (options.nix)
  vms, # mkVm result per VM name
}: let
  vmOf = service:
    lib.findFirst (vm: lib.elem service config.vms.${vm}.services) null (lib.attrNames config.vms);

  disk = d:
    {inherit (d) role readonly imageType;}
    // lib.optionalAttrs (d ? source) {inherit (d) source;}
    // lib.optionalAttrs (d ? serial) {inherit (d) serial sizeMiB;};

  vm = id: built: let
    declared = config.vms.${id};
    h = built.hypervisor;
  in {
    inherit id;
    inherit (declared) worker labels services;
    inherit (h) kernel initramfs cmdline cpus memoryMiB;
    disks = map disk h.disks;
  };

  health = hc:
    if hc == null
    then null
    else {
      inherit (hc) test retries;
      intervalSecs = hc.interval_secs;
      timeoutSecs = hc.timeout_secs;
    };

  service = svcName: s: {
    name = svcName;
    vm = vmOf svcName;
    kind =
      if s.use != null
      then "ready-made"
      else "app";
    inherit (s) use oneShot;
    ports = lib.mapAttrs (_: p: p.port) s.ports;
    health = health s.healthcheck;
  };

  relationships = lib.concatLists (lib.mapAttrsToList (from: s: map (to: {inherit from to;}) s.dependsOn) config.services);

  data = {
    version = 2;
    system = name;
    inherit environment;
    vms = lib.mapAttrsToList vm vms;
    model = {
      services = lib.mapAttrsToList service config.services;
      inherit relationships;
    };
  };
in {
  inherit data;
  file = pkgs.writeText "procurator-release-${name}-${environment}.json" (builtins.toJSON data);
}
