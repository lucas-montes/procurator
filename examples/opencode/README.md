# opencode

An opencode server as a Procurator service: one VM `opencode` on `worker-1`,
one service `opencode` (`opencode web` on port 4096) with git, curl and
python on its `PATH`. It is the example for the worker's public HTTPS proxy,
which forwards `https://<vm key>.<proxy base domain>/` to port 4096 of that
VM with a JWT (`worker/src/proxy/core.rs`). Its port is also routed through
the worker's ingress as `opencode.dev.opencode.<ingress domain>`.

Schema 3 (`context/specs/deployment-schema.md`), built with
`procurator.lib.<system>.service` and `.deployment` like
`examples/python-server`.

| Output | What it is |
|---|---|
| `packages.default` | `opencode-server`: opencode with its tools and a home in `/var/lib/opencode` |
| `procuratorDeployment` | `opencode/dev`: VM `opencode` (2 CPUs, 1024 MiB) on `worker-1` |

## Use it

From the repository root, on the dev host (`context/dev/local-dev.md`):

```sh
nix build ./examples/opencode#procuratorDeployment
./target/debug/pcr-test cp cache-token dev-me
./target/debug/pcr-test cp publish ./examples/opencode#procuratorDeployment --netrc ~/.config/nix/netrc
./target/debug/pcr-test cp status

# Through the ingress
curl -H 'Host: opencode.dev.opencode.apps.local' http://127.0.0.1:18100/

# Through the public proxy (mints the JWT from the worker's config)
./target/debug/pcr-test worker curl opencode.dev.opencode /
```

## Not carried over from the old VM
The old example was a whole NixOS VM (`vm.nix`, `mkVm`, format 1). Schema 3
runs services on the shared base image, so these went away:
- SSH with a root password and key;
- the DNS allow-list (`dnsFilter`) and `test.py`, which checked it;
- files copied into the VM (`autonix`, `netest.sh`).
