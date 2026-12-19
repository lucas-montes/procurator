# A service of a deployment file (context/specs/deployment-schema.md): data,
# not a NixOS module. The worker runs it as a systemd unit `<name>.service`
# on the VM it is placed in, the same way it would run on a host.
#
#   web = procurator.lib.${system}.service {
#     name = "web";
#     package = pkgs.my-app;
#     command = [ "${pkgs.my-app}/bin/my-app" "--config" "\${config}" ];
#     settings = { listen = 8000; };          # written as the JSON config file
#     reload = { signal = "SIGHUP"; };        # or "restart" (the default)
#     secrets = [ "db-password" ];            # $CREDENTIALS_DIRECTORY/<name>
#     ports = { http = 8000; };
#     routes = [ "http" ];                    # ports reachable from outside
#     calls = [ { service = "api.prod.shop"; port = "http"; } ];
#     tags = [ "internal-api" ];               # bundles the cluster defines
#     facts = { owner = "payments"; data = [ "pii" ]; };
#     health = { port = "http"; path = "/health"; };
#     metrics = { port = "http"; path = "/metrics"; };
#   };
#
# `${config}` in `command` (written "\${config}" in Nix) is replaced by the
# runtime with the service's stable config path. Route hosts are derived
# by `procurator.lib.<system>.deployment`, which knows the project and
# environment: each route here carries its port name only.
#
# `calls` names the services this one may call through the worker's
# ingress (by route host, any project), and the port of each. When the
# service has settings, their hosts are also written into its config file
# as `calls` (a list), so the app needs no copy of them.
#
# `tags` and `facts` (owner, zone, protocol, auth, data, external) are for
# people and the atlas only; the cluster's defaults and tags fill what a
# service and its VM leave out (context/specs/deployment-schema.md).
{pkgs}: {
  name,
  package,
  command,
  settings ? null,
  reload ? "restart",
  secrets ? [],
  ports ? {},
  routes ? [],
  calls ? [],
  tags ? [],
  facts ? {},
  health ? null,
  metrics ? null,
}: let
  inherit (pkgs) lib;

  configToken = "\${config}";
  usesConfig = lib.any (arg: lib.hasInfix configToken arg) command;
  callHosts = map (call: call.service) calls;
  config =
    if settings == null
    then null
    else
      pkgs.writeText "${name}-config.json" (builtins.toJSON (
        settings // lib.optionalAttrs (calls != []) {calls = callHosts;}
      ));

  endpoint = what: value:
    if value == null
    then {}
    else {
      ${what} = {inherit (value) port path;};
    };
in
  assert lib.assertMsg (command != []) "service ${name}: command is empty";
  assert lib.assertMsg (!usesConfig || settings != null)
  "service ${name}: command uses ${configToken} but there are no settings";
    {
      inherit name reload;
      package = "${package}";
      command = map toString command;
      secrets = map (secret: {name = secret;}) secrets;
      ports = lib.mapAttrsToList (port: number: {
        name = port;
        port = number;
      })
      ports;
      routes = map (port: {inherit port;}) routes;
      calls = map (call: {inherit (call) service port;}) calls;
    }
    // lib.optionalAttrs (tags != []) {inherit tags;}
    // lib.optionalAttrs (facts != {}) {inherit facts;}
    // lib.optionalAttrs (config != null) {config = "${config}";}
    // endpoint "health" health
    // endpoint "metrics" metrics
