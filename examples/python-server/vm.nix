# The deployed VM: the hello-python service. The flake sets
# `services.hello-python.package` (see flake.nix).
{...}: {
  imports = [./service.nix];

  networking.hostName = "hello-python";
}
