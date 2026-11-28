{...}: {
  services.cache = {
    use = "redis";
    config.settings.maxmemory = "64mb";
    ports.redis = {}; # number assigned by Nix
  };
}
