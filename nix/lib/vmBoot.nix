# The files cloud-hypervisor boots a Procurator VM with, taken from its
# NixOS `config`: kernel, initrd and the image's kernel command line
# (`boot.kernelParams` + `init=`). Whoever starts the VM appends the
# runtime tokens (`procurator.ip=`, `procurator.gw=`, `procurator.pfx=`).
# The disks depend on the VM and are added by the caller (mkVm): the root
# disk (`rawImage`) or the store image (`storeImage`, which also needs
# `regInfo=` on the command line), plus volumes.
{lib}: config: let
  toplevel = config.system.build.toplevel;
in {
  kernel = "${config.boot.kernelPackages.kernel}/${config.system.boot.loader.kernelFile}";
  initramfs = "${config.system.build.initialRamdisk}/initrd";
  cmdline = lib.concatStringsSep " " (config.boot.kernelParams ++ ["init=${toplevel}/init"]);
}
