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
    pLibs = procurator.libs.${system};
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

    vms = {
      database = {
        services = [];
        cpu = 1;
        memoryMiB = 512;
      };
      server = {
        services = [];
        cpu = 1;
        memoryMiB = 512;
      };
    };
  in {
    checks = {};
    procurator = {
      inherit vms;
    };
  };
}
