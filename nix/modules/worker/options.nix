# The worker's options and the files built from them: the TOML config and
# the launcher. Plain module (no NixOS options read), so the dev launcher
# (`nix run .#worker-1`) evaluates it with lib.evalModules and gets the same
# config and launcher as the NixOS unit (service.nix).
#
# `settings` mirrors worker/src/config.rs (and `vmm`: worker/src/ch/factory.rs)
# key for key: what is set here is what the worker reads. Keys the module
# doesn't declare can still be set (freeform).
{
  config,
  lib,
  pkgs,
  procuratorPackages,
  ...
}:
let
  inherit (lib) mkOption mkEnableOption types;
  cfg = config.services.procurator.worker;
  toml = pkgs.formats.toml { };

  # Declares one typed setting with its default.
  setting =
    type: default: description:
    mkOption { inherit type default description; };
  required =
    type: description: example:
    mkOption { inherit type description example; };
  section =
    description: options:
    mkOption {
      inherit description;
      default = { };
      type = types.submodule {
        freeformType = toml.type;
        inherit options;
      };
    };
in
{
  options.services.procurator.worker = {
    enable = mkEnableOption "the Procurator worker";

    package = mkOption {
      type = types.package;
      default = procuratorPackages.worker;
      defaultText = lib.literalExpression "procuratorPackages.worker";
      description = "The worker package.";
    };

    devTls = mkOption {
      type = types.bool;
      default = false;
      description = ''
        Create a self-signed certificate for the VM proxy at
        `settings.proxy.tls_cert_path`/`tls_key_path` when none exists.
        For testing only.
      '';
    };

    settings = mkOption {
      description = "The worker's TOML config (worker/src/config.rs).";
      default = { };
      type = types.submodule {
        freeformType = toml.type;
        options = {
          worker_id = required types.nonEmptyStr "This worker's id. Must be in the control plane's `workers` inventory, or its polls get empty assignments." "worker-1";
          master_addr = required types.nonEmptyStr "The control plane's address (host:port): the worker polls it for assignments and pushes heartbeats to it." "10.0.0.10:7001";
          rpc_listen_addr = setting types.str "127.0.0.1:7100" "Where the worker's Cap'n Proto RPC listens. It has no auth: keep it on loopback or a trusted network.";
          health_tick_millis = setting types.ints.positive 1000 "Interval between VM health ticks.";
          poll_interval_millis = setting types.ints.positive 2000 "Interval between assignment polls.";
          heartbeat_interval_millis = setting types.ints.positive 5000 "Interval between heartbeats.";

          ingress = mkOption {
            description = "The app ingress (worker/src/ingress/): routes requests by Host to the VMs' services and counts them. Null: none.";
            default = null;
            type = types.nullOr (
              types.submodule {
                options = {
                  listen_addr = required types.str "Where the ingress listens (plain HTTP)." "0.0.0.0:18100";
                  domain = required types.str "Hosts end in it: `<route host>.<domain>` reaches a VM's routed port." "apps.local";
                };
              }
            );
          };

          proxy = section "The VM proxy: HTTPS, `<vm-id>.<base_domain>`, HS256 JWT per VM." {
            public_listen_addr = setting types.str "0.0.0.0:8443" "Where the proxy listens.";
            tls_cert_path = setting types.str "${cfg.settings.vmm.state_dir}/tls/server.crt" "TLS certificate (PEM).";
            tls_key_path = setting types.str "${cfg.settings.vmm.state_dir}/tls/server.key" "TLS private key (PEM).";
            base_domain = setting types.str "vm.invalid" "Hosts are `<vm-id>.<base_domain>`; the certificate must cover `*.<base_domain>`.";
            jwt_hs256_secret = setting types.str "change-me" "HS256 secret for the proxy's tokens. It ends up in the Nix store.";
            upstream_request_timeout_millis = setting types.ints.positive 30000 "Timeout of a proxied request.";
          };

          vmm = section "cloud-hypervisor and VM networking (worker/src/ch/factory.rs)." {
            binary_path = setting types.str "${pkgs.cloud-hypervisor}/bin/cloud-hypervisor" "The cloud-hypervisor binary.";
            state_dir = setting types.str "/var/lib/procurator-worker" "Persistent state: the VM database, TLS files.";
            runtime_dir = setting types.str "${cfg.settings.vmm.state_dir}/run" "Per-VM sockets and disk copies (over 1 GB each): on disk, not /run (RAM).";
            bridge_name = setting types.str "br0" "The bridge the VMs' TAPs join (services.procurator.vmm.bridgeName).";
            bridge_gateway = setting types.str "10.0.0.1" "The bridge's IP, the VMs' gateway (services.procurator.vmm.bridgeAddress).";
            ip_pool_start = setting types.str "10.0.0.2" "First VM IP, inside the bridge subnet.";
            ip_pool_end = setting types.str "10.255.255.254" "Last VM IP.";
            ip_netmask = setting types.str "255.0.0.0" "The bridge subnet's mask (services.procurator.vmm.bridgePrefixLength).";
            guest_log_bytes = setting types.ints.positive 1048576 "How much of each VM's journal the worker keeps (Worker.readLogs).";
          };
        };
      };
    };

    configFile = mkOption {
      type = types.package;
      readOnly = true;
      description = "The rendered TOML config.";
    };

    launcher = mkOption {
      type = types.package;
      readOnly = true;
      description = "Creates the worker's directories (and the dev certificate), then runs the worker on `configFile`. ExecStart of the NixOS unit and of `nix run .#worker-1`.";
    };
  };

  config.services.procurator.worker = {
    configFile = toml.generate "procurator-worker.toml" (
      lib.filterAttrsRecursive (_: value: value != null) cfg.settings
    );
    launcher = import ./launcher.nix { inherit pkgs cfg; };
  };
}
