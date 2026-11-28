# The VM Procurator deploys: the service plus VM resources. Built with
# procurator.libs.<system>.mkVm, which adds boot, disk and network
# (address from the kernel command line the worker writes).
{ pkgs, ... }:
{
  imports = [ ./service.nix ];

  procurator.vm = {
    cpus = 1;
    memoryMiB = 512;
  };

  environment.systemPackages = [ pkgs.curl ];

  # Why: dev only, lets you log in on the serial console to look around.
  users.users.root.initialPassword = "nixos";
}
