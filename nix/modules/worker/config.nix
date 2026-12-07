# The worker's default config (worker/src/config.rs; `vmm`: worker/src/ch/factory.rs).
# No default: `worker_id`, `master_addr`, `proxy.jwt_hs256_secret`. Optional: `ingress`.
{ pkgs, stateDir }:
{
  rpc_listen_addr = "127.0.0.1:7100"; # no auth: loopback or a trusted network
  health_tick_millis = 1000;
  poll_interval_millis = 2000;
  heartbeat_interval_millis = 5000;

  proxy = {
    public_listen_addr = "0.0.0.0:8443";
    tls_cert_path = "${stateDir}/tls/server.crt";
    tls_key_path = "${stateDir}/tls/server.key";
    base_domain = "vm.invalid";
    upstream_request_timeout_millis = 30000;
  };

  vmm = {
    binary_path = "${pkgs.cloud-hypervisor}/bin/cloud-hypervisor";
    state_dir = stateDir;
    runtime_dir = "${stateDir}/run"; # disk copies, over 1 GB per VM: not in /run (RAM)
    # The bridge of vmm.nix.
    bridge_name = "br0";
    bridge_gateway = "10.0.0.1";
    ip_pool_start = "10.0.0.2";
    ip_pool_end = "10.255.255.254";
    ip_netmask = "255.0.0.0";
    guest_log_bytes = 1048576;
    artifact_sources = [ ];
  };
}
