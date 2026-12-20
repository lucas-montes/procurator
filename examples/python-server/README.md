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

## Test it manually on the dev host

The host services (control plane, cache, worker-1, console) come from `~/.dotfiles/services/procurator.nix`, with `procurator` locked to a revision that has this example's schema (3). `pcr-test` is devtools; every command below runs from the repository root.

### 1. Host config (once)

Add to `services.procurator` in `~/.dotfiles/services/procurator.nix`, then rebuild and switch:

```nix
# Required: `hello` is tagged `internal-api`; publishing refuses a tag the
# cluster does not define.
facts.tags.internal-api = { protocol = "http"; auth = "jwt"; };

# Optional, for the `caller` VM: VMs reach the ingress through the bridge,
# so it must not listen on loopback only. Without it, `hello` still works
# from the host; `caller` only logs connection errors.
worker.settings.ingress.listen_addr = "0.0.0.0:18100";
```

Check that the control plane sees the worker and the tag:

```sh
cargo build -p devtools
./target/debug/pcr-test cp status          # worker-1 healthy=true
./target/debug/pcr-test cp plan ./examples/python-server#procuratorDeployment
#   worker-1: create vm caller.dev.python-server (added)
#   worker-1: create vm hello.dev.python-server (added)
```

`cp plan` builds the deployment file and publishes nothing. `service … lists tag internal-api, which the cluster does not define` means step 1 is not switched in yet.

### 2. Publish

```sh
# A write token for the cache, in ~/.config/nix/netrc (mode 0600); the
# admin token defaults to the dev one, `dev-admin-token`.
./target/debug/pcr-test cp cache-token dev-me

# Builds the flake, copies the closure to http://127.0.0.1:8081/public,
# publishes the store path: "published python-server/dev generation 1".
./target/debug/pcr-test cp publish ./examples/python-server#procuratorDeployment --netrc ~/.config/nix/netrc

# Repeat until convergence=100% and both VMs show `running`.
./target/debug/pcr-test cp status
```

### 3. Check

```sh
# The app, through the worker ingress.
curl -H 'Host: hello.dev.python-server.apps.local' http://127.0.0.1:18100/health   # {"status": "ok"}
curl -H 'Host: hello.dev.python-server.apps.local' http://127.0.0.1:18100/

# The worker directly (its RPC, 127.0.0.1:7100).
./target/debug/pcr-test worker list
./target/debug/pcr-test worker logs hello.dev.python-server --service hello
./target/debug/pcr-test worker logs caller.dev.python-server --service caller
#   declared hello.dev.python-server: 200
#   undeclared nothing.dev.python-server: 403      (needs the optional ingress line)

# History and events.
./target/debug/pcr-test cp generations python-server dev
./target/debug/pcr-test cp events
journalctl -u procurator-control-plane -u procurator-worker -f
```

The console (`http://127.0.0.1:8095`) shows, in the Topology view, the project `python-server/dev` with the apps `hello` and `caller` next to the Platform group (console, control plane, workers). With the optional ingress line, it also shows the call link `caller → hello` with its request rate. The VMs view and the Physical view (bottom bar) show each VM on worker-1.

### 4. Change and publish again

Edit `flake.nix`, then run `cp plan` (the steps) and `cp publish` (the same commands as step 2):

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

- 2026-12-20, against a scratch control plane and cache built from this tree (no worker): `cp plan` lists the two creates; `cp cache-token`, `cp publish` (generation 1) and `cp status` work. Against the dev host, `cp plan` stops at the undefined `internal-api` tag until step 1 is switched in.
- Not yet: the VMs starting on worker-1 and the checks of step 3 and 4 (R01 of `context/plans/deploy-and-atlas.md`).
