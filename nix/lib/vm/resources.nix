# What the VM asks of the hypervisor. mkVm puts these in `vm.hypervisor`
# (and hypervisor.json); `libs.deployment` uses them unless the entry sets
# its own `cpus`/`memoryMiB`.
{lib, ...}: {
  options.procurator.vm = {
    cpus = lib.mkOption {
      type = lib.types.ints.positive;
      default = 1;
      description = "Virtual CPUs at boot.";
    };
    memoryMiB = lib.mkOption {
      type = lib.types.ints.positive;
      default = 1024;
      description = "Guest memory in MiB.";
    };
  };
}
