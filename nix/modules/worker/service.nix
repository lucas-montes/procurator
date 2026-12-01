{
  config,
  lib,
  pkgs,
  ...
}:
with lib; let
  cfg = config.services.procurator.worker;
  clusterCfg = config.cluster.vms or {};
  workerLib = import ../../lib/worker.nix { inherit pkgs; };
  inherit (workerLib) defaults mkWorkerConfig;

  # Derive short names for systemd RuntimeDirectory/StateDirectory from
  # the configured absolute paths so we can keep systemd-managed names in
  # sync with the module options. We prefer the top-level directory name
  # under /run and /var/lib respectively.
  runtimeDirName =
    let parts = splitString "/" cfg.vmRuntimeDir; in
    # parts = ["" "run" "procurator-worker" "vms" ...]
    builtins.elemAt parts 2;

  stateDirName = builtins.baseNameOf cfg.vmStateDir;

  # Derive master address from cluster config if using cluster-based setup
  derivedMasterAddr =
    if cfg.master != null
    then clusterCfg.${cfg.master}.deployment.addr
    else cfg.masterAddr;

  configFile = pkgs.writeText "procurator-worker-config.json" (builtins.toJSON
    (mkWorkerConfig {
      listenAddr       = cfg.listenAddr;
      masterAddr       = derivedMasterAddr;
      healthTickMillis = cfg.healthTickMillis;
      workerId         = cfg.workerId;
      pollIntervalMillis = cfg.pollIntervalMillis;
      heartbeatIntervalMillis = cfg.heartbeatIntervalMillis;
      ingress = cfg.ingress;
      proxy = {
        publicListenAddr = cfg.proxyPublicListenAddr;
        tlsCertPath = cfg.proxyTlsCertPath;
        tlsKeyPath = cfg.proxyTlsKeyPath;
        baseDomain = cfg.proxyBaseDomain;
        jwtHs256Secret = cfg.proxyJwtHs256Secret;
        upstreamRequestTimeoutMillis = cfg.proxyUpstreamRequestTimeoutMillis;
      };
      vmm = {
        binaryPath    = cfg.cloudHypervisorBinaryPath;
        runtimeDir    = cfg.vmRuntimeDir;
        stateDir      = cfg.vmStateDir;
        bridgeName    = cfg.bridgeName;
        bridgeGateway = cfg.bridgeGateway;
        ipPoolStart   = cfg.ipPoolStart;
        ipPoolEnd     = cfg.ipPoolEnd;
        ipNetmask     = cfg.ipNetmask;
        guestLogBytes = cfg.guestLogBytes;
      };
    }));
