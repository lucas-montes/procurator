# A launcher generated from `vm.hypervisor` (see mkVm.nix): prepares the
# disks and execs cloud-hypervisor. Everything about the VM comes from Nix;
# only what depends on the host comes from the environment:
#
#   STATE_DIR  where the root disk copy and volume files live (./vm-state)
#   TAP, MAC   network: a tap that already exists (none: no network)
#   IP, GW, PFX  procurator.ip/gw/pfx for the guest (all three, or none)
#   SERIAL     cloud-hypervisor --serial value (tty; e.g. file=serial.log)
#
# Extra arguments are passed to cloud-hypervisor. Creating the tap needs
# root and is left to the caller (the worker does it per VM).
{
  pkgs,
  name,
  hypervisor,
}: let
  inherit (pkgs) lib;

  diskSetup = d:
    if d.role == "root"
    then ''
      # A fresh writable copy of the root disk at every start.
      rm -f "$STATE_DIR/root.img"
      cp --reflink=auto ${d.source} "$STATE_DIR/root.img"
      chmod u+w "$STATE_DIR/root.img"
      DISKS+=("path=$STATE_DIR/root.img,image_type=${d.imageType}")
    ''
    else if d.role == "store"
    then ''
      DISKS+=("path=${d.source},readonly=on,image_type=${d.imageType}")
    ''
    else ''
      # Volume ${d.name}: created blank once, kept across starts.
      [ -e "$STATE_DIR/${d.name}.img" ] || truncate -s ${toString d.sizeMiB}M "$STATE_DIR/${d.name}.img"
      DISKS+=("path=$STATE_DIR/${d.name}.img,serial=${d.serial},image_type=${d.imageType}")
    '';
in
  pkgs.writeShellScriptBin "run-${name}" ''
    set -euo pipefail
    PATH=${lib.makeBinPath [pkgs.coreutils]}:$PATH

    STATE_DIR="''${STATE_DIR:-./vm-state}"
    mkdir -p "$STATE_DIR"

    DISKS=()
    ${lib.concatMapStrings diskSetup hypervisor.disks}

    CMDLINE=${lib.escapeShellArg hypervisor.cmdline}
    if [ -n "''${IP:-}" ]; then
      CMDLINE="$CMDLINE procurator.ip=$IP procurator.gw=''${GW:?GW is required with IP} procurator.pfx=''${PFX:?PFX is required with IP}"
    fi

    NET=()
    if [ -n "''${TAP:-}" ]; then
      NET=(--net "tap=$TAP''${MAC:+,mac=$MAC}")
    fi

    exec ${pkgs.cloud-hypervisor}/bin/cloud-hypervisor \
      --kernel ${hypervisor.kernel} \
      --initramfs ${hypervisor.initramfs} \
      --cmdline "$CMDLINE" \
      --disk "''${DISKS[@]}" \
      --cpus boot=${toString hypervisor.cpus} \
      --memory size=${toString hypervisor.memoryMiB}M \
      --console off \
      --serial "''${SERIAL:-tty}" \
      "''${NET[@]}" \
      "$@"
  ''
