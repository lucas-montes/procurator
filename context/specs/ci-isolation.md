# CI isolation: ephemeral VM builder (plan T10) — design

Status: proposed on 2026-11-20, **awaiting approval** before any code (the
plan's gate for T10). Parent spec: [`ci-service.md`](ci-service.md), security
table and "Remaining gaps until the VM step".

## Problem

Today every Nix call the CI makes runs on the host's Nix daemon. Evaluation
and builds of a pusher's flake therefore share the host kernel, the host
store and the host network. The spec's security table lists what is still
open: fixed-output derivations have network access, and builds can see the
host's store. The CI's cache token is kept out of builds (netrc readable by
the service only), but nothing else separates a build from the host.

## Goal

Each run's evaluation and builds happen in a VM that is created for that run
and destroyed after it. The VM has its own store, no cache token, and no
route to the host except the channel the CI uses to drive it. The host
receives only the outputs, which it verifies and pushes to the cache itself.

## Proposed shape

Hexagonal, like the rest: the `Builder` port (`application/ports.rs`) keeps
its methods; a second adapter implements it.

- **Adapter:** `ci_service/src/adapters/vm/`, selected by config:
  `builder = "host" | "vm"` (default `host`, so nothing changes until enabled).
- **Lifecycle, per run:** claim a base image → create a copy-on-write disk for
  this run → launch the VM → wait until its Nix daemon answers → run the
  run's evaluation and builds in it → copy the outputs back → stop the VM and
  delete its disk. The run's lifetime bounds the VM's (`max_run_timeout`).
- **Driving the VM:** use Nix's own remote-builder protocol. The VM runs a
  Nix daemon behind `ssh-ng`, and the host lists it as a builder through the
  same `nix.buildMachines` path the remote builders already use. Builds then
  need no new protocol, and the host daemon copies inputs in and outputs out.
- **Launching:** cloud-hypervisor, the same VMM the worker uses. The launcher
  is an in-process adapter in the composition root (root crate), because
  `ci_service` must not depend on the `worker` crate (AC13). It spawns
  `cloud-hypervisor` and talks to its API socket.
- **Base image:** a NixOS disk image with `nix`, `nix-eval-jobs` and an
  ssh-ng daemon, built from the shared VM modules (`nix/lib/vm/base.nix`,
  the VM modules left after `mkVm` was deleted on 2026-12-04; workload VMs boot `nix/lib/baseImage.nix`, which has no disk and no `nix`, so the builder image is its own build).
  Its store path is config (`builder_image`).
- **Network:** the VM gets a tap on a dedicated bridge, with outbound access
  limited to the substituters the run may use (the cache), and no route to
  the host's other services. Fixed-output derivations keep network access
  only through that path.
- **Secrets:** the VM never sees the cache token. Outputs leave by copy, and
  the host pushes them with its own netrc.
- **Recovery:** on start, stop and delete any VM directory the previous
  process left behind. Runs left `running` are requeued as today.

## Security effect

| Gap in the parent spec | With this design |
|---|---|
| Builds share the host kernel and store | Each run has its own kernel and store |
| Fixed-output derivations have network | Network only through the cache path |
| Evaluation runs the pusher's code on the host | Evaluation runs in the VM too (see decision 1) |

## Decisions needed

1. **Evaluation in the VM or on the host?** Evaluating a flake runs the
   pusher's code, so the spec's security table already treats it as hostile.
   Recommended: evaluate in the VM as well. Cost: the VM boots before the
   first `nix-eval-jobs` call, so each run pays one boot.
2. **Builder transport:** ssh-ng remote builder (recommended: no new protocol,
   reuses `nix.buildMachines`) or a custom agent over vsock (more control, more
   code).
3. **Where the launcher lives:** root crate (recommended, matches the other
   in-process adapters) or a new small crate that both `ci_service` and the
   root crate use.
4. **Network policy:** which hosts a VM may reach. Recommended: the cache
   only, plus the upstream substituter the host already uses.

## Blockers to know about

- **KVM inside the Nix sandbox.** `cloud-hypervisor` needs `/dev/kvm`. The
  `nixos-ci-e2e` run showed QEMU falling back to emulation because the build
  users cannot open `/dev/kvm`. A VM test of this adapter therefore needs
  `kvm` as a system feature and the builders in the `kvm` group, or it runs
  outside the sandbox.
- **Disk-image build time.** The base image is large; the first run on a host
  waits for it to be built or substituted.

## Build order, once approved

1. Launcher: create, wait-ready, stop, delete, with a scripted fake in tests.
2. `VmBuilder` adapter: `systems`, `evaluate`, `build`, `requisites`,
   `read_output`, `push` (push stays on the host), over the launched VM's
   ssh-ng builder. Unit tests with the scripted launcher.
3. Config and NixOS options (`builder`, `builder_image`, VM resources), with
   the fast eval test.
4. Recovery sweep at start, and timeouts that stop the VM.
5. VM test: a hostile flake (network fetch in a fixed-output derivation, a
   read of `/etc/shadow` from a build) cannot reach the host or the token.

## Not in this design

Multiple VMs per run, VM snapshots, and GPU or macOS builders.
