# DNS allow-list inside a VM: names in `allowedDomains` (and their
# subdomains) are resolved through `upstreamDns`, every other name gets
# NXDOMAIN. A guard against accidents, not a security boundary: an address
# used directly bypasses it, so the host must filter by IP too.
{
  config,
  lib,
  ...
}: let
  cfg = config.procurator.vm.dnsFilter;
in {
  options.procurator.vm.dnsFilter = {
    enable = lib.mkEnableOption "the in-VM DNS allow-list";

    upstreamDns = lib.mkOption {
      type = lib.types.str;
      description = ''
        Resolver for the allowed domains. Point it at the host bridge address
        so the VM goes through the host's dnsmasq.
      '';
    };

    allowedDomains = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [];
      example = ["github.com" "pypi.org"];
      description = ''
        Domains the VM may resolve. Subdomains are included, e.g.
        "github.com" also covers "api.github.com".
      '';
    };
  };

  # dnsmasq listens only on loopback (127.0.0.1), NOT on the network
  # interface: the host bridge dnsmasq handles DHCP, this one only filters.
  config = lib.mkIf cfg.enable {
    services.dnsmasq = {
      enable = true;
      alwaysKeepRunning = true;
      # Make the VM itself use dnsmasq for DNS (sets nameserver 127.0.0.1 in resolv.conf)
      resolveLocalQueries = true;
      settings = {
        listen-address = "127.0.0.1";
        bind-interfaces = true;

        # Forward each allowed domain to the upstream resolver.
        server = map (d: "/${d}/${cfg.upstreamDns}") cfg.allowedDomains;

        # Everything else: NXDOMAIN for both A and AAAA.
        # `local=/#/` means "this domain is local; no upstream";
        # combined with no local records it returns NXDOMAIN.
        local = ["/#/"];
      };
    };
  };
}
