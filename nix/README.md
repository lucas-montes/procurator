# Nix: packages, VMs, deployments and host modules

Everything Procurator does with Nix lives here: building the Rust binaries,
turning a NixOS description into a VM a worker can boot, the deployment file
the CI hands to the control plane, and the NixOS modules that run our own
services on a host.

## Layout

| Path | What it is | Used as |
|---|---|---|
| `lib/mkVm.nix`, `lib/vm/` | Build VM artifacts from NixOS modules | `procurator.libs.<system>.mkVm` |
| `lib/deployment.nix` | The `procuratorDeployment` file (format 1) | `procurator.libs.<system>.deployment` |
| `lib/vmBoot.nix` | Kernel, initrd and cmdline of a NixOS config | `procurator.libs.<system>.vmBoot` |
| `lib/worker.nix` | Worker config builder (dev apps and the NixOS module) | `procurator.libs.<system>.workerLib` |
| `modules/` | NixOS modules for our services (host side) | `procurator.nixosModules.procurator` |
| `flake/` | Packages, overlay, dev apps, dev shell | the root `flake.nix` |
| `examples/python-workload/` | A VM running opencode, built with `mkVm` | its own flake |
| `tests/` | Fast eval tests and VM tests | `checks.<system>.*` |

## Building a VM: `mkVm`

You describe the VM as ordinary NixOS modules (packages, services, users,
files). `mkVm` adds only what a Procurator VM needs to boot under
cloud-hypervisor and gives back the files to boot it with.

```nix
# your flake
let
  vm = procurator.libs.${system}.mkVm {
    modules = [ ./vm.nix ];          # any NixOS modules
    # or: nixos = self.nixosConfigurations.web;   # extend an existing system
  };
in {
  vm.nixos       # the evaluated NixOS system
  vm.boot        # store paths: kernel, initramfs, cmdline, volumes,
                 #   and disk (full root disk) or storeDisk (store image)
  vm.artifacts   # one directory: vmlinux, initrd, cmdline, volumes.json,
                 #   and rootfs.img or store.img
}
```

```nix
# vm.nix: a plain NixOS module
{ pkgs, ... }: {
  environment.systemPackages = [ pkgs.python3 ];
  systemd.services.app = {
    wantedBy = [ "multi-user.target" ];
    script = "${pkgs.python3}/bin/python -m http.server 8080";
  };
  networking.firewall.allowedTCPPorts = [ 8080 ];
}
```

### What `mkVm` adds (`lib/vm/`)

| Module | Always on? | What it does |
|---|---|---|
| `base.nix` | yes | Direct kernel boot (no bootloader), virtio drivers, serial console, fast-boot tweaks, and `procurator-netcfg`, which sets eth0's address from `procurator.ip=`, `procurator.gw=` and `procurator.pfx=` on the kernel command line. |
| `disk-image.nix` | unless `storeImage.enable` | A full ext4 root disk on `/dev/vda` (`system.build.rawImage`). The runner copies it per VM. |
| `store-image.nix` | `storeImage.enable` | A read-only erofs image of the closure (`system.build.storeImage`), shared by every VM of the system; `/` is a tmpfs. |
| `volumes.nix` | when volumes are declared | Persistent disks, mounted by virtio serial and formatted on first boot. |
| `dns-filter.nix` | `dnsFilter.enable` | dnsmasq on loopback: allowed domains resolve, everything else is NXDOMAIN. |

### Options

| Option | Default | Meaning |
|---|---|---|
| `procurator.vm.files` | `[]` | `[ { src = ./file; dst = "/root/file"; } ]`: put in the root disk, or copied from the store at every boot with a store image. |
| `procurator.vm.storeImage.enable` | `false` | Boot from the shared store image instead of a full root disk. Anything written outside volumes is lost on reboot. |
| `procurator.vm.storeImage.writable` | `false` | Overlay a tmpfs on the store so the VM can add paths (`nix build`, `switch-to-configuration`). Added paths are lost on reboot. |
| `procurator.vm.volumes.<name>` | `{}` | `{ mountPoint; sizeMiB; fsType ? "ext4"; }`. The name is at most 20 characters of `[A-Za-z0-9_-]`, because it is the disk's virtio serial. |
| `procurator.vm.dnsFilter.{enable,upstreamDns,allowedDomains}` | off | The DNS allow-list. It is not a security boundary: the host must also filter by IP. |

### Root disk or store image?

| | Full disk (default) | Store image |
|---|---|---|
| Boot disk | `boot.disk`, copied per VM, writable | `boot.storeDisk`, attached read-only, never copied |
| Size (python-workload example) | 4.1 GB apparent | 1.7 GB apparent |
| Writes to `/` | kept on the copy | lost on reboot (tmpfs); use volumes |
| Deployable with `libs.deployment` (format 1) | yes | no (refused); the release format of the system-model plan will carry it |

