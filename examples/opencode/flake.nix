{
  description = "opencode: an opencode server in a VM, reached through the worker's proxy";

  inputs = {
    # A local checkout; a published repo would use
    # procurator.url = "github:lucas-montes/procurator";
    procurator.url = "path:../..";
    # Why: one nixpkgs for the app and the base image.
    nixpkgs.follows = "procurator/nixpkgs";
  };

  nixConfig = {
    # The local cache in addition to upstream (see examples/python-server).
    extra-substituters = ["http://127.0.0.1:8081/public"];
    # The throwaway dev key committed at ../../cache/cache-public.pem.
    extra-trusted-public-keys = ["cache.local:hfNlzq2QP6JLd9ghjD/6+IZ3A21etwghcrKP5wvJV2k="];
    accept-flake-config = true;
  };

  outputs = {
    self,
    nixpkgs,
    procurator,
    ...
  }: let
    system = "x86_64-linux";
    pkgs = nixpkgs.legacyPackages.${system};
    lib = procurator.lib.${system};

    # Port 4096: where the worker's public proxy forwards
    # (`https://<vm key>.<proxy base domain>/`, worker/src/proxy/core.rs).
    port = 4096;

    # opencode with the tools it runs, and a writable home: the VM's root is
    # in memory and the unit has no HOME of its own.
    server = pkgs.writeShellApplication {
      name = "opencode-server";
      runtimeInputs = [pkgs.opencode pkgs.git pkgs.curl pkgs.python3 pkgs.coreutils];
      text = ''
        export HOME=/var/lib/opencode
        mkdir -p "$HOME"
        cd "$HOME"
        exec opencode web --port ${toString port} --hostname 0.0.0.0
      '';
    };

    opencode = lib.service {
      name = "opencode";
      package = server;
      command = ["${server}/bin/opencode-server"];
      ports = {http = port;};
      # Also reachable as opencode.dev.opencode.<ingress domain>.
      routes = ["http"];
      health = {
        port = "http";
        path = "/";
      };
      facts = {
        owner = "platform";
      };
    };
  in {
    packages.${system}.default = server;

    # The whole desired state of opencode/dev, published with
    # `pcr-test cp publish .#procuratorDeployment`.
    procuratorDeployment = lib.deployment {
      project = "opencode";
      environment = "dev";
      inherit self;
      vms.opencode = {
        worker = "worker-1";
        cpus = 2;
        memoryMiB = 1024;
        services = [opencode];
      };
    };
  };
}
