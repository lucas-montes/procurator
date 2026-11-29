# Ship only the kernel modules a cloud-hypervisor VM can use.
#
# The full module tree (~126 MiB) is mostly hardware drivers and sound; a
# VM only sees virtio devices. With procurator.vm.kernelModules.slim (the
# default), system.modulesTree is a copy of the kernel's tree holding the
# modules whose path (relative to lib/modules/<version>/kernel) matches one
# of `keep`, plus everything they depend on (from modules.dep). Filesystems,
# networking (netfilter, bridges, tunnels) and crypto stay whole.
#
#   procurator.vm.kernelModules.keep = [ "^drivers/gpu/drm/virtio/" ];
#
# A module that is filtered out fails to load as if it did not exist.
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.procurator.vm.kernelModules;
  kernel = config.boot.kernelPackages.kernel;
  version = kernel.modDirVersion;

  slimTree =
    pkgs.runCommand "${kernel.name}-modules-vm" {
      nativeBuildInputs = [pkgs.kmod pkgs.gawk];
      keep = lib.concatStringsSep "\n" cfg.keep;
      passAsFile = ["keep"];
    } ''
      src=${lib.getOutput "modules" kernel}/lib/modules/${version}
      dst=$out/lib/modules/${version}
      mkdir -p "$dst"

      # Matching modules, then their dependencies, transitively.
      awk -v keepFile="$keepPath" '
        BEGIN { while ((getline re < keepFile) > 0) if (re != "") keep[++n] = re }
        {
          mod = $1; sub(":$", "", mod)
          deps[mod] = ""
          for (i = 2; i <= NF; i++) deps[mod] = deps[mod] " " $i
          rel = mod; sub("^kernel/", "", rel)
          for (k = 1; k <= n; k++) if (rel ~ keep[k]) { want[mod] = 1; break }
        }
        function add(m,   parts, j, c) {
          if (m in seen) return
          seen[m] = 1; print m
          c = split(deps[m], parts, " ")
          for (j = 1; j <= c; j++) add(parts[j])
        }
        END { for (m in want) add(m) }
      ' "$src/modules.dep" > kept

      while read -r m; do
        mkdir -p "$dst/$(dirname "$m")"
        cp "$src/$m" "$dst/$m"
      done < kept
      cp "$src"/modules.order "$src"/modules.builtin "$src"/modules.builtin.modinfo "$dst"/
      depmod -b "$out" -a ${version}
      echo "kept $(wc -l < kept) of $(wc -l < "$src/modules.dep") modules"
    '';
in {
  options.procurator.vm.kernelModules = {
    slim = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Ship only the kernel modules matching `keep` (and their
        dependencies) instead of the kernel's whole module tree.
      '';
    };

    keep = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      description = ''
        Extended regexes matched against a module's path relative to
        lib/modules/<version>/kernel (e.g. "drivers/net/tun.ko.xz").
        Setting it adds to the defaults.
      '';
    };
  };

  config = lib.mkIf cfg.slim {
    procurator.vm.kernelModules.keep = [
      "^(arch|block|crypto|fs|kernel|lib|mm|net|security|virt)/"
      # virtio devices, block and char basics, device mapper, vhost
      "^drivers/(virtio|block|char|md|dax|nvdimm|acpi|vhost|base|dma-buf|virt)/"
      "^drivers/input/(serio|keyboard)/"
      # virtual network devices: tun, veth, macvlan, bonding, vxlan, …
      "^drivers/net/[^/]+$"
      "^drivers/net/(bonding|ipvlan|team|vxlan|wireguard)/"
    ];

    system.modulesTree = lib.mkForce ([slimTree] ++ config.boot.extraModulePackages);
  };
}
