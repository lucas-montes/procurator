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
    makeHello = name:
      lib.service {
        name = "${name}";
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
        # For people and the atlas only. The cluster must define the tag
        # (`services.procurator.facts.tags.internal-api`), or publishing is
        # refused; the owner must be a directory group when there is one.
        tags = ["internal-api"];
        facts = {
          owner = "platform";
          data = ["greetings"];
        };
      };

    hello = makeHello "hello";
    hello2 = makeHello "hello-two";
    # A second service: calls hello through the worker's ingress every 10 s,
    # and once more a host it did not declare, which the ingress refuses
    # (403). Its journal shows both answers; the atlas shows the call.
    caller = lib.service {
      name = "caller";
      package = app;
      command = ["${app}/bin/hello-caller" "--config" "\${config}"];
      settings = {
        # The worker ingress's port; the caller reaches it at its gateway.
        ingress_port = 18100;
        undeclared = "nothing.dev.python-server";
        interval = 10;
      };
      calls = [
        {
          service = "hello.dev.python-server";
          port = "http";
        }
      ];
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
      vms.second-hello = {
        worker = "worker-2";
        cpus = 1;
        memoryMiB = 512;
        services = [hello2];
      };
      vms.hello = {
        worker = "worker-1";
        cpus = 1;
        memoryMiB = 512;
        services = [hello];
      };
      # Same worker: calls go through that worker's ingress.
      vms.caller = {
        worker = "worker-1";
        cpus = 1;
        memoryMiB = 256;
        services = [caller];
      };
    };
  };
}
