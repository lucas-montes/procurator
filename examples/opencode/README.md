# python-workload

An opencode VM for testing the worker: VM creation over its Cap'n Proto RPC,
networking on `br0`, the DNS allow-list, and the public HTTPS proxy that
forwards `https://<vm-id>.worker.local:8443` to opencode on port 4096
(`worker/src/proxy/core.rs`). Not an app to deploy through CI: it has no
checks and no `procurator.nix`.

| File | What it is |
|------|------------|
| `vm.nix` | The VM: opencode server on 4096, SSH (root, password `nixos`), curl/git/python/tmux, DNS limited to github.com, pypi.org, google.com, opencode.ai |
| `test.py` | Copied to `/root/test.py`: checks an allowed domain answers and a blocked one does not (`RESULT:PASS`/`FAIL` on the serial log) |
| `flake.nix` | Boot artifacts, a store-image variant, `runVm`, `procuratorDeployment` |

Flake outputs:

- `packages.artifacts`: `vmlinux`, `initrd`, `cmdline`, `rootfs.img` (full
  root disk), what `worker-test create` reads from `./result`.
- `packages.storeArtifacts`, `packages.runner`: the same VM booted from a
  shared read-only store image with a writable overlay and a 1 GiB volume
  at `/var/lib/data`.
- `packages.runVm` / `apps.runVm`: boots the store-image VM on `br0` as
  `tap69`, `10.0.0.33`.
- `procuratorDeployment`: VM `python-workload` on `worker-1` (format 1).

## Use it

All commands from the repository root.

```sh
# Boot it by hand (root for the tap), then log in or test
sudo nix run ./examples/python-workload#runVm
ssh root@10.0.0.33                 # password: nixos
#   inside: bash /root/netest.sh   python3 /root/test.py

# Through the worker: terminal 1 runs the worker (sudo, generates dev TLS)
nix run .#dev-worker-host
# terminal 2: build the artifacts into ./result, then call the worker
nix build ./examples/python-workload#artifacts
nix run .#worker-test -- create
nix run .#worker-test -- list
nix run .#worker-curl -- <vm-id> /doc        # opencode through the proxy
nix run .#worker-test -- delete --id <vm-id>
```

The VM's `vm-state/` (disk copy, volume) stays in the directory you ran
`runVm` from; delete it to start fresh.
