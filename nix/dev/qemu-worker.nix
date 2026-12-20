# A worker in a QEMU VM, started by `nix run .#worker` (platform-local T06).
#
# The VM stands in for a remote server. It has its own /nix/store (a store
# image plus a writable overlay on its disk), reaches the host only over
# QEMU's user network (the host is 10.0.2.2), and runs cloud-hypervisor
# inside itself through nested KVM.
#
# Ports, as seen from the host (guest port in brackets):
#   7102  worker Cap'n Proto API [7100]
#   18102 app ingress [18100]
#   19532 journal gateway [19531]
#   2222  ssh root@localhost -p 2222, password `dev` [22]
#
# Its disk is ~/.local/state/procurator/worker-2.qcow2 (overlay plus deployed
# VMs' disk copies: GBs). QEMU's scratch files go to
# ~/.local/state/procurator/worker-2/, not /tmp.
{
  pkgs,
  nixpkgs,
  packages,
}:
let
  name = "worker-2";

  # Throwaway TLS for the worker's proxy (dev only, world-readable in the store).
  tls = pkgs.runCommand "dev-worker-tls" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir -p $out
    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=*.worker.local" \
      -addext "subjectAltName=DNS:*.worker.local,DNS:worker.local" \
      -keyout $out/server.key -out $out/server.crt 2>/dev/null
  '';

  # The host's cache (`cache` in services/procurator.nix), signed with the
  # throwaway dev key committed in the repo.
  cacheUrl = "http://10.0.2.2:8081/public";
  cachePublicKey = pkgs.lib.removeSuffix "\n" (builtins.readFile ../../cache/cache-public.pem);
  nixosCacheKey = "cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=";

  vm = nixpkgs.lib.nixosSystem {
    system = "x86_64-linux";
    modules = [
      "${nixpkgs}/nixos/modules/virtualisation/qemu-vm.nix"
      ../modules
      (
        { lib, ... }:
        {
          nixpkgs.pkgs = pkgs;
          system.stateVersion = "25.05";
          networking.hostName = name;

          virtualisation = {
            cores = 4;
            memorySize = 4096;
            diskSize = 16384;
            graphics = false;
            # A remote server has its own store: the store image holds this VM's
            # system, and the overlay on the disk takes what the worker substitutes.
            mountHostNixStore = false;
            useNixStoreImage = true;
            writableStore = true;
            writableStoreUseTmpfs = false;
            forwardPorts = [
              {
                from = "host";
                host.port = 7102;
                guest.port = 7100;
              }
              {
                from = "host";
                host.port = 18102;
                guest.port = 18100;
              }
              {
                from = "host";
                host.port = 19532;
                guest.port = 19531;
              }
              {
                from = "host";
                host.port = 2222;
                guest.port = 22;
              }
            ];
          };

          nix.settings = {
            substituters = lib.mkForce [
              cacheUrl
              "https://cache.nixos.org"
            ];
            trusted-public-keys = [
              cachePublicKey
              nixosCacheKey
            ];
            # The host cache is often wiped between runs; a remembered "missing"
            # would hide paths pushed since.
            narinfo-cache-negative-ttl = 0;
          };

          services.procurator = {
            vmm = {
              enable = true;
              externalInterface = "eth0";
              bridgePrefixLength = 24;
            };
            worker = {
              enable = true;
              package = packages.worker;
              settings = {
                worker_id = name;
                master_addr = "10.0.2.2:7001";
                rpc_listen_addr = "0.0.0.0:7100";
                proxy = {
                  jwt_hs256_secret = "dev-worker-proxy-secret";
                  base_domain = "worker.local";
                  tls_cert_path = "${tls}/server.crt";
                  tls_key_path = "${tls}/server.key";
                };
                ingress = {
                  listen_addr = "0.0.0.0:18100";
                  domain = "apps.local";
                  # Calls across workers: the host (worker-1) reaches this ingress
                  # through QEMU's forward on 18102. Dev-only secret, the same as
                  # worker-1's.
                  advertise_addr = "127.0.0.1:18102";
                  peer_secret = "dev-only-peer-secret";
                };
                vmm = {
                  # Why /24: QEMU's user network is 10.0.2.0/24, and the bridge
                  # sits on 10.0.0.0/24.
                  ip_pool_end = "10.0.0.254";
                  ip_netmask = "255.255.255.0";
                  # Disk copies of deployed VMs go to disk, not /run (RAM).
                  runtime_dir = "/var/lib/procurator-worker/run";
                };
              };
            };
          };

          services.journald.gateway.enable = true;

          networking.firewall.allowedTCPPorts = [
            22
            7100
            18100
            19531
          ];

          services.openssh = {
            enable = true;
            settings.PermitRootLogin = "yes";
            settings.PasswordAuthentication = true;
          };
          users.users.root.password = "dev";
          environment.systemPackages = [
            pkgs.curl
            pkgs.cloud-hypervisor
          ];
        }
      )
    ];
  };

  # The VM's run script, with its scratch files outside /tmp (QEMU writes the
  # store image there, GBs, often a small tmpfs).
  wrapper = pkgs.writeShellScriptBin "worker" ''
    state="''${XDG_STATE_HOME:-$HOME/.local/state}/procurator"
    tmp="$state/${name}"
    mkdir -p "$tmp"
    export USE_TMPDIR=1 TMPDIR="$tmp"
    export NIX_DISK_IMAGE="''${NIX_DISK_IMAGE:-$state/${name}.qcow2}"
    exec ${vm.config.system.build.vm}/bin/run-${name}-vm "$@"
  '';
in
wrapper
