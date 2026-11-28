# shop (experimental)

The system model on a real app: an online shop's whole system written once
with `procurator.libs.<system>.mkSystem` (`nix/lib/system/`), instead of one
NixOS VM per service by hand. Spec: `context/specs/system-model.md`
("Prototype findings" lists what using it taught us).

Not part of the CI/deploy loop yet: no `procurator.nix`, and releases
(format 2) are not read by the CI or the control plane.

| File | What it is |
|------|------------|
| `shop/api.py` | HTTP API; `GET /health` checks postgres, redis, the uploads volume and the secret |
| `shop/worker.py` | Background worker using redis and postgres |
| `shop/migrate.py` | One-shot migration, ordered before its dependents |
| `procurator/api.nix`, `worker.nix` | The app services: command, packages, ports, volumes, secrets, env |
| `procurator/db.nix`, `cache.nix` | postgres 16 and redis as ready-made services |
| `procurator/default.nix` | Imports the above and places every service in one VM, `vms.all` |

What `mkSystem` gives: references between files
(`config.services.db.host`, `.ports.<p>.port`), ports assigned by Nix
(20000+), names `<svc>.<env>.shop.internal` in the VM's `/etc/hosts`,
volumes from services (`api-uploads`, `db-data`), and every schema error
reported at once.

## Use it

From the repository root:

```sh
# Validate the definitions (fails on invalid declarations)
nix build ./examples/shop#check

# Boot the local environment's `all` VM: no network, only /dev/kvm needed
STATE_DIR=./shop-state SERIAL=file=shop-serial.log \
  nix run ./examples/shop#all
# watch the services come up
tail -f shop-serial.log
```

Only one VM works for now: splitting the services across VMs needs
networking between them, which the model does not wire yet. Delete
`STATE_DIR` to drop postgres's data.
