# Directory

Users, groups, on-call and runbooks, platform-wide (decision D4/D4b in `decisions/console-atlas.md`). Read by the console (owners, on-call, runbook links) and incidents (the owner group's on-call).

Status: built. Source: platform config only; syncing from an identity provider (OIDC/LDAP) is later.

## Source and loading
- Declared in Nix: `services.procurator.directory` (`nix/modules/control-plane.nix`). The module writes it as JSON (`procurator-directory.json`) and sets the control plane's `directory = "<store path>"`.
- The control plane reads it once at start (`control_plane/src/people/`). Any invalid entry stops startup with one error line (`Invalid directory`). The monolith's embedded control plane refuses to start the same way.
- A directory change restarts the control plane (`restartTriggers`); a config reload (SIGHUP) does not reread it.
- No `directory` in the config: an empty directory.

## Shape (JSON, snake_case like the config)
```json
{
  "users": [{ "id": "ana", "name": "Ana", "contacts": [{ "kind": "email", "value": "ana@example.org" }] }],
  "groups": [{
    "id": "payments", "name": "Payments",
    "members": ["ana"],               // user ids
    "groups": ["platform"],           // nested groups: their members belong too
    "on_call": { "users": ["ana", "bo"], "rotation": { "start": 1797638400, "shift_hours": 168 } },
    "runbooks": [{ "title": "Payments down", "url": "https://…" }]
  }]
}
```
- `contacts`, `members`, `groups`, `runbooks` default to empty; `on_call` and `rotation` are optional. Unknown fields are refused.
- **On-call:** without `rotation`, everyone in `on_call.users` answers. With it, one user per shift of `shift_hours`, in list order, the first shift starting at `start` (Unix seconds); before `start`, the first user.

## Validation (startup fails on the first)
- blank or duplicate user or group id;
- a member or on-call user that is not a declared user;
- a nested group that is not declared, or a group that contains itself through nesting;
- a rotation with no users or `shift_hours = 0`;
- a runbook URL not starting with `http://` or `https://`.

## Read
`Master.getDirectory() -> Directory`: users with contacts; each group with its declared `members` and `groups`, `everyone` (members of it and its nested groups, each once), the declared `onCall`, `rotationStart` and `shiftHours` (0: no rotation), `onCallNow` at the time of the call, and `runbooks`. `pcr-test cp directory` prints it.
