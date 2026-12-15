# hello-python

A small Python HTTP service: `GET /` greets, `GET /health` returns `{"status": "ok"}`.

| File | What it is |
|------|------------|
| `src/hello/server.py` | The app (stdlib only) |
| `tests/` | pytest suite, run during the package build |
| `service.nix` | The app as a NixOS service on port 8000 |
| `vm.nix` | The VM: the service and the hostname |
| `flake.nix` | The outputs below |

## Outputs

- `packages.default`: the app.
- `apps.default`: runs the app on port 8000.
- `packages.vm-image`: the VM image directory (`kernel`, `initrd`, `rootfs.img`, `cmdline`), built with `procurator.lib.<system>.vmImage`.
- `packages.spec`: the deployment JSON for `pcr-test cp publish`, generated from `vms` in `flake.nix`.

## Deploy to a local worker

The deployment is declared in `flake.nix` (`vms`): each VM's worker, resources and routes. `packages.spec` generates the JSON that `pcr-test cp publish` reads, so the spec is never edited by hand.

```sh
cd examples/python-server
nix build .#spec -o spec                 # the JSON, with the VM images' store paths
cargo run -p devtools -- cp cache-token dev-me
cargo run -p devtools -- cp publish spec --netrc ~/.config/nix/netrc
cargo run -p devtools -- worker list
curl -H 'Host: hello.apps.local' http://127.0.0.1:18100/health   # {"status": "ok"}
```

Notes:
- `worker` is static for now (`worker-1`). Labels-based placement is a later section.
- `host` is the name before the worker's ingress domain (`apps.local`), so the request's `Host` is `hello.apps.local`.
- A VM's routes are set when it is created. To change them, publish under a new VM id (see `devtools/README.md`, known limits).
- To remove the VM, publish a generation with `"vms": []`: write `{"commit":"clean","intent":"remove","vms":[]}` to a file and publish it.