in {
  options.services.procurator.worker = {
    enable = mkEnableOption "Procurator worker service";

    package = mkOption {
      type = types.package;
      default = pkgs.worker;
      defaultText = literalExpression "pkgs.worker";
      description = "The worker package to use.";
    };

    listenAddr = mkOption {
      type = types.str;
      default = defaults.listenAddr;
      example = "0.0.0.0:8080";
      description = "Address and port for the worker to bind to.";
    };

    healthTickMillis = mkOption {
      type = types.ints.positive;
      default = defaults.healthTickMillis;
      example = 5000;
      description = "Interval in milliseconds between worker health ticks.";
    };

    proxyPublicListenAddr = mkOption {
      type = types.str;
      default = defaults.proxy.publicListenAddr;
      example = "0.0.0.0:8443";
      description = "Public HTTPS address and port for the worker VM proxy listener.";
    };

    proxyTlsCertPath = mkOption {
      type = types.str;
      default = defaults.proxy.tlsCertPath;
      example = "/var/lib/procurator-worker/tls/server.crt";
      description = "Absolute path to the TLS certificate PEM file for the proxy listener.";
    };

    proxyTlsKeyPath = mkOption {
      type = types.str;
      default = defaults.proxy.tlsKeyPath;
      example = "/var/lib/procurator-worker/tls/server.key";
      description = "Absolute path to the TLS private key PEM file for the proxy listener.";
    };

    proxyJwtHs256Secret = mkOption {
      type = types.str;
      default = defaults.proxy.jwtHs256Secret;
      example = "super-secret";
      description = "Shared HS256 secret used to validate incoming proxy JWT bearer tokens.";
    };

    proxyUpstreamRequestTimeoutMillis = mkOption {
      type = types.ints.positive;
      default = defaults.proxy.upstreamRequestTimeoutMillis;
      example = 30000;
      description = "Upstream request timeout for proxy requests in milliseconds.";
    };

    proxyBaseDomain = mkOption {
      type = types.str;
      default = defaults.proxy.baseDomain;
      example = "vm.procurator.example";
      description = ''
        Base domain for subdomain-based VM proxy routing. The proxy extracts
        the VM id from Host headers like `<vm-id>.<base_domain>` and forwards
        requests to the matching VM upstream. Requires a wildcard TLS cert
        covering `*.<base_domain>`.
      '';
    };

    master = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "control-plane-1";
      description = ''
        VM name from cluster.vms to use as the master control plane.
        Its deployment.addr will be used automatically.
        Takes precedence over masterAddr if both are set.
      '';
    };

    masterAddr = mkOption {
      type = types.str;
      default = "";
      example = "192.168.1.10:8080";
      description = ''
        Direct address and port of the control plane master.
        Only used if master is null.
      '';
    };

    workerId = mkOption {
      type = types.str;
      default = "";
      example = "worker-1";
      description = ''
        This worker's id. Must match a worker declared in the control
        plane inventory (services.procurator.control-plane `workers`),
        otherwise its heartbeats are ignored and its polls return empty
        assignments. Usually the VM name from cluster.vms.
      '';
    };

    pollIntervalMillis = mkOption {
      type = types.ints.positive;
      default = defaults.pollIntervalMillis;
      example = 2000;
      description = "Interval in milliseconds between assignment polls.";
    };

    heartbeatIntervalMillis = mkOption {
      type = types.ints.positive;
      default = defaults.heartbeatIntervalMillis;
      example = 5000;
      description = "Interval in milliseconds between heartbeat pushes.";
    };

    user = mkOption {
      type = types.str;
      default = "procurator-worker";
      description = "User account under which the worker runs.";
    };

    group = mkOption {
      type = types.str;
      default = "procurator-worker";
      description = "Group under which the worker runs.";
    };

    vmRuntimeDir = mkOption {
      type = types.str;
      # Keep the runtime directory as the systemd RuntimeDirectory root.
      # Per-VM subdirs are created by the worker underneath this path.
      default = defaults.vmm.runtimeDir;
      example = "/run/procurator-worker";
      description = "Base directory for per-VM ephemeral runtime artifacts (sockets, writable disks, logs).";
    };

    vmStateDir = mkOption {
      type = types.str;
      default = defaults.vmm.stateDir;
      example = "/var/lib/procurator-worker";
      description = "Directory for persistent state (images cache, logs that survive reboots).";
    };

    cloudHypervisorBinaryPath = mkOption {
      type = types.str;
      default = "${pkgs.cloud-hypervisor}/bin/cloud-hypervisor";
      defaultText = literalExpression "\"${pkgs.cloud-hypervisor}/bin/cloud-hypervisor\"";
      description = "Absolute path to the cloud-hypervisor binary used by the worker.";
    };

    bridgeName = mkOption {
      type = types.str;
      default = defaults.vmm.bridgeName;
      example = "br0";
      description = "Bridge name used for VM TAP attachment.";
    };

    bridgeGateway = mkOption {
      type = types.str;
      default = defaults.vmm.bridgeGateway;
      example = "10.0.0.1";
      description = ''
        IP address of the host bridge. Pushed into every guest as the default
        gateway via the `procurator.gw=` cmdline token (parsed in stage 2 by
        the `procurator-netcfg` systemd unit inside the image). Must match
        the IP actually assigned to `bridgeName` on the host (see
        services.procurator.vmm.bridgeAddress).
      '';
    };

    ipPoolStart = mkOption {
      type = types.str;
      default = defaults.vmm.ipPoolStart;
      example = "10.0.0.2";
      description = "First IP the worker will assign to a VM. Must be inside the bridge subnet.";
    };

    ipPoolEnd = mkOption {
      type = types.str;
      default = defaults.vmm.ipPoolEnd;
      example = "10.255.255.254";
      description = "Last IP in the pool. 10.0.0.2-10.255.255.254 gives ~16 million addresses.";
    };

    ipNetmask = mkOption {
      type = types.str;
      default = defaults.vmm.ipNetmask;
      example = "255.0.0.0";
      description = "Subnet mask corresponding to the bridge prefix. Must match vmm.bridgePrefixLength.";
    };

    ingress = mkOption {
      type = types.nullOr (types.submodule {
        options = {
          listenAddr = mkOption {
            type = types.str;
            example = "0.0.0.0:80";
            description = "Where the app ingress listens (plain HTTP; terminate TLS in front).";
          };
          domain = mkOption {
            type = types.str;
            example = "apps.example.org";
            description = "Hosts end in it: <service>.<environment>.<system>.<domain> reaches a deployed service's `http` port.";
          };
        };
      });
      default = null;
      description = "The app ingress (worker/src/ingress/): routes requests by Host to the VMs' services and counts them. Null: none.";
    };

    guestLogBytes = mkOption {
      type = types.ints.positive;
      default = defaults.vmm.guestLogBytes;
      description = "How much of each VM's journal the worker keeps, in bytes: the newest part, served as the VM's logs (Worker.readLogs).";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = (cfg.master != null) || (cfg.masterAddr != "");
        message = ''
          services.procurator.worker: you must set either `master` or `masterAddr`.
          - Use `master` to reference a VM from `cluster.vms`.
          - Use `masterAddr` for a direct control-plane address.
        '';
      }
      {
        assertion = cfg.workerId != "";
        message = ''
          services.procurator.worker: you must set `workerId`.
          It must match a worker declared in the control plane inventory.
        '';
      }
      {
        assertion = (cfg.master == null) || (builtins.hasAttr cfg.master clusterCfg);
        message = "services.procurator.worker: `master` is set but not found in `cluster.vms`.";
      }
      {
        # Why: the HS256 proxy secret ships in the world-readable config file
        # under /nix/store; binding the proxy non-loopback with the default
        # secret would let anyone mint fake VM proxy tokens.
        # Parse host:port separately (builtins.match rejects escaped dots).
        assertion =
          let
            host =
              let m = builtins.match "(.*):([0-9]+)" cfg.proxyPublicListenAddr;
              in if m == null then null else builtins.head m;
          in
          (host != null && (hasPrefix "127." host || host == "::1" || host == "[::1]"))
          || cfg.proxyJwtHs256Secret != defaults.proxy.jwtHs256Secret;
        message = ''
          services.procurator.worker: proxyPublicListenAddr (${cfg.proxyPublicListenAddr})
          is publicly exposed and proxyJwtHs256Secret is still the default.
          Set a strong HS256 secret, or bind the proxy listener to loopback for testing.
        '';
      }
    ];

    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      description = "Procurator worker daemon user";
      createHome = false;
      shell = pkgs.runtimeShell;
      # kvm       → /dev/kvm access for hardware-accelerated virtualisation
      # netdev    → /dev/net/tun access for TAP device creation (ioctl TUNSETIFF)
      # The "network" group is not a standard NixOS group; replaced by real device groups.
      extraGroups = [ "kvm" "netdev" ];
    };

    users.groups.${cfg.group} = {};
    # Why: not a NixOS default group; /dev/net/tun is given to it (vmm.nix).
    users.groups.netdev = {};

    # Why: ReadWritePaths must exist when the unit's namespace is set up,
    # before ExecStartPre; RuntimeDirectory/StateDirectory only cover the
    # top-level directories, not a vmRuntimeDir elsewhere (e.g. on disk).
    systemd.tmpfiles.rules = [
      "d ${cfg.vmRuntimeDir} 0750 ${cfg.user} ${cfg.group} -"
      "d ${cfg.vmStateDir} 0750 ${cfg.user} ${cfg.group} -"
    ];

    systemd.services.procurator-worker = {
      description = "Procurator Worker Node";
      wantedBy = ["multi-user.target"];
      after = ["network.target"];
      # nix-store: the worker substitutes the boot files a deploy names
      # (worker/src/ch/factory.rs, substitute).
      path = [config.nix.package];

      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;

        # ── Supplementary groups ──────────────────────────────────────
        # Needed so the service (and child processes like cloud-hypervisor)
        # can open /dev/kvm and /dev/net/tun without root.
        SupplementaryGroups = [ "kvm" "netdev" ];

        ExecStart = "${cfg.package}/bin/worker ${configFile}";
        Restart = "on-failure";
        RestartSec = "10s";

        # Ensure runtime and state directories exist and are owned by the
        # configured service user. This is a safety-net for systems without
        # tmpfiles.d/systemd RuntimeDirectory in use (e.g. during manual
        # testing). ExecStartPre runs before the main process is started.
        ExecStartPre = [
          "${pkgs.coreutils}/bin/mkdir -p ${cfg.vmRuntimeDir}"
          "${pkgs.coreutils}/bin/mkdir -p ${cfg.vmStateDir}"
          "${pkgs.coreutils}/bin/chown -R ${cfg.user}:${cfg.group} ${cfg.vmRuntimeDir}"
          "${pkgs.coreutils}/bin/chown -R ${cfg.user}:${cfg.group} ${cfg.vmStateDir}"
        ];

        # ── Capabilities ──────────────────────────────────────────────
        # CAP_NET_ADMIN — create/delete TAP devices, attach to bridges,
        #                 set link up/down via netlink.
        # CAP_NET_RAW   — needed by CH for raw packet I/O on virtio-net.
        #
        # Ambient caps are inherited by child processes (cloud-hypervisor)
        # even with NoNewPrivileges=true. This is the correct mechanism:
        # ambient caps survive fork+exec without requiring setuid or
        # file capabilities.
        AmbientCapabilities = [ "CAP_NET_ADMIN" "CAP_NET_RAW" ];
        CapabilityBoundingSet = [ "CAP_NET_ADMIN" "CAP_NET_RAW" ];

        # ── Device access ─────────────────────────────────────────────
        # Explicit allowlist prevents future hardening (PrivateDevices)
        # from accidentally blocking required devices.
        #   /dev/net/tun — TAP creation via ioctl (worker creates TAPs)
        #   /dev/kvm     — hardware virtualisation (child CH processes)
        #   /dev/urandom — entropy source configured in CH's rng.src
        #   /dev/vhost-net — optional; CH uses it for vhost-net acceleration
        DevicePolicy = "closed";
        DeviceAllow = [
          "/dev/net/tun rw"
          "/dev/kvm rw"
          "/dev/urandom r"
          "/dev/vhost-net rw"
        ];

        # ── Security hardening ────────────────────────────────────────
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;

        # ── Writable paths ────────────────────────────────────────────
        # `cfg.vmRuntimeDir` is the absolute path where the worker places
        # per-VM runtime artifacts (cloud-hypervisor sockets, writable disk
        # copies, logs). Systemd has several helpers and hardening options
        # that interact with these settings — below is an explanation:
        #
        # - `RuntimeDirectory = "procurator-worker"`
        #     Instructs systemd to create `/run/procurator-worker` before the
        #     service starts and remove it after the service stops. It is
        #     intended for ephemeral runtime state (sockets, pidfiles).
        #     The created directory is owned by the unit `User`/`Group` and
        #     therefore writable by the service.
        #
        # - `StateDirectory = "procurator-worker"`
        #     Instructs systemd to create `/var/lib/procurator-worker` for
        #     state that should persist across reboots. Like RuntimeDirectory,
        #     ownership is set to the unit `User`/`Group`.
        #
        # - `ReadWritePaths`
        #     When `ProtectSystem`, `ProtectHome`, or similar hardening are in
        #     effect, the unit is denied write access except for paths listed
        #     in `ReadWritePaths`. You must include every absolute path the
        #     service (and its children) needs to write. If `vmRuntimeDir` is
        #     a nested path such as `/run/procurator-worker/vms`, include both
        #     the parent runtime directory and the nested path here so writes
        #     are permitted.
        #
        # Recommendation: keep `vmRuntimeDir = "/run/procurator-worker"` so
        # RuntimeDirectory/StateDirectory align with the configured runtime
        # paths. If you prefer a subdirectory (e.g. `/run/procurator-worker/vms`)
        # ensure `ReadWritePaths` includes `/run/procurator-worker` and the
        # subpath in addition to `/var/lib/procurator-worker`.
        # Ensure systemd's named directories match the paths the service
        # actually uses: derive the short names above and set them here so
        # they cannot accidentally diverge from the options the service
        # consumes (cfg.vmRuntimeDir / cfg.vmStateDir).
        ReadWritePaths = [ cfg.vmRuntimeDir cfg.vmStateDir ];
        StateDirectory = stateDirName;
        # Why the condition: outside /run (e.g. on disk), the name would be
        # a wrong directory under /run; tmpfiles creates it instead.
        RuntimeDirectory = mkIf (hasPrefix "/run/" cfg.vmRuntimeDir) runtimeDirName;
      };
    };
  };
}
