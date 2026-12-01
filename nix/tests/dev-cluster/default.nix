# The dev cluster: every Procurator service on two QEMU VMs, wired the way a
# real install is, with the NixOS modules from ../../modules.
#
#   monolith  git server, the monolith (CI, repohub, cache, embedded control
#             plane), the console
#   worker1   the worker, its VM bridge, nested KVM; substitutes from the
#             monolith's public cache; journal gateway for the console
#
# Used twice (flake.nix):
#   nix build .#checks.x86_64-linux.nixos-dev-cluster -L
#       the test: push ./app.nix's flake, wait for CI, the deploy, the VM
#   nix run .#dev-cluster
#       the same VMs to play with, ports forwarded to localhost
#       (see "Test everything" in the root README)
#
# The VMs are offline, so the app's flake has its inputs locked to store
# paths that are already in the monolith (nixpkgs, this `nix/` directory),
# and what the CI builds is prebuilt on the host.
{
  pkgs,
  nixpkgs,
}: let
  inherit (pkgs) lib;
  system = pkgs.stdenv.hostPlatform.system;

  # Why "source": a `path:` flake input is copied under that name, so the
  # host and the monolith see the same store path and the same derivations.
  nixSrc = builtins.path {
    path = ../..;
    name = "source";
  };
  app = import "${nixSrc}/tests/dev-cluster/app.nix" {inherit nixpkgs system;};

  # The flake pushed to the git server. nixpkgs is our own github: input,
  # locked below to the same rev: nixosSystem stamps the system with the
  # input's rev and lastModified, which a `path:` input lacks, so a path
  # would give other derivations than the prebuilt ones. Offline, Nix finds
  # the locked source in the store by its narHash.
  appFlake = pkgs.writeText "flake.nix" ''
    {
      inputs.nixpkgs.url = "github:NixOS/nixpkgs/${nixpkgs.rev}";
      inputs.pcr = { url = "path:${nixSrc}"; flake = false; };
      outputs = { self, nixpkgs, pcr }:
        import "''${pcr}/tests/dev-cluster/app.nix" { inherit nixpkgs; };
    }
  '';
  # Seed lock for nixpkgs; `nix flake lock --offline` adds pcr.
  appLock = pkgs.writeText "flake.lock" (builtins.toJSON {
    nodes = {
      nixpkgs = {
        locked = {
          type = "github";
          owner = "NixOS";
          repo = "nixpkgs";
          inherit (nixpkgs) rev narHash lastModified;
        };
        original = {
          type = "github";
          owner = "NixOS";
          repo = "nixpkgs";
          inherit (nixpkgs) rev;
        };
      };
      root.inputs.nixpkgs = "nixpkgs";
    };
    root = "root";
    version = 7;
  });
  appConfig = pkgs.writeText "procurator.nix" ''
    {
      ci.checks = "all";
      # Why: the worker reads the public cache without a token.
      ci.cache = "public";
      # The embedded control plane deploys in process; non-null turns it on.
      deploy = { url = "http://127.0.0.1:7000/deploy"; branch = "main"; };
    }
  '';

  # Throwaway secrets, world-readable in the store: dev only. The tokens
  # are the literal strings admin-dev-token and hook-dev-token.
  secrets = pkgs.runCommand "dev-cluster-secrets" {nativeBuildInputs = [pkgs.nix pkgs.openssl pkgs.openssh];} ''
    export HOME=$TMPDIR
    mkdir -p $out
    nix --extra-experimental-features nix-command key generate-secret --key-name dev-public > $out/cache.secret
    nix --extra-experimental-features nix-command key convert-secret-to-public < $out/cache.secret > $out/cache.public
    printf %s admin-dev-token | sha256sum | cut -d' ' -f1 > $out/admin.sha256
    printf %s hook-dev-token | sha256sum | cut -d' ' -f1 > $out/hook.sha256
    ssh-keygen -q -t ed25519 -N "" -C dev@dev-cluster -f $out/ssh-key
    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj /CN=worker1 \
      -keyout $out/proxy.key -out $out/proxy.crt 2>/dev/null
  '';
  readLine = f: lib.removeSuffix "\n" (builtins.readFile f);
  cachePublicKey = readLine "${secrets}/cache.public";
  nixosCacheKey = "cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=";

  cluster = {
    cluster.vms = {
      monolith = {
        role = "control-plane";
        deployment.addr = "monolith";
      };
      worker1 = {
        role = "worker";
        deployment.addr = "worker1";
      };
    };
  };

  controlPlaneConfig = (pkgs.formats.toml {}).generate "control-plane.toml" {
    hostname = "monolith";
    addr = "0.0.0.0:7001";
    workers = [{id = "worker-1";}];
  };
