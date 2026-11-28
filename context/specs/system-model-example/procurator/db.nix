# DESIGN EXAMPLE (not implemented). Ready-made services: any NixOS
# `services.<name>` module by name; we find the package from the version.
# Always run as VMs (locally too), so they are set up identically everywhere.
{ ... }: {
  services.db = {
    use = "postgresql";
    version = "16";                         # -> pkgs.postgresql_16

    # The NixOS module's own options (services.postgresql.*).
    config = {
      ensureDatabases = [ "shop" ];
      ensureUsers = [
        { name = "api"; }
        { name = "worker"; }
        { name = "migrate"; }
      ];
    };

    ports.postgres = 5432;                  # fixed (could be left to Nix)

    # Pointed at the module's data dir automatically.
    volumes.data = { path = "/var/lib/postgresql"; sizeMiB = 20480; };

    healthcheck.test = [ "CMD" "pg_isready" "-h" "localhost" ];
  };
}
