# End-to-end test of the CI loop on one NixOS VM: the git server (post-receive
# hook), the CI service and the binary cache, with real Nix builds.
#
# Phases:
#   1. A push with a failing check, an import-from-derivation check and a
#      passing one ends `failed`. The passing check is built and pushed to the
#      cache. The IFD check is refused. The flake's nixConfig changes nothing.
#   2. A fixed push ends `passed`; the unchanged check is `cached`.
#   3. The same commit on another branch is `passed` and builds nothing.
#
# Run (needs KVM):
#   nix build .#checks.x86_64-linux.nixos-ci-e2e
{ pkgs }:
let
  # sha256 of the tokens the test writes (see the testScript).
  adminSha = "a885dfa3a4e2b14cbf6ee5a3bd1f0e8bc3ef11c8f30f9159f63bad6d9dc6eeca";
  hookSha = "a480949ad376439ff4dc5ccd055bf32a4cd1baceceda3c98ab7d9b16ac1cb8bd";

  # Test-only signing keys for the two caches (world-readable in the store).
  # Why: `nix key` needs no store, so it runs inside the sandbox.
  keys = pkgs.runCommand "ci-e2e-cache-keys" { nativeBuildInputs = [ pkgs.nix ]; } ''
    export HOME=$TMPDIR
    mkdir -p $out
    nix --extra-experimental-features nix-command key generate-secret --key-name private-lucas > $out/private.secret
    nix --extra-experimental-features nix-command key convert-secret-to-public < $out/private.secret > $out/private.public
    nix --extra-experimental-features nix-command key generate-secret --key-name public > $out/public.secret
    nix --extra-experimental-features nix-command key convert-secret-to-public < $out/public.secret > $out/public.public
  '';
