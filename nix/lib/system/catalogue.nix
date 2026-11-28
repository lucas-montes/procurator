# EXPERIMENTAL. How a `use = "<name>"` service maps onto its NixOS module,
# for the few things that cannot be derived from the name alone. A name not
# listed here is used as `services.<name>` with unit `<name>.service` and no
# port or data-dir wiring.
#
#   at        attribute path of the module's options under `services`
#   unit      systemd unit other services wait for
#   port      the module options that set its listening port
#   dataDir   the directory it keeps data in by default (a volume mounted
#             there needs no extra option)
{lib}: {
  postgresql = {
    at = ["postgresql"];
    unit = "postgresql.service";
    port = p: {settings.port = p;};
    dataDir = "/var/lib/postgresql";
    # Trust for the system's own roles (decided 2026-11-25); only loopback in
    # this prototype, since cross-VM traffic does not exist yet.
    extra = {
      enableTCPIP = true;
      authentication = lib.mkOverride 10 ''
        local all all trust
        host  all all 127.0.0.1/32 trust
        host  all all ::1/128 trust
      '';
    };
  };

  redis = {
    at = ["redis" "servers" ""];
    unit = "redis.service";
    port = p: {port = p;};
    dataDir = "/var/lib/redis";
    extra = {};
  };
}
