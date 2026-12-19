{
  description = "hello-python: a tiny app to try Procurator end to end";

  inputs = {
    # A local checkout; a published repo would use
    # procurator.url = "github:lucas-montes/procurator";
    procurator.url = "path:../..";
    # Why: one nixpkgs for the app and the base image.
    nixpkgs.follows = "procurator/nixpkgs";
  };

  nixConfig = {
    # Why `extra-`: the bare keys REPLACE the system defaults, and without
    # cache.nixos.org a plain `nix build` here bootstraps stdenv from source.
    # The `extra-` forms consult the local cache in addition to upstream.
    extra-substituters = ["http://127.0.0.1:8081/public"];
    # The throwaway dev key committed at ../../cache/cache-public.pem, so the
    # example works out of the box. Generate your own before trusting this
    # cache for anything real: the matching secret key is in the repo.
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
    py = pkgs.python3Packages;
    lib = procurator.lib.${system};

    # The app; its pytest suite runs as part of the build.
    app = py.buildPythonApplication {
      pname = "hello-python";
      version = "0.1.0";
      pyproject = true;
      src = ./.;
      build-system = [py.setuptools];
      nativeCheckInputs = [py.pytestCheckHook];
      pythonImportsCheck = ["hello.server"];
    };

    # One service: the worker runs it as `hello.service` in the VM, with its
    # settings as the JSON file `--config` reads. A settings change reloads
    # it (SIGHUP); a code change restarts it.
    hello = lib.service {
      name = "hello";
      package = app;
      command = ["${app}/bin/hello-python" "--config" "\${config}"];
      settings = {
        port = 8000;
        name = "procurator";
      };
      reload = {signal = "SIGHUP";};
      ports = {http = 8000;};
      # Reachable as hello.dev.python-server.<ingress domain>.
      routes = ["http"];
      health = {
        port = "http";
        path = "/health";
      };
    };
  in {
    packages.${system}.default = app;

    apps.${system}.default = {
      type = "app";
      program = "${app}/bin/hello-python";
    };

    # The whole desired state of python-server/dev: what the CI deploys from
    # the deploy branch, and what `pcr-test cp publish .#procuratorDeployment`
    # publishes.
    procuratorDeployment = lib.deployment {
      project = "python-server";
      environment = "dev";
      inherit self;
      vms.hello = {
        worker = "worker-1";
        cpus = 1;
        memoryMiB = 512;
        services = [hello];
      };
    };
  };
}
