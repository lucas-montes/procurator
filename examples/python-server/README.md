# hello-python

A small Python HTTP service: `GET /` greets, `GET /health` returns `{"status": "ok"}`.

| File | What it is |
|------|------------|
| `src/hello/server.py` | The app (stdlib only). Reads `--config <file>` (JSON: `port`, `name`) and rereads it on SIGHUP; reports whether systemd gave it the `token` credential |
| `src/hello/caller.py` | `hello-caller` (stdlib only): every `interval` s, GETs `/` through the worker ingress (at the VM's gateway, `ingress_port`) for each host in `calls` and for the `undeclared` one, and prints each status |
| `tests/` | pytest suite, run during the package build |
| `flake.nix` | The outputs below |

## Outputs

- `packages.default`: the app.
- `apps.default`: runs the app (`nix run . -- --config <file>`).
- `procuratorDeployment`: the deployment file (schema 3) of `python-server/dev`, built with `procurator.lib.<system>.service` and `.deployment`: two VMs on `worker-1`: `hello` (1 CPU, 512 MiB) running the service `hello` (port `http` 8000, routed, health `/health`, settings reloaded with SIGHUP), and `caller` (1 CPU, 256 MiB) running `caller`, which declares a call to `hello.dev.python-server` port `http` and also calls `nothing.dev.python-server` without declaring it. Its journal (`worker logs caller.dev.python-server --service caller`) should show `declared hello.dev.python-server: 200` and `undeclared nothing.dev.python-server: 403`; the atlas shows the call link from `caller` to `hello` with its counts. Calls need the worker ingress to listen where the VM can reach it (the bridge, e.g. `0.0.0.0:18100`), not `127.0.0.1`. The service `hello` is tagged `internal-api` and declares `owner = "platform"` and `data = ["greetings"]`: the cluster must define the tag (`services.procurator.facts.tags.internal-api = { protocol = "http"; auth = "jwt"; };`) or publishing is refused, and with a directory configured, `platform` must be one of its groups. The CI deploys it from the deploy branch.

## Deploy with devtools

```sh
cd examples/python-server
cargo run -p devtools -- cp cache-token dev-me                       # netrc for the cache
cargo run -p devtools -- cp plan .#procuratorDeployment              # what publishing would do
cargo run -p devtools -- cp publish .#procuratorDeployment --netrc ~/.config/nix/netrc
cargo run -p devtools -- cp status                                   # wait for convergence=100%
curl -H 'Host: hello.dev.python-server.apps.local' http://127.0.0.1:18100/health
```

Then change `flake.nix` and publish again:

| Change | What the worker does |
|---|---|
| `settings.name` | Reloads the service (SIGHUP); `/` greets with the new name |
| The app's code | Restarts the service only |
| `cpus`, `memoryMiB` | Resizes the VM live, up to the worker's hotplug ceiling |
| The route or `health` | Nothing restarts |
| `secrets = ["token"]` (value in the worker's `secrets_file`) | Restarts the service; `/` says `"token": "set"` |
| `worker = "worker-2"` | Creates the VM there, then deletes it on worker-1 |

`cp generations python-server dev`, `cp diff python-server dev <from> <to>` and `cp rollback python-server dev <generation>` read and move the scope's history. `worker logs hello.dev.python-server --service hello` shows the app's lines.

## Verified

Not yet: the run above against a cluster built from this tree is R01 of `context/plans/deploy-and-atlas.md`, which records the commands and outputs here with the date.
