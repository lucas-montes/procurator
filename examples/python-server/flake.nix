{
  description = "hello-python: a tiny app to try Procurator end to end";

  inputs = {
    # Why github: the CI evaluates with restrict-eval and allows github: by
    # default. To build against a local checkout instead:
    #   nix build --override-input procurator path:../..
    procurator.url = "path:../..";
    # procurator.url = "github:lucas-montes/procurator";
    # Why: one nixpkgs for the app and the VM mkVm builds.
    nixpkgs.follows = "procurator/nixpkgs";
  };

  nixConfig = {
    # Why `extra-`: the bare `substituters`/`trusted-public-keys` keys REPLACE
    # the system defaults. Dropping cache.nixos.org makes a plain `nix build`
    # here try to bootstrap stdenv from source (~900 derivations). The `extra-`
    # forms append, so the local cache is consulted *in addition to* upstream.
    #
    # Equivalent NixOS form:
    #   nix.settings.extra-substituters = [ "http://127.0.0.1:8081/public" ];
    #   nix.settings.extra-trusted-public-keys = [ "cache.local:hfNlzq2QP6JLd9ghjD/6+IZ3A21etwghcrKP5wvJV2k=" ];
    extra-substituters = ["http://127.0.0.1:8081/public"];
    # This is the throwaway dev key committed at ../cache/cache-public.pem, so
    # the example works out of the box. Generate your own before trusting this
    # cache for anything real — the matching secret key is in the repo.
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
    # Service files are data only (services/*.nix). Each one describes one VM;
    # the worker is static for now (labels-based placement is a later section).
    service = import ./services/hello.nix;
    vms = {
      ${service.vm.id} = {
        inherit (service.vm) worker cpus memoryMiB;
        routes = [
          {
            host = service.route;
            service = service.name;
            port = service.port;
          }
        ];
      };
    };

    vmImage = (procurator.lib.${system}.vmImage {
      modules = [
        ./vm.nix
        {services.hello-python.package = app;}
      ];
    }).dir;

    # The spec `pcr-test cp publish` reads, generated from `vms` so it is never
    # hand-written. Each VM's image is its store path, which publish copies.
    spec = pkgs.writeText "spec.json" (builtins.toJSON {
      commit = self.rev or "dirty";
      intent = "hello-python";
      vms = pkgs.lib.mapAttrsToList (id: vm: {
        inherit id;
        inherit (vm) worker cpus routes;
        memory_mib = vm.memoryMiB;
        image = toString vmImage;
      }) vms;
    });
  in {
    packages.${system} = {
      default = app;

      # The VM image; `result/` holds kernel, initrd, rootfs.img and cmdline.
      vm-image = vmImage;

      # Deploy with: pcr-test cp publish result-spec --netrc <file>
      inherit spec;
    };

    apps.${system}.default = {
      type = "app";
      program = "${app}/bin/hello-python";
    };
  };
}
