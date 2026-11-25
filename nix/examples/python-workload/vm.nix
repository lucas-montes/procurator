# The python-workload VM: an opencode server on port 4096 (where the
# worker's proxy forwards, worker/src/proxy/core.rs), root login over SSH,
# a few tools, and outbound DNS limited to the domains below.
#
# This is one kind of VM, not something Procurator imposes: anything that
# is a NixOS module works here. Built with procurator.libs.<system>.mkVm.
{pkgs, ...}: let
  opencodePort = 4096;

  networkTest = pkgs.writeShellScript "network-test" ''
    set -euo pipefail

    echo "=== Network Test ==="
    echo "Testing connectivity to github.com..."
    curl -I https://github.com
    ping -c 4 github.com
    echo "Testing connectivity to pypi.org..."
    curl -I https://pypi.org
    ping -c 4 pypi.org
    echo "Testing connectivity to google.com..."
    curl -I https://google.com
    ping -c 4 google.com
    echo "All tests passed!"
  '';
in {
  procurator.vm = {
    cpus = 2;
    memoryMiB = 1024;

    dnsFilter = {
      enable = true;
      # the host bridge, so queries go through the host's dnsmasq
      upstreamDns = "10.0.0.1";
      allowedDomains = ["github.com" "pypi.org" "google.com" "opencode.ai"];
    };

    files = [
      {
        src = ../../../autonix;
        dst = "/opt/autonix";
      }
      {
        src = networkTest;
        dst = "/root/netest.sh";
      }
      # TODO: copying a file into a directory needs the file name in `dst`
      # (pointing ../../../docs at "home" unpacks the dir in home, and a
      # dst of /usr/local/bin turns bin into the file).
      {
        src = ./test.py;
        dst = "/root/test.py";
      }
    ];
  };

  environment.systemPackages = with pkgs; [curl git python3 busybox tmux opencode];

  networking.firewall.allowedTCPPorts = [22 opencodePort];

  services.openssh = {
    enable = true;
    settings.PermitRootLogin = "yes";
  };

  users.users.root = {
    initialPassword = "nixos";
    openssh.authorizedKeys.keys = ["ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQC4duRrJKDgzq3FXyHyfYVqqqLjTJlZAPmbCQOV236u1VBJyZMGpD+u+PJ4HSxIA/CFKOVIRcCahIGiW1L+7c33K7rmBuGGuE+hzzlkG7uR/Se0kcPMiLTtCf9mTVFeIruXWcI8CptICofjKLYaNw15BewsqQiuHHmiGffk4f5/4w8eWmSns+VE3H4r/4BYUsdJI4Kk+EpVG1Dz9Gf8YcbQCB0YxPycL3Cg4KApaMDkYDHlDNzOsB943IKKPDqzGIxXBLzqqndFlz3OgMbz7bbiiZckWnR6XDctED1UP9EhoEYb1CrwhMc2ldIcnvD0kVy1EytwXZ29MdBQiC8hDmgnNsVXEO9L2rfwybDVhN9owG9oHGb8X/LwUsrYxOqaMe1saR7v4BH5PzY4SW1kWWbh3wRsr/CjoWBZBPPE7Ln9QeN+VutbrkgpYWDsDtaxFHl2TvjdYwtmA21i1QH70dJDRtH4KWmwUUwYinDGfWWjHtGOR6r3MkDs1aX5QMlR/9M= lucas@laptop"];
  };

  # Serves the opencode API; starts once procurator-netcfg set the address.
  systemd.services.opencode-server = {
    description = "OpenCode API Server";
    wantedBy = ["multi-user.target"];
    after = ["procurator-netcfg.service"];
    script = ''
      exec ${pkgs.opencode}/bin/opencode web --port ${toString opencodePort} --hostname 0.0.0.0
    '';
    serviceConfig = {
      Type = "simple";
      Restart = "always";
    };
  };
}
