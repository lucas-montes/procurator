# DESIGN EXAMPLE (not implemented). A background job runner from the same
# repo, plus a one-shot migration that runs before the API starts.
{ config, ... }:
let
  db = config.services.db;
  cache = config.services.cache;
  python = config.services.api.packages;   # reuse the API's runtime
in {
  services.worker = {
    cmd = "python -m shop.worker";
    src = ../.;
    packages = python;
    env = {
      DATABASE_URL = "postgresql://worker@${db.host}:${toString db.ports.postgres.port}/shop";
      REDIS_URL = "redis://${cache.host}:${toString cache.ports.redis.port}";
    };
    dependsOn = [ "db" "cache" "migrate" ];
    dev.watch = [ "shop/" ];
    # no ports: nothing connects to it
  };

  services.migrate = {
    cmd = "python -m shop.migrate";
    src = ../.;
    packages = python;
    oneShot = true;                         # runs to completion; failure stops startup
    env.DATABASE_URL = "postgresql://migrate@${db.host}:${toString db.ports.postgres.port}/shop";
    dependsOn = [ "db" ];
  };
}
