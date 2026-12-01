# Test-only workers in QEMU VMs, for the monolith from `cargo run`
# (dev/procurator.toml). Not part of the product: each VM stands in for a
# remote server.
#
#   nix run .#dev-worker-2
#   nix run .#dev-worker-3      (another terminal)
#
# Which workers exist and their specs (cores, memory, disk): `devWorkers`
# in flake.nix, one line each. Worker-1 is usually the worker on the host
# (dev/worker.json); `dev-worker-1` is its no-root stand-in, never both.
#
# Isolated like a remote server:
#   - Its own /nix/store (a store image plus a writable overlay on its disk),
#     not the host's. Everything a deployment needs is substituted from the
#     monolith's cache (http://10.0.2.2:8081/public), then cache.nixos.org,
#     so a deploy shows up as cache traffic.
#   - It reaches the main machine only over the network: from QEMU's user
#     network the host is 10.0.2.2, so the worker polls the control plane
#     at 10.0.2.2:7001.
#   - No root on the host: the VM bridge, taps and cloud-hypervisor (nested
#     KVM) are all inside the VM.
#
# Worker n (its id is worker-n; dev/control-plane.toml declares it), on
# localhost:
#   19530+n  journal-gatewayd, the console's source (dev/console-qemu.toml)
#   18000+n  the deployed app: port 8000 of the worker's first VM (10.0.0.2)
#   2222+n   ssh root@localhost -p 2222+n, password `dev`
#   18100+n  the worker's app ingress: curl -H 'Host: api.prod.shop.apps.local'
#            localhost:18100+n/health (worker/src/ingress/)
#   7100+n   the worker's Cap'n Proto API (VM logs for repohub,
#            `worker_addrs` in dev/repohub.toml); loopback only, it has no auth
#
# Its disk is ~/.local/state/procurator/dev-worker-n.qcow2 (the store
# overlay and the deployed VMs' root disk copies, GBs: not /tmp, often a
# small tmpfs); delete it to start over. QEMU's scratch files, the
# store image included, go to ~/.local/state/procurator/dev-worker-n/.
{
  pkgs,
  nixpkgs,
}: {
  index,
  # The QEMU machine: what the worker has for itself and the VMs it boots
  # (nested), like a server's size.
  cores,
  memoryMiB,
  # The store overlay plus a root disk copy per deployed VM (sparse).
  diskMiB,
}: let
  n = toString index;
  workerId = "worker-${n}";

  # Throwaway TLS for the worker's proxy (dev only, world-readable in the store).
  tls = pkgs.runCommand "dev-worker-tls" {nativeBuildInputs = [pkgs.openssl];} ''
    mkdir -p $out
    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=*.worker.local" \
      -addext "subjectAltName=DNS:*.worker.local,DNS:worker.local" \
      -keyout $out/server.key -out $out/server.crt 2>/dev/null
  '';

  # The first VM the worker boots. Its pool starts here (worker/src/ch).
  firstVm = "10.0.0.2";

  # The monolith's cache (dev/cache.toml), signed with the throwaway dev
  # key committed in the repo.
  cacheUrl = "http://10.0.2.2:8081/public";
  cachePublicKey = pkgs.lib.removeSuffix "\n" (builtins.readFile ../../cache/cache-public.pem);
  nixosCacheKey = "cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=";

  system = nixpkgs.lib.nixosSystem {
    modules = [
      "${nixpkgs}/nixos/modules/virtualisation/qemu-vm.nix"
      ../modules
      ({lib, ...}: {
        nixpkgs.pkgs = pkgs;
        system.stateVersion = "25.05";
        networking.hostName = "dev-worker-${n}";

        virtualisation = {
          inherit cores;
          memorySize = memoryMiB;
          diskSize = diskMiB;
          graphics = false;
          # Why: a remote server has its own store. The store image holds
          # this VM's own system; the overlay on the disk takes what the
          # worker substitutes (writableStore defaults to the host share,
          # off here, and its default upper layer is RAM).
          mountHostNixStore = false;
          useNixStoreImage = true;
          writableStore = true;
          writableStoreUseTmpfs = false;
          forwardPorts = [
            {
              from = "host";
              host.port = 19530 + index;
              guest.port = 19531;
            }
            {
              from = "host";
              host.port = 18000 + index;
              guest.port = 8000;
            }
            {
              from = "host";
              host.port = 2222 + index;
              guest.port = 22;
            }
            {
              from = "host";
              host.address = "127.0.0.1";
              host.port = 7100 + index;
              guest.port = 8080;
            }
            {
              from = "host";
              host.port = 18100 + index;
              guest.port = 8100;
            }
          ];
        };

        nix.settings = {
          substituters = lib.mkForce [cacheUrl "https://cache.nixos.org"];
          trusted-public-keys = [cachePublicKey nixosCacheKey];
          # Why: the cache is often wiped between local runs; a remembered
          # "missing" would hide paths pushed since.
          narinfo-cache-negative-ttl = 0;
        };

        services.procurator.worker = {
          enable = true;
          inherit workerId;
          masterAddr = "10.0.2.2:7001";
          proxyTlsCertPath = "${tls}/server.crt";
          proxyTlsKeyPath = "${tls}/server.key";
          proxyJwtHs256Secret = "dev-worker-proxy-secret";
          proxyBaseDomain = "worker.local";
          ingress = {
            listenAddr = "0.0.0.0:8100";
            domain = "apps.local";
          };
          # Why on disk: the worker copies each VM's root disk here, and
          # the default (/run) is RAM.
          vmRuntimeDir = "/var/lib/procurator-worker/run";
          # Why /24: QEMU's user network is 10.0.2.0/24.
          bridgeGateway = "10.0.0.1";
          ipPoolStart = firstVm;
          ipPoolEnd = "10.0.0.254";
          ipNetmask = "255.255.255.0";
        };

        services.procurator.vmm = {
          enable = true;
          externalInterface = "eth0";
          bridgePrefixLength = 24;
        };

        services.procurator.journalGateway = {
          enable = true;
          openFirewall = true;
        };

        # localhost:18000+n → the first VM's app.
        # 8080: the worker's API (7100+n); 8100: its app ingress (18100+n).
        networking.firewall.allowedTCPPorts = [8000 8080 8100];
        systemd.services.dev-worker-forward = {
          wantedBy = ["multi-user.target"];
          after = ["network.target"];
          serviceConfig = {
            ExecStart = "${pkgs.socat}/bin/socat TCP-LISTEN:8000,fork,reuseaddr TCP:${firstVm}:8000";
            Restart = "always";
          };
        };

        services.openssh = {
          enable = true;
          settings.PermitRootLogin = "yes";
          settings.PasswordAuthentication = true;
        };
        users.users.root.password = "dev";
        environment.systemPackages = [pkgs.curl pkgs.cloud-hypervisor];
      })
    ];
  };
in
  pkgs.writeShellScriptBin "procurator-dev-worker-${n}" ''
    state="''${XDG_STATE_HOME:-$HOME/.local/state}/procurator"
    # Why not /tmp: QEMU's run script writes the VM's store image (GBs,
    # rebuilt each boot) to $TMPDIR, often a small tmpfs.
    tmp="$state/dev-worker-${n}"
    mkdir -p "$tmp"
    export USE_TMPDIR=1 TMPDIR="$tmp"
    export NIX_DISK_IMAGE="''${NIX_DISK_IMAGE:-$state/dev-worker-${n}.qcow2}"
    exec ${system.config.system.build.vm}/bin/run-dev-worker-${n}-vm "$@"
  ''
