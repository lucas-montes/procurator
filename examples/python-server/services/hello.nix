# The hello-python service and its VM, as data only. `flake.nix` turns this
# into the VM image and the deployment spec.
{
  name = "hello-python";
  port = 8000;
  # The name before the worker's ingress domain (apps.local): hello.apps.local.
  route = "hello";
  health = "/health";
  vm = {
    id = "hello-b";
    worker = "worker-1";
    cpus = 1;
    memoryMiB = 512;
  };
}
