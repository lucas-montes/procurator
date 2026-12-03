# The app as a NixOS service. Shared by the VM (./vm.nix) and the
# `vm-boot` check, so the check tests what gets deployed.
{ config, lib, ... }:
let
  cfg = config.services.hello-python;
in
{
  options.services.hello-python = {
    package = lib.mkOption {
      type = lib.types.package;
      description = "The hello-python package (the flake's packages.default).";
    };
    port = lib.mkOption {
      type = lib.types.port;
      default = 8000;
    };
    name = lib.mkOption {
      type = lib.types.str;
      default = "procurator";
      description = "Who `/` greets.";
    };
  };

  config = {
    systemd.services.hello-python = {
      description = "hello-python HTTP service";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      environment = {
        PORT = toString cfg.port;
        HELLO_NAME = cfg.name;
      };
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/hello-python";
        DynamicUser = true;
        Restart = "always";
      };
    };

    networking.firewall.allowedTCPPorts = [ cfg.port ];
  };
}
