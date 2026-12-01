# Plan: system-model

## Change summary

Adds a way to describe a whole system in Nix, with C4 vocabulary (a model
of people, external systems, containers, components and relationships, plus
per-environment deployment nodes), and compiles it into VMs and a
**release** JSON. The control plane applies the release without reading
Nix: it places VMs on workers by constraints. It also adds the tooling to
test this by hand: a control plane CLI, a local dev bundle, a dev cluster of
QEMU VMs, and a dogfooding release. The design, prior art and what we copy
from microvm.nix are in [`../specs/system-model.md`](../specs/system-model.md).

The VM layer stays our own `mkVm` (decided 2026-11-25: no microvm.nix
dependency, no spike). T01–T02 copy microvm.nix's ideas into it.

This extends the existing deploy path (`procuratorDeployment` format 1 →
CI → embedded control plane → worker pull) rather than replacing it; format
1 stays accepted during the transition. It builds on the `mkVm` refactor
(commit 2ff52d6: `nix/lib/{mkVm,vmBoot}.nix`, `nix/lib/vm/`, opencode moved
to `examples/python-workload/vm.nix`). Usage of the VM lib is documented
in `nix/README.md`.

Workflow: the user picks which task to start; one task at a time, each
committed after the user approves it. Order is free beyond the declared
dependencies.

## Acceptance criteria

- [ ] AC1: A `procurator/system.nix` using the schema evaluates through
      `mkSystem` to a model JSON, and each invalid declaration (unknown
      relationship end, container unplaced or on two nodes, app with neither
      `package` nor `src`, port clash on a node, unknown catalogue service)
      fails `procuratorSystem.check` with a message naming it.
  - Validate: `nix eval -f ./nix/tests/system-fast.nix --apply "f: f {}"` returns `true`
- [ ] AC2: The shop example builds a release whose api VM runs the repo's
      Python code and reaches postgres through the env vars filled from
      the relationship.
  - Validate: `nix build ./examples/shop#procuratorRelease.prod`; the boot test `nix build .#checks.x86_64-linux.nixos-system-shop` (KVM) gets `/health` with a database answer
- [ ] AC3: The control plane accepts a release (format 2) from the CI and
      places each VM on a declared worker that satisfies its labels and
      resources, or rejects the release naming the VM that fits nowhere.
  - Validate: `cargo test -p control_plane placement`; `cargo test -p ci_service deploy`
- [ ] AC4: A release published with `pcr cp deploy <file>` shows up in
      `pcr cp status` with its generation, and its VMs reach the worker.
  - Validate: the README "Test it locally" commands, run against `nix run .#dev-host`
- [ ] AC5: In the dev cluster, a `git push` of the shop example ends with
      its VMs running on the worker VMs and `/health` answering.
  - Validate: `nix build .#checks.x86_64-linux.nixos-dev-cluster` (KVM); by hand: `nix run .#dev-cluster`
- [ ] AC6: After a control plane restart, the active generation and its
      VMs are still served to workers.
  - Validate: `cargo test -p control_plane persist`
- [ ] AC7: A dogfooding release runs our own monolith and a worker as VMs
      on a bootstrap worker.
  - Validate: by hand, following the README dogfooding section; `pcr cp status` shows both VMs running
- [ ] AC8: A VM built by `mkVm` boots from a shared read-only store image
      (no per-VM copy of the closure), mounts its declared volumes, can add
      store paths through the writable overlay, and its cloud-hypervisor
      arguments come from Nix.
  - Validate: `nix build .#checks.x86_64-linux.vm-eval`; by hand: `sudo nix run ./examples/python-workload#runVm` boots and answers SSH

### Full validation

- `cargo test -p control_plane -p ci_service -p worker -p cli`
- `cargo clippy -p control_plane -p ci_service -p worker -p cli --all-targets -- -D warnings`
- `nix eval -f ./nix/tests/system-fast.nix --apply "f: f {}"` and `nix eval -f ./nix/tests/deployment-fast.nix --apply "f: f {}"`
- `nix build .#checks.x86_64-linux.vm-eval`
- `nix flake check` (the `*-fast` checks and `services-system-eval`)