in {
  name = "dev-cluster";

  nodes.monolith = {...}: {
    imports = [../../modules cluster];

    virtualisation = {
      cores = 2;
      memorySize = 4096;
      diskSize = 8192;
      # The app's inputs and prebuilt outputs (see the top of the file).
      additionalPaths = [
        nixpkgs.outPath
        nixSrc
        app.procuratorDeployment
        app.checks.${system}.page
      ];
    };

    environment.systemPackages = [pkgs.git pkgs.jq];
    services.openssh.enable = true;
    networking.firewall.allowedTCPPorts = [7001 8081 8082 8083 8095];

    services.procurator.gitServer = {
      enable = true;
      ciTokenFile = "/run/secrets/ci-hook-token";
      # The test pushes as `git` over SSH, the way a user does.
      authorizedKeys = [(readLine "${secrets}/ssh-key.pub")];
    };

    services.procurator.monolith = {
      enable = true;
      controlPlaneConfig = "${controlPlaneConfig}";
    };

    services.procurator.ci = {
      hookTokenSha256 = readLine "${secrets}/hook.sha256";
      # Why: the app's inputs are store paths, not a forge.
      # path: for the test's app (inputs are store paths); the forges for
      # projects pushed by hand in `nix run .#dev-cluster`.
      allowedUris = ["path:/nix/store/" "github:" "https://github.com/"];
      cache = {
        url = "http://monolith:8081";
        netrcFile = "/run/secrets/ci-netrc";
        trustedPublicKeys = [cachePublicKey];
      };
    };

    services.procurator.cache = {
      enable = true;
      addr = "0.0.0.0:8081";
      adminTokenSha256 = readLine "${secrets}/admin.sha256";
      caches.public = {
        visibility = "public";
        signKeyFile = "${secrets}/cache.secret";
      };
    };

    services.procurator.repohub.addr = "0.0.0.0:8083";
    # The control plane in the same process, for the deployment pages.
    services.procurator.repohub.controlPlaneAddr = "127.0.0.1:7001";
    # The worker's API, for VM logs (test nodes: worker1 is 192.168.1.2).
    services.procurator.repohub.workerAddrs.worker-1 = "192.168.1.2:8080";

    services.procurator.console = {
      enable = true;
      httpAddr = "0.0.0.0:8095";
      # Explicit sources: the control plane runs inside the monolith's
      # unit, and the worker's id (worker-1, as the examples deploy to) is
      # not its host name.
      extraSources = [
        {
          name = "control-plane";
          service = "control_plane";
          kind = "journal_local";
          unit = "procurator.service";
        }
        {
          name = "worker-1";
          service = "worker:worker-1";
          kind = "journal_gateway";
          url = "http://worker1:19531";
          unit = "procurator-worker.service";
        }
      ];
    };
  };

  nodes.worker1 = {...}: {
    imports = [../../modules cluster];

    virtualisation = {
      cores = 2;
      # Why: the substituted VM closure (store overlay, tmpfs) and its disk
      # copy in /run both live in RAM.
      memorySize = 6144;
      diskSize = 8192;
      # Why: by default a test VM sees the host's whole store, so the
      # deployed VM's paths would already be there. With its own store
      # image the worker has to fetch them from the monolith's cache.
      useNixStoreImage = true;
      # Why: the store image alone is read-only (writableStore defaults to
      # mountHostNixStore, false here), and the worker realises the
      # deployed paths. Upper layer on the VM's disk, not in RAM.
      writableStore = true;
      writableStoreUseTmpfs = false;
    };

    # Why: the worker copies each VM's root disk into its runtime dir
    # (/run, a tmpfs, 25% of RAM by default); the app's disk is ~1.3 GB.
    boot.runSize = "75%";

    environment.systemPackages = [pkgs.curl];

    services.procurator.worker = {
      enable = true;
      workerId = "worker-1";
      # Why an IP: master_addr is a socket address. Test nodes get
      # 192.168.1.<n> in name order, so monolith is .1.
      masterAddr = "192.168.1.1:7001";
      proxyTlsCertPath = "${secrets}/proxy.crt";
      proxyTlsKeyPath = "${secrets}/proxy.key";
      proxyJwtHs256Secret = "dev-cluster-proxy-secret";
      # Why /24: the QEMU user network (eth0) is 10.0.2.0/24.
      bridgeGateway = "10.0.0.1";
      ipPoolStart = "10.0.0.2";
      ipPoolEnd = "10.0.0.254";
      ipNetmask = "255.255.255.0";
      # Apps by host: <service>.<environment>.<system>.apps.test.
      ingress = {
        listenAddr = "0.0.0.0:8100";
        domain = "apps.test";
      };
    };
    # 8080: the worker's API (repohub reads VM logs there); 8100: the ingress.
    networking.firewall.allowedTCPPorts = [8080 8100];

    services.procurator.vmm = {
      enable = true;
      externalInterface = "eth1";
      bridgePrefixLength = 24;
    };

    services.procurator.journalGateway = {
      enable = true;
      openFirewall = true;
    };

    # The worker fetches the boot files a deploy names from here.
    nix.settings = {
      substituters = lib.mkForce ["http://monolith:8081/public"];
      trusted-public-keys = [cachePublicKey nixosCacheKey];
    };
  };

  # Only in `nix run .#dev-cluster`: the VMs reach the internet through
  # QEMU's user network (the sandboxed test cannot), and the UIs and git
  # are forwarded to localhost.
  interactive.nodes.monolith = {
    virtualisation.forwardPorts = map (p: {
      from = "host";
      host.port = p.host;
      guest.port = p.guest;
    }) [
      {
        host = 2222;
        guest = 22;
      }
      {
        host = 18081;
        guest = 8081;
      }
      {
        host = 18082;
        guest = 8082;
      }
      {
        host = 18083;
        guest = 8083;
      }
      {
        host = 18095;
        guest = 8095;
      }
    ];
    # Why: pushed projects fetch nixpkgs and friends.
    nix.settings.substituters = lib.mkForce ["https://cache.nixos.org"];
    nix.settings.trusted-public-keys = [nixosCacheKey];
    services.openssh = {
      enable = true;
      settings.PermitRootLogin = "yes";
    };
    # Why: for `git push ssh://root@localhost:2222/…` from the host.
    users.users.root.hashedPasswordFile = lib.mkForce null;
    users.users.root.initialPassword = "dev";
  };
  interactive.nodes.worker1 = {
    nix.settings.substituters = lib.mkForce ["http://monolith:8081/public" "https://cache.nixos.org"];
  };

  testScript = {nodes, ...}: let
    repohubConfig = nodes.monolith.services.procurator.repohub.configFile;
    repohubUser = nodes.monolith.services.procurator.systemUser;
  in ''
    import json
    import time

    REPO = "/var/lib/git-server/dev/hello.git"
    WORK = "/root/hello"

    def wait_json(machine, cmd, ok, what, tries=600):
        for _ in range(tries):
            status, out = machine.execute(cmd)
            if status == 0:
                try:
                    value = json.loads(out)
                except ValueError:
                    value = None
                if value is not None and ok(value):
                    return value
            time.sleep(2)
        raise Exception(f"timed out waiting for {what}")

    start_all()
    monolith.wait_for_unit("procurator.service")
    monolith.wait_for_open_port(8081)
    monolith.wait_for_open_port(8082)
    monolith.wait_for_open_port(7001)
    worker1.wait_for_unit("procurator-worker.service")
    monolith.wait_for_unit("sshd.service")

    with subtest("secrets: hook token, CI cache token"):
        monolith.succeed("mkdir -p /run/secrets && printf %s hook-dev-token > /run/secrets/ci-hook-token")
        minted = monolith.succeed(
            "curl -sSf -X POST http://127.0.0.1:8081/_api/v1/tokens "
            "-H 'Authorization: Bearer admin-dev-token' -H 'Content-Type: application/json' "
            "-d '{\"name\":\"ci\",\"grants\":[{\"cache\":\"public\",\"permission\":\"write\"}]}'"
        )
        token = json.loads(minted)["token"]
        user = monolith.succeed("systemctl show -p User --value procurator.service").strip()
        monolith.succeed(
            "printf 'machine monolith password %s\\n' " + token + " > /run/secrets/ci-netrc"
            f" && chown {user} /run/secrets/ci-netrc && chmod 600 /run/secrets/ci-netrc"
        )

    with subtest("repohub: user, project, public repo"):
        api = "curl -sSf -H 'Content-Type: application/json' http://127.0.0.1:8083"
        monolith.succeed(api + "/users -d '{\"username\":\"dev\"}'")
        monolith.succeed(api + "/dev/projects -d '{\"name\":\"hello\"}'")
        # Why: repohub runs `git init --bare` at {REPO}; the git server's
        # global hooksPath gives it the CI hook.
        monolith.succeed(api + "/dev/hello/repositories -d '{\"name\":\"hello\"}'")
        print(monolith.succeed(f"stat -c '%U:%G %A %n' {REPO} {REPO}/objects"))
        # Why public: anonymous readers (this test, the README's curls) may
        # then read its runs, and its outputs go to the public cache.
        monolith.succeed(
            "runuser -u ${repohubUser} -- ${pkgs.repohub}/bin/repohub "
            "--config ${repohubConfig} repo visibility dev hello public"
        )

    with subtest("push the app"):
        monolith.succeed(
            "install -D -m 600 ${secrets}/ssh-key /root/.ssh/dev && "
            f"mkdir -p {WORK} && cd {WORK} && git init -q -b main && "
            "cp ${appFlake} flake.nix && cp ${appLock} flake.lock && cp ${appConfig} procurator.nix && chmod u+w flake.* *.nix && git add -A && "
            "nix --extra-experimental-features 'nix-command flakes' flake lock --offline && "
            "git add -A && git -c user.name=dev -c user.email=dev@example.org commit -qm hello && "
            "GIT_SSH_COMMAND='ssh -i /root/.ssh/dev -o StrictHostKeyChecking=no' "
            "git push -q git@localhost:dev/hello.git HEAD:refs/heads/main"
        )

    with subtest("CI passes"):
        run = wait_json(
            monolith,
            "curl -sf http://127.0.0.1:8082/api/repos/dev/hello/runs",
            lambda b: any(r["status"] not in ("queued", "running") for r in b["runs"]),
            "the CI run",
        )["runs"][0]
        print(monolith.succeed(f"curl -s http://127.0.0.1:8082/api/runs/{run['id']}/checks"))
        print(monolith.succeed(f"curl -s http://127.0.0.1:8082/api/runs/{run['id']}/log"))
        assert run["status"] == "passed", run

    with subtest("the worker boots the deployed VM"):
        worker1.wait_until_succeeds("curl -sf http://10.0.0.2:8000/ | grep -q 'hello from the dev cluster'", timeout=600)

    with subtest("the ingress serves it by host and counts the requests"):
        worker1.wait_until_succeeds(
            "curl -sf -H 'Host: hello.prod.hello.apps.test' http://127.0.0.1:8100/ | grep -q 'hello from the dev cluster'",
            timeout=120,
        )
        worker1.succeed("curl -s -o /dev/null -H 'Host: hello.prod.hello.apps.test' http://127.0.0.1:8100/nope")

    with subtest("repohub shows its health, requests and logs"):
        pages = "http://127.0.0.1:8083/dev/hello/hello/-"
        # Polled by hand: on a timeout the error carries what repohub showed.
        text = "sed 's/<[^>]*>/ /g' | tr -s ' \\n' ' '"
        page = ""
        for _ in range(180):
            page = monolith.execute(f"curl -s {pages}/deployments")[1]
            if "pill passing" in page:
                break
            time.sleep(1)
        else:
            now = monolith.execute(
                f"curl -s {pages}/deployments | {text} | grep -o 'Now .\\{{0,800\\}}'"
            )[1]
            service = monolith.execute(
                f"curl -s '{pages}/services/hello?all=true' | {text} | grep -o 'Health check .\\{{0,4000\\}}'"
            )[1]
            raise Exception(f"no passing health check. NOW: {now} SERVICE: {service}")
        # The two ingress requests above, counted by the worker.
        monolith.wait_until_succeeds(
            f"curl -sf {pages}/deployments | grep -Eq '>[1-9][0-9]* req'", timeout=60
        )
        monolith.wait_until_succeeds(
            f"curl -sf {pages}/services/hello | grep -q 'health hello passing'", timeout=120
        )
        for page in ["runs", "cache", "services/hello"]:
            monolith.succeed(f"curl -sf {pages}/{page} > /dev/null")
        monolith.succeed("curl -sf http://127.0.0.1:8083/dev/hello/-/map | grep -q 'hello @ worker-1'")

    with subtest("the console sees both machines and the VM"):
        model = wait_json(
            monolith,
            "curl -sf http://127.0.0.1:8095/api/model",
            lambda m: "worker-1" in json.dumps(m) and "hello" in json.dumps(m),
            "the console model",
            tries=60,
        )
        print(json.dumps(model)[:2000])
  '';
}
