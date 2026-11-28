# DESIGN EXAMPLE (not implemented). A ready-made service with no version:
# the default package from nixpkgs.
{ ... }: {
  services.cache = {
    use = "redis";
    config.settings.maxmemory = "256mb";    # services.redis.servers."".settings
    ports.redis = { };                      # Nix assigns the number
    healthcheck.test = [ "CMD" "redis-cli" "-p" "$PORT" "ping" ];
  };
}
