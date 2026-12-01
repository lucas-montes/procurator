{pkgs}:
# ── Defaults ─────────────────────────────────────────────────────────────────
# These mirror the field names and defaults from the Rust structs:
#   worker/src/config.rs  → Config<F>
#   worker/src/ch/factory.rs → ch::factory::Config
#
# When a Rust field is added, renamed, or removed, update this file first.
# Both apps.nix (dev wrapper) and service.nix (NixOS module) consume mkWorkerConfig,
# so a single change here keeps all callers in sync.
let
  defaults = {
    # worker/src/config.rs
    listenAddr = "0.0.0.0:8080";
    masterAddr = "0.0.0.0:8081";
    healthTickMillis = 1000;
    # Single dev worker identity; NixOS deployments override per host.
    # service.nix gains a proper option in plan T07.
    workerId = "worker-1";
    pollIntervalMillis = 2000;
    heartbeatIntervalMillis = 5000;
    proxy = {
      # The proxy forwards to port 4096 in the VM, where the example image
      # runs opencode (examples/python-workload/vm.nix); the worker
      # hard-codes 4096, so it is not exposed as a runtime knob.
      publicListenAddr = "0.0.0.0:8443";
      tlsCertPath = "/var/lib/procurator-worker/tls/server.crt";
      tlsKeyPath = "/var/lib/procurator-worker/tls/server.key";
      baseDomain = "vm.invalid";
      jwtHs256Secret = "change-me";
      upstreamRequestTimeoutMillis = 30000;
    };

    # worker/src/ch/factory.rs
    vmm = {
      binaryPath = "${pkgs.cloud-hypervisor}/bin/cloud-hypervisor";
      runtimeDir = "/run/procurator-worker";
      stateDir = "/var/lib/procurator-worker";
      bridgeName = "br0";
      # Gateway pushed into every guest via the `procurator.gw=` cmdline token
      # (parsed in stage 2 by the in-image `procurator-netcfg` systemd unit).
      # Must match the IP actually assigned to the bridge on the host
      # (nix/modules/worker/vmm.nix: bridgeAddress).
      bridgeGateway = "10.0.0.1";
      ipPoolStart = "10.0.0.2";
      ipPoolEnd = "10.255.255.254";
      ipNetmask = "255.0.0.0";
      # How much of each VM's journal the worker keeps for its logs
      # (worker/src/guest/), in bytes.
      guestLogBytes = 1048576;
    };
  };

  # Builds the JSON attrset the Rust worker binary deserialises on startup.
  # Callers pass only the keys they want to override; the rest come from defaults.
  mkWorkerConfig = {
    listenAddr ? defaults.listenAddr,
    masterAddr ? defaults.masterAddr,
    healthTickMillis ? defaults.healthTickMillis,
    workerId ? defaults.workerId,
    pollIntervalMillis ? defaults.pollIntervalMillis,
    heartbeatIntervalMillis ? defaults.heartbeatIntervalMillis,
    proxy ? {},
    vmm ? {},
    # { listenAddr, domain } or null: the app ingress (worker/src/ingress/).
    ingress ? null,
  }: let
    resolvedProxy = defaults.proxy // proxy;
    resolvedVmm = defaults.vmm // vmm;
  in
  (if ingress == null then {} else {
    ingress = { listen_addr = ingress.listenAddr; inherit (ingress) domain; };
  })
  // {
    rpc_listen_addr = listenAddr;
    master_addr = masterAddr;
    health_tick_millis = healthTickMillis;
    worker_id = workerId;
    poll_interval_millis = pollIntervalMillis;
    heartbeat_interval_millis = heartbeatIntervalMillis;
    proxy = {
      public_listen_addr = resolvedProxy.publicListenAddr;
      tls_cert_path = resolvedProxy.tlsCertPath;
      tls_key_path = resolvedProxy.tlsKeyPath;
      base_domain = resolvedProxy.baseDomain;
      jwt_hs256_secret = resolvedProxy.jwtHs256Secret;
      upstream_request_timeout_millis = resolvedProxy.upstreamRequestTimeoutMillis;
    };
    vmm = {
      binary_path = resolvedVmm.binaryPath;
      runtime_dir = resolvedVmm.runtimeDir;
      state_dir = resolvedVmm.stateDir;
      bridge_name = resolvedVmm.bridgeName;
      bridge_gateway = resolvedVmm.bridgeGateway;
      ip_pool_start = resolvedVmm.ipPoolStart;
      ip_pool_end = resolvedVmm.ipPoolEnd;
      ip_netmask = resolvedVmm.ipNetmask;
      guest_log_bytes = resolvedVmm.guestLogBytes;
    };
  };
in {
  inherit defaults mkWorkerConfig;
}
