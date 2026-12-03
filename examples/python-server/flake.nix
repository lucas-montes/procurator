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

    appModule = {services.hello-python.package = app;};

    # The VM Procurator deploys (full root disk, deployment format 1).
    vm = pLibs.mkVm {
      name = "hello-python";
      modules = [./vm.nix appModule];
    };

    # Boot the VM by hand on br0, no control plane or worker involved.
    # Needs root for the tap: `sudo nix run .#runVm`, then
    #   curl http://10.0.0.40:8000/
    runVm = pkgs.writeShellScriptBin "run-vm" ''
      set -euo pipefail
      IP_BIN=${pkgs.iproute2}/bin/ip
      TAP=tap-hello
      "$IP_BIN" link delete "$TAP" 2>/dev/null || true
      "$IP_BIN" tuntap add dev "$TAP" mode tap vnet_hdr
      "$IP_BIN" link set "$TAP" master br0
      "$IP_BIN" link set "$TAP" up
      trap '"$IP_BIN" link delete "$TAP" 2>/dev/null || true' EXIT
      TAP="$TAP" MAC=a4:a1:c2:00:00:40 IP=10.0.0.40 GW=10.0.0.1 PFX=8 \
        ${vm.runner}/bin/run-hello-python "$@"
    '';
  in {
    packages.${system} = {
      default = app;
      inherit runVm;
      vmArtifacts = vm.artifacts;
    };

    apps.${system} = {
      default = {
        type = "app";
        program = "${app}/bin/hello-python";
        meta.description = "Run the service on localhost:8000";
      };
      runVm = {
        type = "app";
        program = "${runVm}/bin/run-vm";
        meta.description = "Boot the VM on br0 at 10.0.0.40 (needs sudo)";
      };
    };

    # What the CI builds on every push (procurator.nix: checks = "all").
    checks.${system} = {
      # Builds the app, which runs its unit tests.
      unit = app;

      lint = pkgs.runCommand "hello-python-lint" {nativeBuildInputs = [pkgs.ruff];} ''
        ruff check --no-cache ${./src} ${./tests}
        ruff format --check --no-cache ${./src} ${./tests}
        touch $out
      '';

      # Boots the service in a QEMU VM and calls it. Needs the `kvm`
      # system feature on the builder.
      vm-boot = pkgs.testers.runNixOSTest {
        name = "hello-python-vm-boot";
        nodes.machine = {pkgs, ...}: {
          imports = [./service.nix appModule];
          environment.systemPackages = [pkgs.curl];
          services.hello-python.name = "vm-test";
        };
        testScript = ''
          machine.wait_for_unit("hello-python.service")
          machine.wait_for_open_port(8000)
          machine.succeed("curl -sf localhost:8000/health")
          assert "Hello, vm-test!" in machine.succeed("curl -sf localhost:8000/")
        '';
      };
    };

    # What a passing run on deploy.branch deploys: one VM on worker-1.
    procuratorDeployment = pLibs.deployment {
      vms.hello-python = {
        worker = "worker-1";
        inherit (vm) nixos;
      };
    };
  };
}
