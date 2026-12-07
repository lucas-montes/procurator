# Procurator's Nix

Being rebuilt by [`context/plans/platform-local.md`](../context/plans/platform-local.md);
its last task (T14) rewrites this file for the finished setup.

## Root flake outputs

| Output | What |
|---|---|
| `packages.x86_64-linux` | The Rust packages (crane, `packages.nix`), one per workspace member in `Cargo.toml`. |
| `nixosModules.default` | Every role module in `modules/` (`services.procurator.*`), with each service's `package` set (`mkDefault`) to the build above for the host's system. The modules alone have no package default. |
| `devShells.x86_64-linux.default` | Rust (the same rust-overlay toolchain the Nix builds use), capnproto, cloud-hypervisor. |

## Layout

| Path | What |
|---|---|
| `packages.nix` | The crane builds, one per workspace member. |
| `modules/` | NixOS modules: `worker/`, `control-plane.nix`, `console.nix`, `cache.nix`. Each has a default config, the options `enable`, `package` and `settings` (the service's TOML, over those defaults), and the systemd unit. `worker/vmm.nix`: the VM bridge. `ci.nix` and `repohub/` are not imported. |
| `lib/vm/` | VM NixOS modules left from the deleted `mkVm`; reused by the VM image builder (T10). |
| `lib/system/options.nix` | Leftover schema prototype. |
| `networking-docs.md` | Networking notes. |

## Using the modules from a host

```nix
# flake inputs: procurator.url = "github:lucas-montes/procurator";
nixosSystem {
  modules = [ inputs.procurator.nixosModules.default ./procurator.nix ];
}
```
