# DESIGN EXAMPLE (not implemented). An app from this repo.
{ config, pkgs, ... }:
let
  api = config.services.api;
  db = config.services.db;
  cache = config.services.cache;
  python = pkgs.python3.withPackages (p: [ p.fastapi p.uvicorn p.psycopg p.redis ]);
in {
  services.api = {
    # What runs: one of three levels
    #   cmd only            "a regular command"
    #   package only        package = self.packages.${system}.api;  (its main program)
    #   package + cmd       package's bin/ on PATH, cmd runs
    cmd = "uvicorn shop.api:app --host 0.0.0.0 --port $PORT";
    src = ../.;                         # working directory: the repo
    packages = [ python pkgs.curl ];    # on PATH locally and in the VM (curl: healthcheck)

    # Named ports. No number: Nix assigns one (same everywhere), e.g. 20000.
    ports.http = { };

    # Persistent data: the path is always given; the service reads it by
    # reference. In VMs it is a disk mounted there; in `pcr stack up`
    # (processes) it maps to .procurator/state/api/uploads.
    volumes.uploads = { path = "/var/lib/shop/uploads"; sizeMiB = 1024; };

    # Secret values are never in Nix: the service reads a file.
    # Locally from a git-ignored file; deployed, delivered by the worker (later).
    secrets.stripe-key = { };

    # The user names every variable; values come from references.
    # Hosts are always names: db.local.shop.internal (local),
    # db.prod.shop.internal (prod) — resolved by pcr stack locally and by the
    # worker's DNS when deployed.
    env = {
      PORT = toString api.ports.http.port;
      UPLOAD_DIR = api.volumes.uploads.path;
      STRIPE_KEY_FILE = api.secrets.stripe-key.path;
      DATABASE_URL = "postgresql://api@${db.host}:${toString db.ports.postgres.port}/shop";
      REDIS_URL = "redis://${cache.host}:${toString cache.ports.redis.port}";
      LOG_LEVEL = "info";
    };

    # Start after db and cache, AND allow api -> db / cache (all their
    # ports) through the firewall. Undeclared VM-to-VM traffic is dropped.
    dependsOn = [ "db" "cache" ];

    restart = "on-failure";             # never | on-failure | always

    # Same check everywhere (tools from `packages`).
    healthcheck = {
      test = [ "CMD-SHELL" "curl -fs http://localhost:$PORT/health" ];
      interval_secs = 10;
    };

    # Local process mode only: restart when these change (hot reload).
    dev.watch = [ "shop/" ];

    # OPEN — public access (not decided): through the worker's TLS proxy.
    # One of the shapes under discussion:
    #   expose.http = { subdomain = "shop"; auth = "public"; };   # https://shop.<domain>
  };
}
