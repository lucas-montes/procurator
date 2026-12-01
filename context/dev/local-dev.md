# Local development: running every service by hand

Current state of the three ways to run the whole system. User-facing steps:
`examples/hello-python/README.md` ("The whole loop on your machine") and the
root `README.md` ("The monolith with `cargo run`", "Test everything: the dev
cluster", "Workers in QEMU"). All command blocks there are nushell (checked
with `nu-check`); multi-command shell lines go through `sh -c '...'`.

## 1. The monolith with `cargo run` (`dev/`)

`nix develop -c cargo run -- --config dev/procurator.toml` from the repo root.
`src/main.rs` takes only `--config <path>`. There is no default path and no
fallback built into the code (decision: [decisions/dev-configs.md](../decisions/dev-configs.md)).

| File | What |
|---|---|
| `dev/procurator.toml` | the monolith: names the four files below (paths relative to the repo root) |
| `dev/ci.toml` | CI on 127.0.0.1:8082. DB `/tmp/procurator-dev-ci.db`, repos `/tmp/procurator-dev/git`, `cache_base_url` 127.0.0.1:8081, `netrc_file = /tmp/procurator-dev-ci.netrc` (read at push time, so it can be written after start), `allowed_uris` = defaults + `path:/nix/store/` |
| `dev/repohub.toml` | repohub on 127.0.0.1:8083, DB `/tmp/procurator-dev-repohub.db`, same repos dir |
| `dev/cache.toml` | cache on 127.0.0.1:8081, cache `public` (anonymous read, token write), admin token literal `dev-admin-token`, sign key `cache/cache-private.pem` (throwaway dev key) |
| `dev/control-plane.toml` | embedded control plane on 127.0.0.1:7001, inventory `worker-1` to `worker-3` |
| `dev/worker.json` | host worker `worker-1` (root): master 127.0.0.1:7001, API 7101 and ingress 18101 (the same ports as QEMU `dev-worker-1`, so repohub and the docs work with either), proxy 8443, bridge `br0` 10.0.0.1, pool 10.0.0.2–254, state under `/tmp/procurator-dev/worker/`, log `/tmp/procurator-dev-worker.log`, TLS from `worker/tests/data/dev-tls/` (gitignored, generated with openssl) |
| `dev/console.toml` | console on 127.0.0.1:8095: monolith log file (as `control_plane`), host worker-1 log file, QEMU worker-2 and worker-3 journal gateways (19532, 19533) |
| `dev/console-qemu.toml` | same, but worker-1 to worker-3 all through QEMU journal gateways (127.0.0.1:19531–19533) |

- **Facts behind the paths:**
  - SQLite DBs sit directly in `/tmp` because the CI and repohub don't create a database's parent directory.
  - The worker does create its `state_dir` (`worker/src/lib.rs`).
- **`nix-eval-jobs`:** the CI shells out to it, and it's in the dev shell (`nix/flake/shell.nix`). Without it every run is `errored`.
- **No git server or hook locally.** Push to the bare repo by path, then `POST /api/runs` with `{repo, commit, ref, pusher}`, which is what the hook sends. No `hook_token_sha256` is set, so anyone can queue runs.
- **Repo visibility:** repos start private (unknown repos are private), so anonymous CI reads get a 403. `cargo run -p repohub -- --config dev/repohub.toml repo visibility <owner> <repo> public`, or `token create <user> <label>` for a bearer token.
- **The console** follows log files. Run the monolith with `| tee /tmp/procurator-dev-monolith.log`; it logs JSON to stdout, and the embedded control plane's lines included.
- **Examples locked to this checkout:**
  - `nix flake lock --override-input procurator path:<store path of this checkout>`, where the store path comes from `nix flake metadata --json . | get path`.
  - A `path:` input pointing at the working tree would copy `target/`.
  - `git+file` refuses dirty locks.
- **Stale narinfo cache:** after a start-over, Nix's narinfo cache still claims paths exist in the wiped cache. `nix copy` needs `--option narinfo-cache-positive-ttl 0`.
- **A `cached` check is not pushed.** If an output already exists locally, the check is `cached` and nothing is uploaded for it. The README's sample check uses a nonce so it always builds. A deployment is the exception: its whole closure is always pushed.
- **Start over:** `rm -rf /tmp/procurator-dev /tmp/procurator-dev-*`, plus `sudo` for files written by the host worker.

## 2. Workers in QEMU for that monolith: `nix run .#dev-worker-<n>`

`nix/dev/worker-vm.nix`, a function of `{index, cores, memoryMiB, diskMiB}`. Flake: `packages`/`apps` `dev-worker-<n>` from `devWorkers` in `flake.nix`, one line per worker: 1 (2 cores, 4 GiB, 20 GiB), 2 (2, 3 GiB, 15 GiB), 3 (4, 6 GiB, 40 GiB). Usual layout: worker-1 on the host (`dev/worker.json`), worker-2 and worker-3 in QEMU; `dev-worker-1` is the no-root stand-in for the host worker, never both. A new worker: a line in `devWorkers`, plus its id in `dev/control-plane.toml`, `dev/console*.toml`, `dev/repohub.toml` `worker_addrs`. Test-only: each VM stands in for a remote server (decision: [decisions/dev-worker-qemu.md](../decisions/dev-worker-qemu.md)).

