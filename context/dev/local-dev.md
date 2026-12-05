# Local development: running the platform by hand

Stub. The old setup was deleted on 2026-12-04:
- the hand-written `dev/` configs and the `cargo run` monolith on `dev/procurator.toml`;
- the `nix run .#dev-worker-<n>` QEMU workers and `dev-worker-host`;
- the dev cluster.

The replacement is being built by [../plans/platform-local.md](../plans/platform-local.md):
- control plane, cache and console as NixOS services on the host
  (`~/.dotfiles/services/procurator.nix`);
- worker-1 on the host (`nix run .#worker-1`);
- worker-2 in QEMU with its own store (`nix run .#qemu-worker`);
- the manual-test CLI `pcr-test` (`worker` and `cp` subcommands, `devtools/`).

The manual test scenario is in [devtools/README.md](../../devtools/README.md). Plan
task T14 rewrites this file to describe the setup as built.

## Lessons kept from the old setup
- **Two toolchains:** the dev shell (rustup) runs a newer rustc and clippy
  than nixpkgs, and the packages and `checks.rust-lints` use nixpkgs'. Code
  must build on the older one. An `allow` of a lint the older clippy lacks
  needs `unknown_lints` too. Run
  `nix build .#checks.x86_64-linux.rust-lints` before calling lints clean.
- **Nested KVM for a worker in QEMU:** the host needs
  `/sys/module/kvm_{intel,amd}/parameters/nested` = `Y`/`1`, and QEMU needs
  `-cpu max`.
- **A QEMU worker with its own store:**
  - `useNixStoreImage = true`, `writableStore = true`,
    `writableStoreUseTmpfs = false`, `mountHostNixStore = false`. With
    only the image, the store was a read-only bind mount, and the daemon
    failed on `/nix/store/.links`.
  - Substituters are the host cache at `10.0.2.2`, then cache.nixos.org,
    with `narinfo-cache-negative-ttl = 0`, because the dev cache is often
    wiped.
- **QEMU's disks never go in `/tmp`** (an 8 GB tmpfs filled up twice). Put
  the qcow2 and QEMU's `TMPDIR` under `~/.local/state/procurator/`.
- **The worker's VM runtime dir goes on disk, not `/run`:** every VM gets a
  root disk copy of over 1 GB, and `/run` is RAM.
- **Stale narinfo cache:** after the cache is wiped, Nix's narinfo cache
  still claims paths exist. `nix copy` needs
  `--option narinfo-cache-positive-ttl 0`.
- **The worker needs `nix-store` and `cloud-hypervisor` on `PATH`.** sudo
  resets `PATH`, so a launcher must set it.
- **Leftover processes:** a leftover process keeps its port, and the next
  start fails with `Address already in use`. A process whose SQLite file
  was deleted keeps serving the unlinked inode. Use `pgrep -x <comm>`, not
  `pkill -f` with a pattern that also matches the calling shell.
- **Processes started from a background agent task** die when the task
  ends. Use `setsid -f` for ones that must outlive it.
