# Procurator's Nix

Being rebuilt by [`context/plans/platform-local.md`](../context/plans/platform-local.md);
its last task (T14) rewrites this file for the finished setup.

## Root flake outputs

| Output | What |
|---|---|
| `nixosModules.default` | Every role module in `modules/` (`services.procurator.*`). Each service's `package` defaults to the crane build for the host's system, passed as `procuratorPackages`. |
| `devShells.x86_64-linux.default` | Rust (the same rust-overlay toolchain the Nix builds use), capnproto, cloud-hypervisor. |

The Rust packages (one per workspace member in `Cargo.toml`) are built with
crane in `packages.nix` and are not exported yet.

## Layout

| Path | What |
|---|---|
| `packages.nix` | The crane builds, one per workspace member. |
| `modules/` | NixOS modules: `control-plane.nix`, `worker/` (`service.nix`, `vmm.nix`), `console.nix`, `cache.nix`, `ci.nix`, `repohub/`. Being repaired (T05). |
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