- **NixOS VM** from `qemu-vm.nix` with the worker, `vmm` bridge (external `eth0`, /24), and journal gateway modules. Worker id `worker-<n>`, hostname `dev-worker-<n>`.
- **No root:** QEMU user networking. The host is `10.0.2.2` inside the VM, so the worker's master is `10.0.2.2:7001`; this works with the monolith bound to 127.0.0.1.
- **Nested KVM:** `-cpu max` passes VMX/SVM through. The host needs `kvm_*/parameters/nested` = 1/Y.
- **Own store:** an erofs store image (the VM's own system) under an overlay whose upper layer is on the qcow2; no host share. Substituters: `http://10.0.2.2:8081/public` (key `cache/cache-public.pem`), then cache.nixos.org; `narinfo-cache-negative-ttl = 0` because the dev cache is often wiped.
  - Verified 2026-11-30 on worker-2: `findmnt /nix/store` is the overlay on `/dev/vdb` (erofs); `nix-store --realise` of `hello-python-0.1.0` was copied from `http://10.0.2.2:8081/public`; the worker polled the control plane.
  - A deploy needs the CI to push the deployment's whole closure ([decisions/ci-deploy-push-scope.md](../decisions/ci-deploy-push-scope.md)), done 2026-11-30. A full deploy onto an isolated worker has not been rerun since.
- **`vmRuntimeDir = /var/lib/procurator-worker/run`:** on disk, because every VM gets a 1.3 GB root disk copy; `/run` is RAM.
- **Forwarded ports** (worker `n`):
  - 19530+n: journal gateway.
  - 18000+n: socat inside the VM to the first VM, `10.0.0.2:8000`.
  - 2222+n: ssh as root, password `dev`.
- **Disks, never in `/tmp`:** an 8 GB tmpfs filled up twice.
  - `~/.local/state/procurator/dev-worker-<n>.qcow2`: the store overlay and the VMs' root disk copies (`diskMiB`, sparse; created once, so a new size needs the file deleted).
  - `~/.local/state/procurator/dev-worker-<n>/`: QEMU's `$TMPDIR` (the wrapper sets `USE_TMPDIR=1`). The run script rebuilds the store image there (about 2.2 GB) on every boot.
- **Inventory:** `dev/control-plane.toml` declares `worker-1` to `worker-3`. A worker the control plane doesn't declare still polls, and gets an empty assignment. Placement is the deployment's `worker` field.

## 3. The dev cluster: `checks.nixos-dev-cluster` / `nix run .#dev-cluster`

- **Files:** `nix/tests/dev-cluster/{default,app}.nix`. Topology and test steps: plan `plans/system-model.md` T13.
- **Store:** worker1 uses `useNixStoreImage = true` (its own store, so it must substitute from the monolith's cache) with `writableStore = true` and `writableStoreUseTmpfs = false`. With only the image, the store was a read-only bind mount (`writableStore` defaults to `mountHostNixStore`), and the daemon failed on `/nix/store/.links`.
- **KVM in the sandbox:** `/dev/kvm` is `root:kvm 0660` and the nixbld users aren't in `kvm`, so the sandboxed check runs under TCG.
  - With KVM: `nix build .#checks.x86_64-linux.nixos-dev-cluster.driver`, then run `bin/nixos-test-driver` with `TMPDIR=/var/tmp/pcr-dev-cluster-<uid>`.
  - Nix's build dir is `/nix/var/nix/builds`, because `/var/tmp` is refused as world-writable.
- **State (2026-12-01):** passes with KVM (driver outside the sandbox), 231 s: the app is a format 2 system (`app.nix`, mkSystem); the CI deploys its release, worker1 boots it, the ingress serves `hello.prod.hello.apps.test` and counts requests, repohub shows the check `passing`, the request count and the guest's logs, and the console sees the VM.
- **In the sandbox** (`nix build .#checks…nixos-dev-cluster`) the CI step passes but nested KVM refuses `KVM_CREATE_VM` (EPERM), so the worker can't boot the VM; the worker now says so (cloud-hypervisor's stderr is in the error).

## Gotchas met while running these

- **Two toolchains:** the dev shell (rustup) runs a newer rustc and clippy than nixpkgs (1.100 vs 1.99 on 2026-12-01), and the packages and `checks.rust-lints` use nixpkgs'. Code must build on the older one (no `Option::map_or_default`); an `allow` of a lint the older clippy lacks needs `unknown_lints` too. Run `nix build .#checks.x86_64-linux.rust-lints` before calling lints clean.
- **Leftover processes:** a leftover monolith or console from an earlier run keeps its ports, and the next start fails with `Address already in use`. Check before starting.
- **Deleted state, running process:** a process whose SQLite file was deleted keeps serving the unlinked inode: writes fail as read-only, or show stale data.
- **Killing by pattern:** `pkill -f` with a pattern that matches the calling shell kills the shell. Use `pgrep -x <comm>`, or PIDs.
- **Processes started by agents:** processes started from a background agent task are killed when the task ends. Use `setsid -f` for ones that must outlive it.
