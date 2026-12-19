# Procurator's Nix

Being rebuilt by [`context/plans/platform-local.md`](../context/plans/platform-local.md);
its last task (T14) rewrites this file for the finished setup.

## Root flake outputs

| Output | What |
|---|---|
| `packages.x86_64-linux` | The Rust packages (crane, `packages.nix`), one per workspace member in `Cargo.toml`. |
| `nixosModules.default` | Every role module in `modules/` (`services.procurator.*`), with each service's `package` set (`mkDefault`) to the build above for the host's system. The modules alone have no package default. |
| `lib.x86_64-linux` | `baseImage` (the base VM image), `service` (a deployment file's service entry) and `deployment` (the file), from `lib/`. `packages.x86_64-linux.base-image` is the base image's directory. |
| `devShells.x86_64-linux.default` | Rust (the same rust-overlay toolchain the Nix builds use), capnproto, cloud-hypervisor. |

## Layout

| Path | What |
|---|---|
| `packages.nix` | The crane builds, one per workspace member. |
| `modules/` | NixOS modules: `worker/`, `control-plane.nix`, `console.nix`, `cache.nix`. Each has a default config, the options `enable`, `package` and `settings` (the service's TOML, over those defaults), and the systemd unit. `worker/vmm.nix`: the VM bridge. `ci.nix` and `repohub/` are not imported. |
| `lib/baseImage.nix` | `lib.<system>.baseImage` (package `base-image`): the base VM image every VM boots: kernel, initrd and cmdline, no disk. |
| `lib/service.nix` | `lib.<system>.service`: a deployment file's service entry; writes the config file from `settings`, adding the hosts of its `calls`. |
| `lib/deployment.nix` | `lib.<system>.deployment { project; environment; self; vms.<id> = { worker; cpus; memoryMiB; volumes; services; }; }`: the schema 3 file. Derives route hosts, fills in the base image and the revision. |
| `lib/vm/` | The base image's NixOS modules: `base`, `kernel-modules`, `guest-agent` (journal over vsock), `runtime` (in-memory root, store over virtiofs, D-Bus on vsock, ready signal, hotplug, accounting, boot trims). `volumes`, `resources`, `dns-filter` are unused leftovers. |
| `networking-docs.md` | Networking notes. |

## Using the modules from a host

```nix
# flake inputs: procurator.url = "github:lucas-montes/procurator";
nixosSystem {
  modules = [ inputs.procurator.nixosModules.default ./procurator.nix ];
}
```
