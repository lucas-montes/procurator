{config, ...}: let
  db = config.services.db;
  cache = config.services.cache;
  # Same runtime as the API.
  inherit (config.services.api) packages;
  databaseUrl = "postgresql://shop@${db.host}:${toString db.ports.postgres.port}/shop";
in {
  services.worker = {
    cmd = "python -m shop.worker";
    src = ../.;
    inherit packages;
    env = {
      DATABASE_URL = databaseUrl;
      REDIS_URL = "redis://${cache.host}:${toString cache.ports.redis.port}";
    };
    dependsOn = ["db" "cache" "migrate"];
    dev.watch = ["shop/"];
  };

  services.migrate = {
    cmd = "python -m shop.migrate";
    src = ../.;
    inherit packages;
    oneShot = true;
    env.DATABASE_URL = databaseUrl;
    dependsOn = ["db"];
  };
}
