{...}: {
  services.db = {
    use = "postgresql";
    version = "16";
    config = {
      ensureDatabases = ["shop"];
      # One role for the whole app: api, worker and migrate share the schema.
      ensureUsers = [
        {
          name = "shop";
          ensureDBOwnership = true;
        }
      ];
    };
    ports.postgres = 5432;
    volumes.data = {
      path = "/var/lib/postgresql";
      sizeMiB = 512;
    };
    healthcheck.test = ["CMD" "pg_isready" "-h" "localhost"];
  };
}