### Context sync

- `context/specs/system-model.md`: the status line, the final schema and
  release format, the mkVm store/volume options.
- `context/overview.md`, `context/context-map.md`: the system model, the
  new Nix lib and CLI paths.
- `context/control-plane/node-state.md`: releases, placement, persistence.
- `context/worker/pull-reconcile.md`: store disk and volumes (T10).
- `README.md`: the "Test it locally" and dogfooding sections; the stale
  status table.

## Task context synchronization lifecycle

- **Task context synchronization:** every task carries `pending | synced | blocked`.
  A completed task must be `synced` before another task can start or the plan can
  finish.
- For `blocked`, record **Blocker**, **Required action**, and **Retry condition**
  beside the status. Never infer `synced` from conversation history; write every
  lifecycle transition to the plan file.

## Constraints and non-goals

- **In scope:** `nix/lib/` (mkVm and `nix/lib/vm/`, the new `nix/lib/system/`),
  `examples/`, `nix/tests/`, `flake.nix`, `ci_service/src/domain/deploy.rs`
  and its adapters, `control_plane/` (release store, scheduler, persistence),
  `worker/` (store disk, volumes), `cli/pcr/` (control plane commands),
  `src/` (monolith wiring), `dev/`, `README.md`.
- **Out of scope:** everything in the spec's Backlog (DNS per system,
  secrets delivery, firewall, rollout by generations, cross-worker
  networking, multi-repo systems, diagrams, local run, autonix
  `detected.nix`, the promotion gate, vsock, credentials, shares); the CI
  builder VM (plan ci-service T10, which reuses T01's store image).
- **Constraints:** `.claude/CLAUDE.md` rules (private fields and functions,
  getters only for read fields, no `pub(crate)`/`pub(super)`, no needless
  `clone`/`to_string`, little `Arc`/`Mutex`, `impl Future` returns, no `type`
  aliases, code-free `mod.rs`, no python); clippy `all` + `pedantic` denied;
  `ci_service` depends on no other service crate; the control plane never
  evaluates Nix; VM tests need KVM; no microvm.nix flake input.
- **Non-goal:** replicas and jobs; per-language packaging (an app is a
  package or `src + command + packages`); a full Structurizr implementation
  (views and styles are not modelled); hypervisors other than
  cloud-hypervisor.

## Task stack

- [x] T01: `mkVm: store image, volumes, writable store overlay` (status:done)
  - Task ID: T01
  - Scope: In — `nix/lib/vm/store-image.nix`: `procurator.vm.storeImage.enable` packs the closure into an erofs image (`system.build.storeImage`, label `nix-store`, `boot.storeDisk`), mounted read-only at `/nix/.ro-store`, `/` on tmpfs, `procurator.vm.files` copied in by tmpfiles; `storeImage.writable` puts a tmpfs overlay on `/nix/store`; the Nix db loads from `regInfo=` on `boot.cmdline`. `nix/lib/vm/volumes.nix`: `procurator.vm.volumes.<name> = { mountPoint; sizeMiB; fsType; }`, found by virtio serial `<name>` (≤ 20 chars) and formatted when blank (`autoFormat`). `mkVm` exposes `boot.storeDisk`/`boot.disk`, `boot.volumes`, `artifacts/volumes.json`. `libs.deployment` refuses store-image VMs. Check `vm-eval` (`nix/tests/vm-eval.nix`). The example's `runVm` boots the store image with a `data` volume; `procuratorDeployment` keeps the full disk. Out — worker changes (T10), the release (T06).
  - Dependencies: none
  - Done when: a VM boots under cloud-hypervisor from the store image with one volume attached, the volume survives a reboot, `nix-store --add` works in the guest, and the store image is smaller than the raw disk.
  - Verify: `nix build .#checks.x86_64-linux.vm-eval`; by hand, boot a store-image VM twice with a volume and check the mounts, `nix-store --add` and a counter on the volume.
  - Evidence (2026-11-25): `vm-eval`, `deployment-fast`, `services-system-eval`, `nixos-worker-fast`, `nixos-ci-builder-fast` pass. A probe VM (writable store image, volume `data`, no network) booted twice under cloud-hypervisor 50 as a normal user in the `kvm` group: `/` tmpfs, `/nix/.ro-store` erofs, `/nix/store` overlay, `/var/lib/data` ext4 (formatted on boot 1), `nix-store --add` ok, db valid, counter 1 then 2. Example: rootfs.img 4.1 GB apparent / 636 MB allocated, store.img 1.7 GB / 611 MB. Not run: the example's `runVm` (needs root and `br0`).
  - Context synchronization: synced

- [x] T02: `mkVm: cloud-hypervisor arguments from Nix` (status:done)
  - Task ID: T02
  - Scope: In — `procurator.vm.cpus`/`memoryMiB` (`nix/lib/vm/resources.nix`, also the defaults of `libs.deployment` entries); `vm.hypervisor` (kernel, initramfs, cmdline, cpus, memoryMiB, disks with role `root`/`store`/`volume`, source, readonly, serial, `imageType = "raw"`), written as `hypervisor.json` in `artifacts`; `vm.runner` (`nix/lib/vmRunner.nix`, `mkVm { name; }` → `bin/run-<name>`): prepares disks in `STATE_DIR`, takes `TAP`/`MAC`/`IP`/`GW`/`PFX`/`SERIAL` from the environment, execs cloud-hypervisor. The example's `runVm` only creates the tap and calls the runner. Out — the worker reading `hypervisor.json` (T10).
  - Dependencies: T01
  - Done when: `runVm` contains no hand-written disk or kernel arguments and the generated runner boots both root modes.
  - Verify: `nix build .#checks.x86_64-linux.vm-eval`; by hand, the generated runner with `STATE_DIR` and `SERIAL=file=…`.
  - Evidence (2026-11-25): `vm-eval` and `deployment-fast` pass. Probe VMs booted through their generated runners (cloud-hypervisor 52, no network, user in `kvm`): store image twice (volume counter 1 → 2, overlay, `nix-store --add`), full disk once (root copy in `STATE_DIR`, volume). Found and fixed: without `image_type=raw`, cloud-hypervisor 52 blocks sector-0 writes on auto-detected images, so `mkfs` of a new volume failed (the worker already defaults to raw, `worker/src/ch/dtos.rs`). Example: `runVm`, `runner`, `storeArtifacts` build; `procuratorDeployment` gets cpus 2 / 1024 MiB from `vm.nix`. Not run: `sudo nix run .#runVm` (root, `br0`).
  - Context synchronization: synced

- [ ] T03: `Schema and release format in the spec` (status:superseded 2026-12-01 by plans/observability-ui.md D1: format 2 uses the prototype schema)
  - Task ID: T03
  - Scope: In — every option of `model` and `deployment` (type, default, meaning), the assertions, the container → NixOS mapping, release format 2 field by field, in `context/specs/system-model.md`. Out — code.
  - Dependencies: none
  - Done when: the spec lists all options and release fields with no "sketch" left, and the user approved it.
  - Verify: inspection; the shop example from the spec uses only listed options.
  - Context synchronization: pending

- [ ] T04: `mkSystem: options, assertions, model JSON` (status:superseded 2026-12-01: the release carries the model, plans/observability-ui.md T01)
  - Task ID: T04
  - Scope: In — `nix/lib/system/` (`lib.evalModules` over the T03 options), `libs.<system>.mkSystem`, outputs `model` and `check`, `nix/tests/system-fast.nix` with one failing case per assertion. Out — NixOS generation, VMs.
  - Dependencies: T03
  - Done when: a valid system evaluates to the model JSON and each invalid one fails `check` with a message naming the culprit.
  - Verify: `nix eval -f ./nix/tests/system-fast.nix --apply "f: f {}"`
  - Context synchronization: pending

- [ ] T05: `Containers to NixOS` (status:superseded 2026-12-01: the prototype does it, nix/lib/system/vm.nix)
  - Task ID: T05
  - Scope: In — app containers to systemd units (`package` + `command`, or `src` with `command` and `packages` on `PATH`; env, ports, health, DynamicUser, restart), a service catalogue (`postgresql`, `redis`) mapped to NixOS `services.*`, relationships to `<NAME>_HOST`/`<NAME>_PORT`, container volumes to `procurator.vm.volumes`. Out — VMs, the release.
  - Dependencies: T04
  - Done when: each node of a system yields a NixOS module whose units, services, volumes and env vars match the model.
  - Verify: `system-fast.nix` cases on the generated config (unit present, env values, firewall ports).
  - Context synchronization: pending

- [x] T06: `Nodes to VMs, release JSON, shop example` (status:done 2026-12-01 as plans/observability-ui.md T01)
  - Task ID: T06
  - Scope: In — each node built with `mkVm` (store image and volumes from T01), `releases.<env>` (format 2) and `procuratorRelease`, `examples/shop` (Python api + postgres), a NixOS boot test of the example. Out — CI and control plane changes.
    - **Added 2026-12-01 (user: format 2 before the UI):** the release also carries the model as plain data: containers, relationships, which node each container instance runs on, and the health check and endpoint each declares. Repohub's per-project service map reads it ([../specs/observability-ui.md](../specs/observability-ui.md)).
  - Dependencies: T01, T05
  - Done when: the example's release builds and its boot test gets `/health` with a database answer.
  - Verify: `nix build ./examples/shop#procuratorRelease.prod`; `nix build .#checks.x86_64-linux.nixos-system-shop`
  - Context synchronization: pending

- [x] T07: `Release format 2 in CI and control plane` (status:done 2026-12-01 as plans/observability-ui.md T03)
  - Task ID: T07
  - Scope: In — `ci_service` reads and validates `procuratorRelease` (format 1 `procuratorDeployment` still accepted), the deploy event carries the release, the control plane stores the release's VMs with placement data and volumes, names, secrets, endpoints and health kept for the worker. Out — placement beyond a pinned worker (T08), worker use of the new fields (T10).
    - **Added 2026-12-01:** the CI keeps each deployed release (with its model) per repo, so repohub can show deployments, history and the service map.
  - Dependencies: T03
  - Done when: a format 2 release with every VM pinned deploys end to end like format 1 does today.
  - Verify: `cargo test -p ci_service deploy`; `cargo test -p control_plane -- deploy embedded`
  - Context synchronization: pending

- [ ] T08: `Placement by labels and resources` (status:todo)
  - Task ID: T08
  - Scope: In — `control_plane/src/scheduler.rs`: VMs without a pinned worker go to a declared worker whose labels include the VM's and whose capacity fits, deterministically; worker labels and capacity in the control plane config. Out — rebalancing running VMs, live metrics.
  - Dependencies: T07
  - Done when: placement is deterministic, honours labels and capacity, and a release with a VM that fits nowhere is rejected naming it.
  - Verify: `cargo test -p control_plane placement`
  - Context synchronization: pending

- [ ] T09: `Control plane persistence` (status:todo)
  - Task ID: T09
  - Scope: In — the active generation, its entries and the last-deployed run per repo survive a restart (a store adapter in `control_plane/src/store.rs`). Out — HA, history of old generations beyond what rollback needs.
  - Dependencies: none
  - Done when: after a restart the node serves the same assignment to workers.
  - Verify: `cargo test -p control_plane persist`
  - Context synchronization: pending

- [x] T10: `Worker: store disk and volumes` (status:done 2026-12-01 as plans/observability-ui.md T02)
  - Task ID: T10
  - Scope: In — boot from the read-only store image without copying it (shared by every VM of the same system); create each declared volume once and reattach it on redeploy; optionally build the CH call from T02's arguments. Out — volume backups, moving volumes between workers.
  - Dependencies: T01, T07
  - Done when: a redeploy of a VM with a volume keeps the volume's data, and no root disk is copied when a store image is used.
  - Verify: `cargo test -p worker volume`; by hand, write a file on the volume, redeploy, read it back.
  - Context synchronization: pending

- [ ] T11: `Control plane CLI` (status:todo)
  - Task ID: T11
  - Scope: In — `pcr cp deploy <release.json>` (publishes through `publishState`) and `pcr cp status` (`getClusterStatus`: generation, workers, VMs) in `cli/pcr/`. Out — authentication of the CLI.
  - Dependencies: none
  - Done when: both commands work against a running control plane with format 1, and with format 2 once T07 lands.
  - Verify: `cargo test -p cli cp`; by hand against `nix run .#dev-host`
  - Context synchronization: pending

- [ ] T12: `Local dev bundle and README` (status:in-progress; the git-push path is done, the `pcr cp` path waits on T11)
  - Task ID: T12
  - Scope: In — `dev/` with configs for the monolith and a worker, and a README section (start, `pcr cp deploy`, `pcr cp status`, the console). The worker uses the local cache as a substituter. Out — remote hosts.
    - **Changed 2026-11-30:** separate terminals instead of one `nix run .#dev-host`. One terminal each for the monolith, the worker and the console; the worker is either `nix run .#dev-worker` (QEMU, no root) or `dev/worker.json` (host, root).
    - **Why:** the user starts each service with `cargo run`.
    - **Changed 2026-11-30, later:** the QEMU workers are test-only stand-ins for remote servers, isolated from the main machine. Each has its own store and substitutes deployments from the monolith's cache. `nix run .#dev-worker-<n>`, with `n` = 1 or 2 ([decisions/dev-worker-qemu.md](../decisions/dev-worker-qemu.md)).
  - Dependencies: T11 for `pcr cp`.
  - Done when: following the README on a fresh checkout deploys the example and shows it in `pcr cp status`.
  - Verify: by hand, following the README section.
  - Evidence (2026-11-30):
    - **Files:** `dev/{procurator,ci,repohub,cache,control-plane}.toml`, `dev/worker.json`, `dev/console.toml`, `dev/console-qemu.toml`, `nix/dev/worker-vm.nix`. Steps in `examples/hello-python/README.md` "The whole loop on your machine" (nushell, every block checked with `nu-check`).
    - **Run from a clean state** (about 2–3 min with checks prebuilt):
      1. Repohub user, project and repo, made public.
      2. Cache tokens.
      3. `hello-python` locked to this checkout's store copy.
      4. Checks built locally and `nix copy`'d (26 paths).
      5. Push, then `POST /api/runs`: `passed`, three checks `cached`, `procuratorDeployment` `passed`, "deploying 1 vms".
      6. Console: generation 1.
      7. `nix run .#dev-worker` booted `hello-python`; `curl localhost:18000` → `{"message": "Hello, procurator!", "host": "cloud-vm"}`.
      8. Console: VM `running` at 10.0.0.2 with CPU, memory, network and disk metrics.
    - **Host worker:** builds, and starts unprivileged up to the master dial. Not run as root with a VM.
    - **Fixes found on the way:**
      - nix-eval-jobs in the dev shell.
      - Repohub `HEAD` → `main` ([decisions/repohub-default-branch-main.md](../decisions/repohub-default-branch-main.md)).
      - Worker `state_dir` creation.
      - Disk type `Raw`.
      - `0600` disk copy.
      - VM dir cleanup on failure.
      - The worker module's tmpfiles and `RuntimeDirectory`.
      - Detail in `worker/pull-reconcile.md`, "VM creation".
    - **Tests:** worker 63, control_plane 34, repohub and repo_outils pass. Clippy: worker still 3 errors, the same count as before the changes.
    - **Steps 7–8 above ran on the earlier shared-store worker.** Isolated workers (2026-11-30): both build, and worker-2 booted. Its store is its own (an erofs image under an overlay); it substituted `hello-python-0.1.0` from `http://10.0.2.2:8081/public`; it polled the control plane.
    - **Not yet rerun:** a full deploy onto an isolated worker. It needs a monolith restarted with the new `dev/control-plane.toml` and CI code.
  - Context synchronization: done ([dev/local-dev.md](../dev/local-dev.md))

- [ ] T13: `Dev cluster of QEMU VMs (format 1)` (status:in-progress, unblocked 2026-11-30 by decisions/ci-deploy-push-scope.md, test not rerun yet; re-scoped 2026-11-29: format 1 now, the shop push moves to T06's checks; built before T12 at the user's request)
  - Task ID: T13
  - Scope: In — `nix/tests/dev-cluster.nix`, one topology used twice: the NixOS test `checks.nixos-dev-cluster` and `nix run .#dev-cluster` (interactive driver, ports forwarded to localhost). Node `monolith`: git server, the monolith (CI, repohub, cache, embedded control plane), the console reading the monolith's journal and the worker's journal gateway. Node `worker1`: the worker + `vmm` bridge, nested KVM, the monolith's public cache as a substituter, journal gateway. The test pushes an offline app flake (inputs locked to store paths: nixpkgs and `nix/lib`) to the git server; the CI passes, pushes to the cache and publishes generation 1 to the embedded control plane; the worker substitutes the boot files from the cache, boots the VM, and the app answers from the worker; the console lists both machines and the VM. A README section "Test everything" (start, open the UIs, push by hand, what to look at). Out — two workers (one is enough to see placement by name), format 2, dogfooding, the host bundle (T12).
  - Dependencies: none (format 1)
  - Done when: the test passes and the README steps work in `nix run .#dev-cluster`.
  - Verify: `nix build .#checks.x86_64-linux.nixos-dev-cluster -L`; by hand, the README section.
  - Evidence (2026-11-30, the driver run outside the sandbox with KVM; see [dev/local-dev.md](../dev/local-dev.md) §3):
    - **Passes:**
      - Both VMs boot and the worker heartbeats.
      - Repohub repo created; SSH push through git-shell; the hook.
      - CI passes (about 3 min).
      - Generation 1 is published.
      - The worker receives it, and its store is now writable: `writableStore = true`, upper layer on disk.
    - **Fails:** the worker can't substitute the VM's initrd from the monolith's cache, because the CI never pushed it.
    - **Fix applied:** the CI now pushes the deployment's whole closure ([decisions/ci-deploy-push-scope.md](../decisions/ci-deploy-push-scope.md)). Next: rerun the driver with KVM.
    - **Not yet run:** the console assertion at the end of the test.
  - Context synchronization: done ([dev/local-dev.md](../dev/local-dev.md))

- [ ] T14: `Dogfooding release` (status:todo)
  - Task ID: T14
  - Scope: In — a release whose VMs are our own monolith and a worker (built with the system model), deployed on a bootstrap worker; a README dogfooding section. Out — moving production to it.
  - Dependencies: T06, T13
  - Done when: both VMs run on the bootstrap worker and the inner worker registers with the inner control plane.
  - Verify: by hand; `pcr cp status` against the inner control plane shows its worker.
  - Context synchronization: pending

- [x] T16: `mkVm: smaller images` (status:done, landed in commit 0e8b88b)
  - Task ID: T16
  - Scope: In — `nix/lib/vm/base.nix`: the `profiles/minimal.nix` settings, no nixpkgs source in the VM (`nixpkgs.flake.setNixPath`/`setFlakeRegistry`), no installer tools (`nixos-rebuild-ng` pulls Python); all `mkDefault`. `nix/lib/vm/store-image.nix`: `storeImage.compression` (default `lz4hc`) passed to `mkfs.erofs`; `nix.enable` defaults to false for a read-only store image. `vm-eval` asserts these. Out — trimmed kernel modules, the perlless profile, full-disk padding.
  - Dependencies: T01
  - Done when: hello-python boots and answers `/health` in all three root modes (full disk, store image, writable store image) and the store image is at most half its previous size (1.07 GiB).
  - Verify: `nix build .#checks.x86_64-linux.vm-eval`; by hand, boot hello-python through its generated runner per mode with a probe unit that curls `/health` and writes to the serial log.
  - Evidence (2026-11-29): `vm-eval` and `deployment-fast` pass. hello-python booted through its generated runner (cloud-hypervisor 52, user in `kvm`, no network) with a probe unit: full disk (ext4, `nix-store --add` ok), store image (erofs, Nix off), writable store image (overlay, `nix-store --add` ok); `/health` answered in each, guest uptime 3.3–3.9 s. Sizes before → after: empty-VM closure 1.1 GiB → 718 MiB; hello-python store image 1.07 GiB → 443 MiB; full disk 3.05 GiB → 1.8 GiB apparent (447 → 366 MiB zstd). One image build with dependencies cached: store ~14 s, full disk ~29 s (runs a QEMU VM). Not run: `sudo nix run .#runVm` (root, `br0`).
  - Context synchronization: synced (`nix/README.md` modules/options/size table, `context/specs/system-model.md` store-image row)

- [x] T17: `mkVm: kernel modules and disk padding` (status:done)
  - Task ID: T17
  - Scope: In — `nix/lib/vm/kernel-modules.nix`: `procurator.vm.kernelModules.{slim,keep}` replaces `system.modulesTree` with the modules matching `keep` plus their `modules.dep` closure, `depmod` run on the copy. `nix/lib/vm/base.nix`: no `profiles/qemu-guest.nix` (virtio-gpu, scsi, 9p), `boot.initrd.includeDefaultModules = false`, `virtio_balloon`/`virtio_rng` loaded. `nix/lib/vm/disk-image.nix`: `procurator.vm.rootDiskFreeMiB` (default 128, was a fixed 512 MiB). `vm-eval` asserts these. Out — the perlless profile (see Evidence), a trimmed kernel build, hwdb.
  - Dependencies: T16
  - Done when: hello-python boots and answers `/health` in all three root modes with no failed unit other than `procurator-netcfg` (no network in the test), and the store image is smaller than after T16.
  - Verify: `nix build .#checks.x86_64-linux.vm-eval`; the T16 boot probe, plus `systemctl --failed`.
  - Evidence (2026-11-29): `vm-eval` and `deployment-fast` pass. Boot probe in the three modes: `/health` ok, `nix-store --add` ok (disk, writable), only `procurator-netcfg` failed (no IP on the cmdline), guest uptime 3.4–5.4 s. 1159 of 7035 modules kept (28 MiB vs 126 MiB); present: virtio_net/blk/console/balloon/rng, nf_tables, bridge, tun, veth, wireguard, vxlan, macvlan, overlay, ext4, xfs, btrfs, erofs, fuse, virtiofs, vsock. Sizes after T16 → after T17: store-mode closure 606 → 531 MiB; hello-python store image 443 → 365 MiB; full disk 1.8 → 1.3 GiB apparent (366 → 271 MiB zstd). Not run: networking inside the guest (needs root for the tap). Tried and left out: `profiles/perlless.nix` (systemd initrd, etc overlay, userborn) drops perl and extra-utils (~84 MiB) but doubled guest boot (≈3.5 → 6.3–7.6 s) and the read-only store VM hung at shutdown ("Failed unmounting /nix/store").
  - Context synchronization: synced (`nix/README.md` modules/options/size table, `context/specs/system-model.md` store-image row)

- [ ] T15: `Validation and cleanup` (status:todo)
  - Task ID: T15
  - Scope: In — run the full validation, remove format 1 if every user moved to `procuratorRelease` (else record why it stays), apply the context sync list, promote the final schema to current-state context and delete this plan. Out — new features.
  - Dependencies: T01–T14, T16, T17
  - Done when: every acceptance criterion is checked with evidence and context matches the code.
  - Verify: the commands under "Full validation".
  - Context synchronization: pending

## Open questions

- Nested KVM (T13, T14) needs it enabled on the host and inside the worker
  VMs. If it is not available, T13 falls back to the worker VMs
  running QEMU without KVM (slow, functional).
- Whether `deployment.<env>.nodes` should already allow a node from another
  repo (multi-repo) is left to the backlog; the release format reserves no
  field for it.
- The writable store's upper layer is a tmpfs (memory, lost on reboot). A
  generation switch that must survive a reboot needs it on a volume; decide
  with the rollout work.
- Nested KVM was confirmed on the dev host (AMD, `kvm_amd nested = 1`):
  cloud-hypervisor boots VMs inside QEMU (`nix run .#dev-worker-<n>`, the dev
  cluster's worker1). The sandboxed check still runs under TCG (nixbld users
  are not in `kvm`).
