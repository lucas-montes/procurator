# hello-python

A tiny Python HTTP service with everything Procurator needs, for trying
the whole loop as it works today: build, test, VM, CI, deploy (format 1).
Start here; for the worker see `../python-workload`, for the system model
`../shop`.

| File | What it is |
|------|------------|
| `src/hello/server.py` | The app (stdlib only): `GET /` greets, `GET /health` → `{"status":"ok"}` |
| `tests/` | pytest suite, run inside the package build |
| `service.nix` | The app as a NixOS service (port 8000) |
| `vm.nix` | The deployed VM: service + `procurator.vm` resources |
| `flake.nix` | Package, checks, `runVm`, `procuratorDeployment` |
| `procurator.nix` | CI config: all checks, deploy `main` |

Flake outputs:

- `packages.default`: the app; `apps.default` runs it on `:8000`.
- `checks`: `unit` (package build + pytest), `lint` (ruff), `vm-boot`
  (NixOS test: boots the service in QEMU and curls it; needs `kvm`).
- `packages.runVm` / `apps.runVm`: boots the deploy VM by hand on `br0`.
- `procuratorDeployment`: VM `hello-python` on `worker-1`.

## Procurator input

`flake.nix` takes `procurator` from GitHub because the CI evaluates with
`restrict-eval` and allows `github:` by default. That needs the libs this
uses (`mkVm` with `name`, `runner`) to be pushed. To build against this
checkout instead, add `--override-input procurator path:../..` to any
command below (it does not change `flake.lock`).

## Try it

```sh
# 1. the app on the host
nix run .                       # then: curl localhost:8000/
# 2. every check, as the CI would build them
nix flake check -L
# 3. the deploy VM on br0, no control plane or worker (needs root for the tap)
sudo nix run .#runVm            # then: curl 10.0.0.40:8000/
# 4. what a deploy would publish
cat "$(nix build --print-out-paths .#procuratorDeployment)"
```

Through the full loop (git push → CI → control plane → worker → VM), see
the local dev setup (`dev/`, not written yet).
