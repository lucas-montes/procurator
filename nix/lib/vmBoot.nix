# The files cloud-hypervisor boots a Procurator VM with, taken from its
# NixOS `config`: kernel, initrd and the image's kernel command line
# (`boot.kernelParams` + `init=`). Whoever starts the VM appends the
# runtime tokens (`procurator.ip=`, `procurator.gw=`, `procurator.pfx=`).
# The root disk depends on the kind of VM and is added by the caller:
# `rawImage` for workloads, `storeImage` for CI builder VMs.
{lib}: config: let
  toplevel = config.system.build.toplevel;
in {
  kernel = "${config.boot.kernelPackages.kernel}/${config.system.boot.loader.kernelFile}";
  initramfs = "${config.system.build.initialRamdisk}/initrd";
  cmdline = lib.concatStringsSep " " (config.boot.kernelParams ++ ["init=${toplevel}/init"]);
}