in
pkgs.testers.runNixOSTest {
  name = "ci-e2e";

  nodes.server = { lib, ... }: {
    imports = [ ../modules ];

    virtualisation = {
      cores = 2;
      memorySize = 4096;
      diskSize = 8192;
    };

    # The test itself pushes with git and inspects the repo.
    environment.systemPackages = [ pkgs.git ];

    services.procurator.gitServer = {
      enable = true;
      ciTokenFile = "/run/secrets/ci-hook-token";
    };

    services.procurator.ci = {
      enable = true;
      hookTokenSha256 = hookSha;
      cache = {
        url = "http://127.0.0.1:8081";
        netrcFile = "/run/secrets/ci-netrc";
        readCaches = [ "private-lucas" ];
        trustedPublicKeys = [
          (lib.removeSuffix "\n" (builtins.readFile "${keys}/private.public"))
          (lib.removeSuffix "\n" (builtins.readFile "${keys}/public.public"))
        ];
      };
    };

    services.procurator.cache = {
      enable = true;
      adminTokenSha256 = adminSha;
      caches = {
        public = {
          visibility = "public";
          signKeyFile = "${keys}/public.secret";
        };
        private-lucas = {
          visibility = "private";
          signKeyFile = "${keys}/private.secret";
        };
      };
    };

    # The daemon reads private caches with the same token as the CI.
    nix.settings.netrc-file = "/run/secrets/ci-netrc";
  };

  testScript = ''
    import json
    import time

    REPO = "/var/lib/git-server/lucas/dummy.git"
    WORK = "/root/work"

    # The flake the CI evaluates. Its nixConfig asks to turn the sandbox off;
    # the CI must not accept that from an untrusted flake.
    FLAKE_BROKEN = """
    {
      nixConfig.sandbox = false;
      outputs = { self }: {
        checks.x86_64-linux = {
          pass = derivation {
            name = "pass"; system = "x86_64-linux"; builder = "/bin/sh";
            args = [ "-c" "echo ok > $out" ];
          };
          fail = derivation {
            name = "fail"; system = "x86_64-linux"; builder = "/bin/sh";
            args = [ "-c" "echo broken >&2; exit 1" ];
          };
          ifd = derivation {
            name = "ifd"; system = "x86_64-linux"; builder = "/bin/sh";
            args = [ "-c" ("echo " + toString (import (derivation {
              name = "gen"; system = "x86_64-linux"; builder = "/bin/sh";
              args = [ "-c" "echo 1 > $out" ];
            })) + " > $out") ];
          };
        };
      };
    }
    """

    FLAKE_FIXED = """
    {
      nixConfig.sandbox = false;
      outputs = { self }: {
        checks.x86_64-linux.pass = derivation {
          name = "pass"; system = "x86_64-linux"; builder = "/bin/sh";
          args = [ "-c" "echo ok > $out" ];
        };
      };
    }
    """

    def commit(flake, message):
        server.succeed(f"mkdir -p {WORK} && cd {WORK} && (test -d .git || git init -q -b main)")
        server.succeed("cat > " + WORK + "/flake.nix <<'FLAKE_EOF'\n" + flake + "\nFLAKE_EOF")
        server.succeed(
            f"cd {WORK} && git add -A && git -c user.name=t -c user.email=t@example.org "
            f"commit -qm '{message}'"
        )

    def push(branch):
        server.succeed(f"cd {WORK} && git push -q {REPO} HEAD:refs/heads/{branch}")

    def finished_run(after):
        # Why: the hook answers as soon as the run is queued; wait for it to end.
        for _ in range(900):
            body = server.succeed("curl -sf http://127.0.0.1:8082/api/repos/lucas/dummy/runs")
            runs = [
                r for r in json.loads(body)["runs"]
                if r["id"] > after and r["status"] not in ("queued", "running")
            ]
            if runs:
                return runs[0]
            time.sleep(2)
        raise Exception("the run did not finish")

    def checks(run_id):
        body = server.succeed(f"curl -sf http://127.0.0.1:8082/api/runs/{run_id}/checks")
        return {c["attr"]: c["status"] for c in json.loads(body)["checks"]}

    start_all()
    server.wait_for_unit("procurator-cache.service")
    server.wait_for_unit("procurator-ci.service")
    server.wait_for_open_port(8081)
    server.wait_for_open_port(8082)

    # Secrets the test provides: the hook's token and the CI's cache token.
    server.succeed("mkdir -p /run/secrets && printf %s hook-e2e-token > /run/secrets/ci-hook-token")
    minted = server.succeed(
        "curl -sSf -X POST http://127.0.0.1:8081/_api/v1/tokens "
        "-H 'Authorization: Bearer admin-e2e-token' -H 'Content-Type: application/json' "
        "-d '{\"name\":\"ci\",\"grants\":["
        "{\"cache\":\"public\",\"permission\":\"write\"},"
        "{\"cache\":\"private-lucas\",\"permission\":\"write\"}]}'"
    )
    token = json.loads(minted)["token"]
    server.succeed(
        "printf 'machine 127.0.0.1 password %s\\n' " + token + " > /run/secrets/ci-netrc"
        " && chown procurator-ci /run/secrets/ci-netrc && chmod 600 /run/secrets/ci-netrc"
    )

    # The repo, owned by root, readable by the CI through the git group.
    server.succeed(
        f"mkdir -p /var/lib/git-server/lucas && git init -q --bare {REPO} && "
        f"git -C {REPO} config core.hooksPath /var/lib/git-server/hooks && "
        f"chgrp -R git {REPO} && chmod -R g+rwX {REPO}"
    )

    # Phase 1: a broken flake.
    commit(FLAKE_BROKEN, "broken")
    push("main")
    run1 = finished_run(0)
    if run1["status"] != "failed":
        print(server.succeed(f"curl -s http://127.0.0.1:8082/api/runs/{run1['id']}/log"))
        print(server.succeed("journalctl -u procurator-ci --no-pager | tail -80"))
    assert run1["status"] == "failed", run1
    states1 = checks(run1["id"])
    assert states1["checks.x86_64-linux.pass"] == "passed", states1
    assert states1["checks.x86_64-linux.fail"] == "failed", states1
    assert states1["checks.x86_64-linux.ifd"] == "failed", states1
    log1 = server.succeed(f"curl -sf http://127.0.0.1:8082/api/runs/{run1['id']}/log")
    assert "pushed" in log1, log1
    assert server.succeed("nix config show sandbox").strip() == "true", "nixConfig changed the sandbox"

    # Phase 2: the fixed flake. The passing check is already in the cache.
    commit(FLAKE_FIXED, "fixed")
    push("main")
    run2 = finished_run(run1["id"])
    assert run2["status"] == "passed", run2
    assert checks(run2["id"]) == {"checks.x86_64-linux.pass": "cached"}, checks(run2["id"])

    # Phase 3: the same commit on another branch builds nothing.
    push("again")
    run3 = finished_run(run2["id"])
    assert run3["status"] == "passed", run3
    assert checks(run3["id"]) == {"checks.x86_64-linux.pass": "cached"}, checks(run3["id"])
  '';
}
