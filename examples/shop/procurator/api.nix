{
  config,
  pkgs,
  ...
}: let
  api = config.services.api;
  db = config.services.db;
  cache = config.services.cache;
in {
  services.api = {
    cmd = "python -m shop.api";
    src = ../.;
    packages = [(pkgs.python3.withPackages (p: [p.psycopg p.redis])) pkgs.curl];

    ports.http = {}; # number assigned by Nix

    volumes.uploads = {
      path = "/var/lib/shop/uploads";
      sizeMiB = 64;
    };

    secrets.stripe-key = {};

    env = {
      PORT = toString api.ports.http.port;
      UPLOAD_DIR = api.volumes.uploads.path;
      STRIPE_KEY_FILE = api.secrets.stripe-key.path;
      DATABASE_URL = "postgresql://shop@${db.host}:${toString db.ports.postgres.port}/shop";
      REDIS_URL = "redis://${cache.host}:${toString cache.ports.redis.port}";
    };

    dependsOn = ["db" "cache" "migrate"];

    healthcheck = {
      test = ["CMD-SHELL" "curl -fs http://localhost:$PORT/health"];
      interval_secs = 10;
    };

    dev.watch = ["shop/"];
  };
}
