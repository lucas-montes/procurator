# Examples

Each directory is a self-contained project shaped like a user's repo: its
code, its own `flake.nix`, the NixOS files of its VMs and, where it goes
through CI, a `procurator.nix`. Nothing about them lives in `nix/`; that
directory is Procurator's own lib, modules and tests.

| Example | What it is for | Status |
|---------|----------------|--------|
| [`hello-python/`](hello-python/) | Trying the whole loop today: repohub, cache, CI, a format 1 deploy, the console; see its "The whole loop on your machine" | Works on the `cargo run` monolith (the VM boots only on the dev cluster) |
| [`python-workload/`](python-workload/) | Testing the worker and its proxy: an opencode VM to create by RPC or boot by hand | Works |
| [`shop/`](shop/) | Trying the system model (`mkSystem`): a Python API + worker + migration, postgres, redis, from one definition | Experimental |

Start with `hello-python` unless you are working on the worker
(`python-workload`) or the system model (`shop`).

## Common to all

- Each flake takes `procurator` as an input and uses `procurator.libs.<system>`
  (`mkVm`, `deployment`, `mkSystem`). `python-workload` and `shop` point at
  this checkout (`path:../..`); `hello-python` points at GitHub so a pushed
  copy passes CI, and takes `--override-input procurator path:../..` to use
  this checkout.
- VMs run under cloud-hypervisor. Booting one by hand with a network
  (`runVm`) needs root for the tap and a `br0` bridge at `10.0.0.1`, which
  `services.procurator.vmm` sets up on a NixOS host. Without a tap, a VM's
  `runner` boots with no network and needs only `/dev/kvm`.
- Runners keep their disks in `STATE_DIR` (default `./vm-state`) and take
  `SERIAL` (e.g. `file=serial.log`); see `nix/lib/vmRunner.nix`.