### Booting the artifacts (the runner contract)

Whoever starts the VM (the worker, `runVm` in the example, a test script):

1. Kernel = `boot.kernel`, initramfs = `boot.initramfs`.
2. Command line = `boot.cmdline` plus
   `procurator.ip=<addr> procurator.gw=<gateway> procurator.pfx=<prefix len>`.
   With a store image, `boot.cmdline` already carries `regInfo=`, which loads
   the Nix database at boot.
3. Disks:
   - full disk: a writable copy of `boot.disk`;
   - store image: `path=<boot.storeDisk>,readonly=on` (found by its label
     `nix-store`, so order does not matter);
   - each entry of `boot.volumes`: a disk file of `sizeMiB` (a blank sparse
     file is fine), attached with `serial=<name>`. Keep the file to keep the
     data.
4. One tap for networking.

With a store-image VM whose artifacts are in `./art` and one volume `data`:

```sh
truncate -s 1024M data.img     # once; the guest formats it on first boot
cloud-hypervisor \
  --kernel art/vmlinux --initramfs art/initrd \
  --cmdline "$(cat art/cmdline) procurator.ip=10.0.0.33 procurator.gw=10.0.0.1 procurator.pfx=8" \
  --disk path=art/store.img,readonly=on path=data.img,serial=data \
  --net tap=tap0 --serial tty --console off --cpus boot=2 --memory size=1024M
```

`examples/python-workload` does exactly this: `sudo nix run .#runVm` (it
needs a `br0` bridge, see `networking-docs.md`).

## Deploying: `libs.deployment`

A repo exports `procuratorDeployment`. After a passing CI run on the deploy
branch, the CI builds it (so every VM), pushes the VMs to the cache, and hands
the file to the control plane, which assigns each VM to the named worker.

```nix
procuratorDeployment = procurator.libs.${system}.deployment {
  vms.web = { worker = "worker-1"; nixos = vm.nixos; cpus = 2; memoryMiB = 1024; };
};
```

It writes JSON format 1:
`{ version = 1; vms = [ { id; worker; kernel; initramfs; cmdline; disk; cpus; memoryMiB; } ]; }`.
Only full-disk VMs are accepted.

## Running our services on a host: NixOS modules

`procurator.nixosModules.procurator` (with `procurator.overlays.default`)
provides `services.procurator.*`:

| Option | What it runs |
|---|---|
| `control-plane` | The control plane: placement and generations, polled by workers. |
| `worker` | The worker: boots VMs with cloud-hypervisor, the TLS proxy to VMs. |
| `vmm` | Host networking for worker VMs (bridge, gateway address, DNS). |
| `ci` | The CI service (flake checks, logs, deploys). |
| `ciBuilder` | Turns a host into a remote Nix builder for the CI. |
| `cache` | The binary cache. |
| `repohub`, `gitServer` | Git hosting and the push hook that triggers the CI. |
| `monolith` | CI, repohub, cache and optionally the control plane in one process. |
| `console`, `journalGateway` | The read-only web console, and the log endpoint it reads. |
| `cluster.vms` (top level, not under `services.procurator`) | A named registry of hosts (address, role, labels) the other modules refer to. |

Option details and a full example: [`modules/SERVICE_MODULES.md`](modules/SERVICE_MODULES.md).

## Flake outputs from this directory

- `packages.<system>.*`: `worker`, `control_plane`, `ci_service`, `cache`,
  `repohub`, `console`, `cli`, and `procurator` (the monolith).
- `apps.<system>.*` (dev): `pcr`, `worker`, `worker-test`, `worker-token`,
  `worker-curl`, `worker-bootstrap-url`.
- `devShells.<system>.default`: the Rust toolchain and tools.

## Tests

```sh
# all checks (fast evals, lints; VM tests need KVM)
nix flake check

# one check
nix build .#checks.x86_64-linux.vm-eval          # mkVm: both root modes, volumes
nix build .#checks.x86_64-linux.deployment-fast  # the deployment file
nix build .#checks.x86_64-linux.services-system-eval

# fast tests can also run without the flake
nix eval -f ./nix/tests/deployment-fast.nix --apply "f: f {}"
```

`*-fast.nix` are pure evaluations with stubs, `vm-eval.nix` and
`*-system-eval.nix` evaluate real NixOS systems without building them, and
`ci-e2e.nix` is a full VM test of the CI loop.

## See also

- [`GITOPS_WORKFLOW.md`](GITOPS_WORKFLOW.md): from git push to a running VM.
- [`modules/SERVICE_MODULES.md`](modules/SERVICE_MODULES.md): the service modules in detail.
- [`networking-docs.md`](networking-docs.md): host bridge and VM networking.
- `context/specs/system-model.md`: where the VM lib is going (system model,
  release format 2).
