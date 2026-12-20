# Local development: the platform on one machine

Control plane, cache, console and worker-1 run on the host; worker-2 runs in QEMU as a separate machine. Decision: [../decisions/cp-worker-separate.md](../decisions/cp-worker-separate.md). Tool reference and scenario: [devtools/README.md](../../devtools/README.md) (`pcr-test worker …` talks to a worker directly, `pcr-test cp …` to the control plane). End-to-end run in progress: [../plans/deploy-and-atlas.md](../plans/deploy-and-atlas.md).

## Where things run

| What | How | Config |
|---|---|---|
| control plane `127.0.0.1:7001`, cache `127.0.0.1:8081/public`, console `127.0.0.1:8095`, `vmm` bridge `br0` | NixOS services on the host | `~/.dotfiles/services/procurator.nix` (the user rebuilds; it pins this repo in `~/.dotfiles/flake.lock`) |
| worker-1: RPC `:7100`, ingress `:18100`, proxy `:8443` | NixOS unit `procurator-worker` on the host, shares the host store | same file |
| worker-2 | QEMU VM, `nix run .#worker` (`nix/dev/qemu-worker.nix`), own store and own `br0` | the NixOS worker module |

```
host                                               QEMU VM: worker-2
 control plane :7001          ◄─────────────────── 10.0.2.2:7001 (register, heartbeat)
 cache :8081/public           ◄─────────────────── substitutes http://10.0.2.2:8081/public
 worker-1 (procurator-worker)                       worker RPC :7100       → host :7102
 console :8095                                      ingress    :18100      → host :18102
   journal_local: control plane, worker-1           journal-gatewayd :19531 → host :19532
   journal_gateway 127.0.0.1:19532: worker-2        ssh :22 (root, `dev`)  → host :2222
```

- **Inventory:** `worker-1` and `worker-2` in the control plane's `workers`. The console's worker-2 log source fails while the QEMU VM is down.
- **worker-2 is another machine:** everything it runs comes through the cache. Substituters: the host cache first, then cache.nixos.org, `narinfo-cache-negative-ttl = 0`. The cache signs with the throwaway `cache/cache-private.pem`; worker-2 trusts `cache/cache-public.pem` (dev only).
- **Requests:** `curl -H 'Host: <host>.apps.local' 127.0.0.1:18100/` (worker-1) or `:18102` (worker-2). Each worker routes only to its own VMs. `dnsWildcardDomain` can resolve `*.worker.local`.
- **Publish:** `nix build` the project's `procuratorDeployment`, push it to the cache, publish the store path (steps in `examples/python-server/README.md`).

## Lessons
- **One toolchain:** the dev shell and the crane builds both use
  rust-overlay's `rust-bin.stable.latest` (`flake.nix`), so `cargo clippy`
  in the dev shell matches what Nix builds. Bumping it is `nix flake update
  rust-overlay`.
- **Nested KVM for a worker in QEMU:** the host needs
  `/sys/module/kvm_{intel,amd}/parameters/nested` = `Y`/`1`, and QEMU needs
  `-cpu max`.
- **A QEMU worker with its own store:**
  - `useNixStoreImage = true`, `writableStore = true`,
    `writableStoreUseTmpfs = false`, `mountHostNixStore = false`. With
    only the image, the store was a read-only bind mount, and the daemon
    failed on `/nix/store/.links`.
- **QEMU's disks never go in `/tmp`** (an 8 GB tmpfs filled up twice). Put
  the qcow2 and QEMU's `TMPDIR` under `~/.local/state/procurator/`.
- **The worker's VM runtime dir goes on disk, not `/run`** (`/run` is RAM).
- **Stale narinfo cache:** after the cache is wiped, Nix's narinfo cache
  still claims paths exist. `nix copy` needs
  `--option narinfo-cache-positive-ttl 0`.
- **Leftover processes:** a leftover process keeps its port, and the next
  start fails with `Address already in use`. A process whose SQLite file
  was deleted keeps serving the unlinked inode. Use `pgrep -x <comm>`, not
  `pkill -f` with a pattern that also matches the calling shell.
- **Processes started from a background agent task** die when the task
  ends. Use `setsid -f` for ones that must outlive it.
