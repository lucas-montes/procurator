# DESIGN EXAMPLE (not implemented). The system's entry point: import the
# other files and declare the VMs. Every file is an ordinary Nix module, so
# any file can read any other's values through `config`.
{ ... }: {
  imports = [
    ./api.nix
    ./worker.nix
    ./db.nix
    ./cache.nix
  ];

  # VMs: declared once, identical locally (--vm), in staging and in prod.
  # Each lists the services it runs. A service no VM lists gets a warning and
  # is not deployed. Locally the runner may shrink cpus/memory to fit.
  vms = {
    app = {
      services = [ "api" "worker" "migrate" ];
      cpus = 2;
      memoryMiB = 2048;
    };

    data = {
      services = [ "db" "cache" ];
      cpus = 2;
      memoryMiB = 4096;
      labels = [ "ssd" ];          # placement: only workers labelled ssd
      # worker = "worker-1";       # or pin it to one worker

      # Any option our VM lib (mkVm) accepts, e.g.:
      # storeImage.writable = true;
      # dnsFilter = { enable = true; upstreamDns = "10.0.0.1"; allowedDomains = [ … ]; };
      # nixos = { … };             # any NixOS config for this VM
    };
  };
}
