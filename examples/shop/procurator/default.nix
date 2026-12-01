# The shop's whole system (EXPERIMENTAL schema, nix/lib/system/).
# One definition for local, staging and prod.
{pkgs, ...}: {
  imports = [
    ./api.nix
    ./worker.nix
    ./db.nix
    ./cache.nix
  ];

  # Everything in one VM for now: services reach each other on 127.0.0.1
  # (their names are in the VM's /etc/hosts). Splitting into app + data
  # VMs needs cross-VM networking.
  vms.all = {
    services = ["api" "worker" "migrate" "db" "cache"];
    # The worker the control plane places this VM on (dev/control-plane.toml).
    worker = "worker-1";
    cpus = 2;
    memoryMiB = 2048;

    # Development stand-in for secret delivery (not implemented yet): a
    # fake key at the path the API reads.
    files = [
      {
        src = pkgs.writeText "stripe-key" "sk_test_not_a_real_key";
        dst = "/run/secrets/stripe-key";
      }
    ];
  };
}
