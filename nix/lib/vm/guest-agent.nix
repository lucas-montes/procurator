# The guest's end of the worker's guest channel: the journal, as JSON lines,
# streamed over vsock to the host (CID 2) on `port`. The worker keeps the
# newest part of it per VM and serves it as the VM's logs, and reads the
# health check results nix/lib/system/vm.nix logs as journal fields
# (worker/src/guest/).
#
# Reconnects (a restarted worker or agent) resume after the last entry sent:
# journalctl keeps its cursor in /run.
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.procurator.vm.guestAgent;
in {
  options.procurator.vm.guestAgent = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Stream the journal to the worker over vsock (logs and health checks).";
    };
    port = lib.mkOption {
      type = lib.types.port;
      default = 1024;
      description = "The vsock port the worker listens on (worker `guest_port`).";
    };
  };

  config = lib.mkIf cfg.enable {
    boot.kernelModules = ["vmw_vsock_virtio_transport"];

    systemd.services.procurator-guest-agent = {
      description = "Journal to the Procurator worker over vsock";
      wantedBy = ["multi-user.target"];
      after = ["systemd-journald.service"];
      serviceConfig = {
        DynamicUser = true;
        SupplementaryGroups = ["systemd-journal"];
        RuntimeDirectory = "procurator-guest-agent";
        # Why: the cursor must outlive the agent's restarts.
        RuntimeDirectoryPreserve = true;
        Restart = "always";
        RestartSec = 2;
      };
      # -n all: everything since boot on the first connection; afterwards
      # the cursor file takes over.
      script = ''
        ${config.systemd.package}/bin/journalctl --output=json --follow --lines=all \
          --cursor-file="$RUNTIME_DIRECTORY/cursor" \
          | ${pkgs.socat}/bin/socat -u - VSOCK-CONNECT:2:${toString cfg.port}
      '';
    };
  };
}
