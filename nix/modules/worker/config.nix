# The worker's default config (worker/src/config.rs; `vmm`: worker/src/ch/factory.rs).
# No default: `worker_id`, `master_addr`, `proxy.jwt_hs256_secret`. Optional: `ingress`
# (`listen_addr`, `domain`; for calls across workers `advertise_addr`, where other
# workers reach it, and `peer_secret`, the same on every worker of the cluster),
# `secrets_file` (a TOML table of `name = "value"`, the secrets services get).
{ pkgs, stateDir }:
{
  rpc_listen_addr = "127.0.0.1:7100"; # no auth: loopback or a trusted network
  health_tick_millis = 1000;
  heartbeat_interval_millis = 5000;

  # Sampled every collect interval and kept (oldest dropped first) until the
  # control plane pulls `metrics(since)`; app /metrics pages at most every
  # app_scrape interval. 4 MiB is about an hour of a few VMs.
  metrics = {
    collect_interval_millis = 15000;
    app_scrape_interval_millis = 30000;
    buffer_bytes = 4194304;
  };

  # The prober of each service's declared health endpoint: failing after
  # `retries` failed checks in a row.
  health = {
    interval_millis = 10000;
    timeout_millis = 2000;
    retries = 3;
  };

  proxy = {
    public_listen_addr = "0.0.0.0:8443";
    tls_cert_path = "${stateDir}/tls/server.crt";
    tls_key_path = "${stateDir}/tls/server.key";
    base_domain = "vm.invalid";
    upstream_request_timeout_millis = 30000;
  };

  vmm = {
    binary_path = "${pkgs.cloud-hypervisor}/bin/cloud-hypervisor";
    # Serves /nix/store to each VM, read-only (virtiofs tag `store`).
    virtiofsd_path = "${pkgs.virtiofsd}/bin/virtiofsd";
    state_dir = stateDir;
    runtime_dir = "${stateDir}/run"; # per-VM sockets and serial logs
    # The bridge of vmm.nix.
    bridge_name = "br0";
    bridge_gateway = "10.0.0.1";
    ip_pool_start = "10.0.0.2";
    ip_pool_end = "10.255.255.254";
    ip_netmask = "255.0.0.0";
    guest_log_bytes = 1048576;
    # Request spans each service keeps for traces (context/specs/request-spans.md).
    guest_spans_kept = 256;
    # How far a VM may grow live (resizeVm); beyond it, a resize replaces the VM.
    hotplug_cpus = 8;
    hotplug_memory_mib = 16384;
  };
}
