# Plan: the platform on one machine (control plane + cache + 2 workers + console)

The user, 2026-12-04: rebuild the platform's Nix after deleting the old `nix/`, `dev/` and examples. Run one control plane and two workers on the user's machine with the console. Then deploy the python server through the control plane and send requests to it. The manual-test tools move to their own crate.

## Scope
- **Platform only:** the config for the control plane, cache, workers and console. It is separate from a project's infra (project infra and workloads are a later plan).
- **Where things run:**

  | What | How | Config source |
  |---|---|---|
  | control plane, cache, console, `vmm` bridge (`br0`) | NixOS services on the host | `~/.dotfiles/services/procurator.nix` (the user applies it) |
  | worker-1 | host, `nix run .#worker-1` (a bash script) | `nix/modules/worker/config.nix` |
  | worker-2 | QEMU VM, `nix run .#qemu-worker` | the NixOS worker module |

- **worker-2 is a different machine.** It has its own Nix store (no share with the host) and its own `br0`. Everything it runs arrives through the **cache**, as it would on a remote server. worker-1 shares the host's store, so it finds the paths locally.
- **Same worker config everywhere:** the NixOS module and the host script both start from `nix/modules/worker/config.nix`. The host script runs the worker as a transient unit with `sudo systemd-run`, so worker-1 logs to the journal like a NixOS unit would.
- **Out:**
  - CI and repohub: their modules stay on disk, not imported;
  - HA;
  - auth between workers and the control plane;
  - project infra;
  - a load balancer in front of several workers' ingresses.

## Layout

```
host (luctop)                                        QEMU VM: worker-2 (own store, own br0)
 procurator-control-plane 0.0.0.0:7001     ◄───────── polls 10.0.2.2:7001
 procurator-cache         0.0.0.0:8081/public ◄────── substitutes http://10.0.2.2:8081/public
 procurator-worker-1 (systemd-run)                    worker RPC :7100        → host :7102
   RPC :7100, ingress :18100, br0 10.0.0.1/8          ingress    :18100       → host :18102
 procurator-console 127.0.0.1:8095                    journal-gatewayd :19531 → host :19532
   journal_local: control plane, worker-1             ssh :22                 → host :2222
   journal_gateway http://127.0.0.1:19532: worker-2
```

- **Inventory:** `worker-1` and `worker-2`, in the control plane's `workers` (set in the dotfiles).
- **QEMU networking:** user networking. No root and no host changes: the host is `10.0.2.2` inside the VM, and ports are forwarded to localhost.

## How a deploy reaches each worker

```mermaid
sequenceDiagram
  participant U as pcr-test cp publish
  participant C as cache (host :8081)
  participant P as control plane (:7001)
  participant W1 as worker-1 (host store)
  participant W2 as worker-2 (own store)
  W1->>P: register (its Worker capability), then heartbeat
  W2->>P: register, then heartbeat
  U->>U: nix build procuratorDeployment (closure in the host store)
  U->>C: nix copy --to http://127.0.0.1:8081/public (write token)
  U->>P: publish(store path): the scope's next generation
  P->>W1: execute(createVm …) for its VMs
  W1->>W1: paths already in the store, boot
  P->>W2: execute(createVm …) for its VMs
  W2->>C: nix-store --realise (substitute the closure)
  W2->>W2: boot
```

- **The push always happens,** even when every VM is on worker-1. The tool
  doesn't guess which workers share a store; a push of paths the cache
  already has costs a few narinfo requests.
- **Signing:** the cache signs with the throwaway dev key `cache/cache-private.pem`.
  worker-2 trusts `cache/cache-public.pem`. Both are for dev only, and the
  README says so.
- **worker-2's substituters:** `http://10.0.2.2:8081/public` first, then
  cache.nixos.org (for anything we didn't push), with
  `narinfo-cache-negative-ttl = 0`, because the dev cache is often wiped.
- The worker already substitutes missing boot files (`substitute` in
  `worker/src/ch/factory.rs`, `nix-store --realise`). Nothing changes in Rust.

## How requests reach the python server

The worker's ingress already exists (`worker/src/ingress/`). A request whose
`Host` is `<host>.<ingress domain>` goes to `port` on the VM and is counted
per path. Routes come with each VM in the spec (`VmSpec.routes`:
`{ host, service, port }`, `commands/schema/common.capnp`).

- **Route for the example:**
  `{ host = "hello.dev.python-server"; service = "hello"; port = 8000; }`.
  Each worker's ingress domain is `apps.local`.
- **Path of a request:** client → that worker's ingress → the VM's IP on
  that worker's `br0` → `:8000`.
  - worker-1: `curl -H 'Host: hello.dev.python-server.apps.local' 127.0.0.1:18100/`.
  - worker-2: the same request on `127.0.0.1:18102`. QEMU forwards it to
    the ingress inside the VM, which reaches the nested VM on its own
    `br0`.
- **Hostnames instead of `-H`:** the `vmm` module's `dnsWildcardDomain`
  (dnsmasq) can resolve `*.apps.local` to 127.0.0.1. Then
  `curl http://hello.dev.python-server.apps.local:18100/` works too. This is
  optional.
- **What the console and the tools show for requests:**
  - counts per path, from the ingress (`RunningVm.requests`);
  - the guest's journal through `pcr-test worker logs` (the guest agent,
    `nix/lib/vm/guest-agent.nix`);
  - health from a check inside the guest (`RunningVm.health`). The deleted
    `nix/lib/system/vm.nix` used to log it; T12 brings back only that part.
- **Direct access for debugging** (no ingress):
  - worker-1's VM by IP from the host (`10.0.0.x:8000` on `br0`);
  - worker-2's VM through `pcr-test worker --addr 127.0.0.1:7102 curl <vm-id> /`.
    This goes through the worker's TLS proxy, which replaces the deleted
    `worker-curl` script.
- **Several workers serving one host:** each worker only routes to its own
  VMs. The same host on both workers means two separate entry points
  (18100, 18102). A front load balancer over the workers' ingresses is out
  of scope, and noted for the project infra plan.

## Tasks

### Step 1: platform up

- [x] T01: `Context and decision` (status:done, 2026-12-05)
  - Wrote `context/decisions/cp-worker-separate.md`:
    - separate binaries and roles;
    - a control plane never runs workloads;
    - platform config is separate from project infra;
    - one manual-test CLI, `pcr-test` (`worker` and `cp` subcommands), in `devtools/`;
    - the QEMU worker never shares the host store;
    - no worker or control-plane config changes for testing.
  - Indexed it in `decisions/README.md`.
  - **Deleted:**
    - `decisions/dev-worker-qemu.md`; its lessons moved to `dev/local-dev.md` and T07;
    - nine plans built on the removed code (user, 2026-12-05):
      - the completed `cache-hexagonal-rewrite`, `ci-service`,
        `control-plane-pull-assignments`, `control-plane-web-console`,
        `observability-ui`, `worker-opencode-public-proxy` and
        `worker-proxy-subdomain-hyper1`;
      - the active `system-model` and `manual-flow-test`.
  - **Rewrote:**
    - `context-map.md`: Current Work, and the `nix/` and `examples/` codebase map;
    - `overview.md`: current focus;
    - `dev/local-dev.md`: a stub plus the lessons kept from the old setup;
    - `decisions/dev-configs.md`: the `dev/` part.
  - **Fixed stale references in:** `console/console.md`,
    `worker/{ingress,public-proxy,pull-reconcile}.md`,
    `control-plane/node-state.md`, `specs/{ci-service,ci-isolation,observability-ui}.md`.
  - **`specs/system-model.md`:** added a banner saying its implementation
    was deleted and the spec is kept as design input for the
    project-infra plan.
  - Verification: grepping `context/` for the deleted paths (`dev/*.toml`,
    `dev/worker.json`, dev-worker, dev-cluster, `nix/lib/{deployment,worker,mkVm,system/*,vmRunner,vmBoot}`,
    `nix/tests/`, `nix/flake/apps`, `nix/dev/worker-vm`, the old examples,
    the deleted plans) finds only:
    - "deleted 2026-12-04" notes;
    - the system-model spec under its banner;
    - this plan.

- [x] T02: `Describe the test scenario` (status:done, 2026-12-05)
  - Write `devtools/README.md` (the test CLI's crate; T11 adds the code
    around it) before any implementation. It's the
    script every later task is checked against, and the user runs it by
    hand at the end (T14).
  - Each step has: what to run (exact commands, nushell), what to expect
    (output, console page, log line), and where to look when it fails.
  - **Two parts, one subcommand each** of the single `pcr-test` CLI.
    - **Part A** tests a worker on its own: `pcr-test worker` talks to worker-1
      directly. worker-1 runs as usual, attached to the control plane, with
      no config change. A VM created by hand may be deleted when the control
      plane publishes a new generation, because the worker reconciles to its
      assignment (`worker/src/pull.rs`). That's accepted while testing: don't
      publish during part A.
    - **Part B** tests the control plane: `pcr-test cp` publishes, and the
      control plane drives the workers. In part B, `pcr-test worker` is used
      only to *look* (`read`, `list`, `logs`, `curl`), never to create or
      delete, because the control plane owns the VMs there.
  - **Part A, the worker directly** (worker-1, `nix run .#worker-1`):
    1. **Clean start:** nothing on 7100 or 18100; nested KVM on; `br0` up
       at 10.0.0.1.
    2. **Worker up:** `pcr-test worker read` shows `worker-1`, healthy, with no
       VMs.
    3. **Create:** `pcr-test worker create --image <python server image> --id hello-a`;
       `pcr-test worker list` shows it running with an IP on `br0`.
    4. **Talk to it:**
       - `curl <vm-ip>:8000/` and `/health` from the host;
       - `pcr-test worker curl hello-a /` through the TLS proxy;
       - `pcr-test worker logs hello-a` shows the guest's journal, including
         the health check lines.
    5. **Lifecycle:** `pause` stops the replies, `resume` brings them back,
       and `delete` removes the VM, its tap and its IP.
    6. **Stop the worker:** `nix run .#worker-1 -- stop`. Nothing is left
       running (no cloud-hypervisor process, no tap).
  - **Part B, through the control plane** (worker-1 attached, worker-2 in QEMU):
    7. **Clean start:**
       - nothing listening on 7001, 7100, 7102, 8081, 8095, 18100, 18102,
         19532, 2222;
       - optionally delete worker-1's state and the worker-2 qcow2.
    8. **Platform up:**
       - the host services are active (control plane, cache, console);
       - `nix run .#worker-1`;
       - `nix run .#qemu-worker`;
       - `pcr-test cp status` and the console both show worker-1 and worker-2
         healthy, at generation 0 with no VMs.
    9. **worker-2 is a separate machine:** over ssh into it, `/nix/store`
       is its own, and a path that isn't in its store is substituted from
       the host cache.
    10. **First deploy:**
        - build the example, `pcr-test cp cache-token dev`, `pcr-test cp publish`;
        - `pcr-test cp status` shows generation 1;
        - `hello-1` runs on worker-1 right away;
        - `hello-2` on worker-2 starts only after it substitutes from the
          cache (watch the cache's hit counter);
        - both health checks show passing in `pcr-test cp status` and the
          console.
    11. **Requests:**
        - `GET /` and `GET /health` through both ingresses;
        - the `host` field differs between the two VMs;
        - the console's per-path request counts go up;
        - an unknown `Host` gets the ingress's 404;
        - looking with `pcr-test worker list` / `logs` on each worker
          (`--addr 127.0.0.1:7102` for worker-2) matches what `pcr-test cp status`
          says.
    12. **Redeploy:**
        - change the greeting (`HELLO_NAME`) and `pcr-test cp publish` again;
        - generation 2 in `pcr-test cp generations`;
        - both VMs replaced, and `/` shows the new greeting;
        - worker-2 substitutes only what changed.
    13. **The control plane owns the VMs:** a VM created by hand with
        `pcr-test worker create` on an attached worker is deleted at the next
        generation. Record this as expected behaviour.
    14. **Lose a worker:**
        - stop `qemu-worker`;
        - after `staleAfterMillis`, `pcr-test cp status` and the console mark
          worker-2 unhealthy;
        - worker-1 and `hello-1` keep serving;
        - restart the VM: worker-2 rejoins and its VM comes back at the
          current generation.
    15. **Restart the control plane** (`systemctl restart procurator-control-plane`):
        - the workers keep their VMs running;
        - record what `pcr-test cp status` shows for the generation. It's a
          known gap: the control plane keeps its state in memory only.
    16. **Remove the app:** `pcr-test cp publish` an empty spec (generation 3);
        both VMs stop, and the console shows no VMs.
    17. **Tear down:** stop everything, and list what to delete to start
        over.
  - Steps 13–15 record behaviour; they don't fix it. Anything unexpected
    becomes a finding in this plan's **Findings** table, for a follow-up
    task.
  - Done: `devtools/README.md` exists, is linked from `context-map.md`, and each
    implementation task names the scenario steps it makes pass.
  - Verified 2026-12-05: `devtools/README.md` has steps 1–17 with commands, expectations and where to look; `context-map.md` links it (Current Work); T03–T13 each carry a "Scenario steps" line, mirrored in the README's task table. Spec format for `publish` and the netrc path are left to T11.

- [x] T03: `Lean root flake` (status:done, 2026-12-05)
  - Scenario steps (`devtools/README.md`): all (every `nix run` and `nix build`).
  - The user, 2026-12-05: no `workspaceRoot.nix`; only `nixosModules` and the dev shell for now; drop `stack`; keep rust-overlay and crane; the shell lives in `flake.nix`, the packages in their own file and read from the Cargo.toml files; nixpkgs `nixos-26.11`, crane unpinned (the user's edit).
  - `flake.nix` now:
    - inputs: nixpkgs, rust-overlay (follows nixpkgs), crane, sce. `flake-utils` is gone.
    - **one toolchain:** `rust-bin.stable.latest` (with `rust-src`) for the dev shell and for crane (`overrideToolchain`).
    - **packages, not exported** (`nix/packages.nix`): one crane package per `workspace.members` entry of the root `Cargo.toml`, named after its `package.name`, sharing one `buildDepsOnly`. Source: crane's `commonCargoSources` plus `.capnp`/`.sql` files and the asset/template dirs.
    - `nixosModules.default`: imports `nix/modules` and sets `_module.args.procuratorPackages` to those packages for the host's system. No overlay.
    - `devShells.x86_64-linux.default`, inline.
  - Removed: `nix/flake/` (`packages.nix`, `shell.nix`; packages now in `nix/packages.nix`), the overlay, `libs`, `stack`, old apps, the dev cluster, every check.
  - Later tasks add outputs only when they need them: `apps.worker`, the QEMU worker (T06), the VM image builder (T10), `pcr-test` (T11).
  - Verified 2026-12-05: `nix flake show` lists `devShells.x86_64-linux.default` and `nixosModules.default`; `nix develop -c cargo --version` → 1.100.0; `procuratorPackages` evaluates to 11 packages (`worker` → `worker-0.1.0.drv`). No package was built (stopped by the user); the first build is T05/T08.

- [x] T04: `Worker module: options/service split, TOML config, shared launcher` (status:done, 2026-12-05)
  - Scenario steps (`devtools/README.md`): 2, 8.
  - The user, 2026-12-05: split options from the systemd logic; the worker reads TOML like the other services; drop the cluster-derived master address; pull stays (open questions in `decisions/cp-worker-separate.md`).
  - **Rust:** `worker/src/config.rs` parses TOML (`toml` 0.8) instead of JSON; its tests use TOML, and `parses_nix_rendered_shape_for_real_backend` mirrors the module's output.
  - **`nix/modules/worker/options.nix`** (plain module, readable with `lib.evalModules`):
    - `enable`, `package` (default `procuratorPackages.worker`), `devTls`;
    - `settings`: freeform TOML whose option names are the Rust fields; `worker_id` and `master_addr` required; RPC defaults to `127.0.0.1:7100` (no auth); `vmm.runtime_dir` defaults to `<state_dir>/run` (on disk); proxy TLS paths under `state_dir`;
    - read-only `configFile` (`pkgs.formats.toml`, nulls dropped) and `launcher`.
  - **`launcher.nix`:** `mkdir` of state and runtime dirs, a self-signed EC wildcard cert when `devTls` and none exists, `PATH` = coreutils + nix (+ openssl), `exec worker <configFile>`.
  - **`service.nix`:** user `procurator-worker` (groups kvm, netdev), tmpfiles for both dirs, the unit (`ExecStart` = launcher; capabilities, device allowlist, `ProtectSystem=strict`, `ReadWritePaths`), and the public-proxy-with-default-secret assertion. Dropped: `master`/`masterAddr`/`cluster.vms`, the `user`/`group` options, the `/run` name parsing, `ExecStartPre` chown, `with lib`.
  - `vmm.nix` declares the `netdev` group (it owns the udev rule).
  - Verified 2026-12-05:
    - `cargo test -p worker --lib config::` → 9 passed; `cargo clippy -p worker --all-targets -- -D warnings` clean; `cargo fmt` applied;
    - a `nixosSystem` with only `nix/modules/worker` evaluates `toplevel.drvPath`; its TOML equals the `lib.evalModules` one of `options.nix` alone except the overridden dev paths;
    - with the proxy on `0.0.0.0` and the default secret, the assertion fails as intended;
    - the dev launcher (`devTls = true`) builds (shellcheck passes).

- [x] T05: `NixOS modules: config, module, systemd unit` (status:done, 2026-12-06)
  - Scenario steps (`devtools/README.md`): 8, 9.
  - The user, 2026-12-06: as simple as possible: the config, a module the user configures, the systemd logic; no option per key; no defaults in Rust. Replaces T04's options/service/launcher split.
  - **Every module** (`worker/`, `control-plane.nix`, `console.nix`, `cache.nix`) has:
    - a plain attrset of default config, in the TOML's own keys (the worker's is `worker/config.nix`, so T06 can import it);
    - three options: `enable`, `package` (no default; `nixosModules.default` sets it to the flake's `packages`), `settings` (`pkgs.formats.toml` type, merged over the defaults);
    - the systemd unit; state in `StateDirectory`.
  - **Rust:** no `#[serde(default)]` in the four services' config structs. Only `Option` fields may be absent (`ingress`, `metrics`, a worker entry's `addr`, `repohub_url`, `admin_token_sha256`). Exception: the `[log]` section (`logging.rs`), read before the config is validated.
  - **No default, the user sets them:** worker `worker_id`, `master_addr`, `proxy.jwt_hs256_secret`; control plane `addr`; console `sources`; cache `caches.<name>.{visibility,sign_key_file}`.
  - **Gone:** the worker launcher and `devTls`, the default JWT secret and its assertion, `cluster.vms`, peers, the `role` envelope, the cache's `openFirewall`/`user`/`group`/`extraArgs`. A watched remote host sets NixOS' own `services.journald.gateway.enable`.
  - Checks are at startup: a missing or mistyped value is a Rust parse error in the journal, not an eval error.
  - Verified 2026-12-06: a `nixosSystem` with the four services evaluates `toplevel.drvPath`; all four binaries load the rendered TOMLs (ports and paths moved to a scratch dir); tests of the four crates pass, clippy `-D warnings` and `cargo fmt --check` clean.

- [x] T06: `nix run .#worker: boot a worker in QEMU` (status:done, 2026-12-13)
  - `apps.<system>.worker` builds and boots a QEMU VM running worker-2. Nothing else needs to be set up.
  - `nix/dev/qemu-worker.nix`: a NixOS VM (nixpkgs' `qemu-vm.nix`) with the worker and `vmm` (`br0` inside the VM, NAT out through `eth0`) modules, and `services.journald.gateway.enable` with port 19531 open.
  - Settings:
    - `settings.worker_id = "worker-2"`, `settings.master_addr = "10.0.2.2:7001"`, `settings.rpc_listen_addr = "0.0.0.0:7100"` (QEMU's port forward reaches the guest's eth0, not its loopback);
    - a throwaway `settings.proxy.jwt_hs256_secret`, and a self-signed certificate created before the worker starts;
    - ingress `0.0.0.0:18100` (domain `apps.local`);
    - nested KVM (`-cpu max`).
  - **Own store, nothing shared with the host:**
    - `virtualisation.mountHostNixStore = false` and `useNixStoreImage = true`, with a writable store on the qcow2 (`writableStoreUseTmpfs = false`; lessons in the old `dev/local-dev.md` §2–3);
    - substituters as described in "How a deploy reaches each worker";
    - qcow2 at `~/.local/state/procurator/worker-2.qcow2`, and QEMU's `TMPDIR` under `~/.local/state/procurator/worker-2/`, never `/tmp`.
  - Forwards 7102 → 7100, 18102 → 18100, 19532 → 19531, 2222 → 22 (ssh, root/`dev`).
  - Reference: `git show 0db67dd~1:nix/dev/worker-vm.nix`, simplified (one worker, no index arithmetic).
  - Done: `nix run .#worker` boots the VM and its worker starts. Evidence: the VM reaches its login prompt, and the journal gateway on 19532 shows `procurator-worker.service` polling and reconciling every second, with heartbeats pushed.

- [x] T07: `Verify the QEMU worker` (status:done, 2026-12-13)
  - Scenario steps (`devtools/README.md`): 8, 9, 14, 17.
  - Done:
    - its worker polls the control plane;
    - `findmnt /nix/store` inside shows its own store, not a host share;
    - `nix-store --realise` of a path pushed to the host cache substitutes from `10.0.2.2:8081`;
    - the forwards in T06 answer from the host.
    - Checked 2026-12-13: the worker is active; `/nix/store` is the VM overlay; ports 7102, 18102, 19532, 2222 open; ingress answers 404 for an unknown host (no app deployed).
    - Substitution, 2026-12-13: a path pushed to `public` from the host was realised in the VM from `http://10.0.2.2:8081/public`, signature checked against the repo dev key. The host cache now signs with that key (dotfiles `services/procurator.nix`, applied with `nixos-rebuild test`).

- [x] T08: `Host config in the dotfiles` (status:done, 2026-12-13)
  - Scenario steps (`devtools/README.md`): 1, 7, 8, 15.
  - `~/.dotfiles/services/procurator.nix`:
    - `control-plane` on `0.0.0.0:7001` with workers `worker-1` and `worker-2`, and metrics on;
    - `cache` on `0.0.0.0:8081`: cache `public` (public read, token write), the dev sign key, and the admin token `dev-admin-token` (its sha256 committed in plain sight: a throwaway test token, no secret handling);
    - `vmm` as today, optionally with `dnsWildcardDomain = "apps.local"`;
    - `console` with the local control plane, local `worker-1 → procurator-worker-1`, and the gateway `worker-2 → http://127.0.0.1:19532`.
  - Import `inputs.procurator.nixosModules.default` instead of `nixosModules.x86_64-linux.procurator` (luctop and lucver).
  - Everything goes in `<service>.settings`, in the TOML's keys: `control-plane.settings.workers = [ { id = "worker-1"; labels = [ ]; } … ]`; `metrics = { database; retention = [ { resolution_secs; keep_secs; } ]; }`; `console.settings.sources = [ { name; service; kind; unit; } … ]` (plus `url` for `journal_gateway`); `cache.settings.caches.public = { visibility; sign_key_file; }`.
  - Apply with `nixos-rebuild switch --flake ~/.dotfiles#luctop --override-input procurator path:/home/lucas/Projects/procurator`.
  - The user applies this; it's outside the repo.
  - Applied 2026-12-13 with nixos-rebuild test: the control plane was reloaded (systemd reload, no restart) and logged "worker inventory replaced" with 2 workers; the console at 127.0.0.1:8095 reports worker-1 and worker-2 healthy. The dotfiles change is not committed there.
  - Written 2026-12-13 (dotfiles `services/procurator.nix`, not committed there): worker-2 in the control plane and in the console (gateway 19532), metrics on. The luctop toplevel evaluates and the generated TOML is as above. Apply: `nixos-rebuild test --sudo --flake ~/.dotfiles#luctop`. The control plane should reload its inventory without restarting; that is the first live check of the reload path.
  - Done: `systemctl status procurator-control-plane procurator-cache procurator-console` shows all active.

- [x] T09: `Verify step 1` (status:done, 2026-12-13)
  - Scenario steps (`devtools/README.md`): 8.
  - The console at http://127.0.0.1:8095 shows worker-1 and worker-2 healthy, with poll and heartbeat traffic to the control plane.
  - `curl 127.0.0.1:8095/api/model` agrees.
  - The cache answers `GET /public/nix-cache-info`.
  - Record the evidence here.
  - Evidence, 2026-12-13: the console model at 127.0.0.1:8095/api/model lists worker-1 and worker-2 healthy, and all three sources (control plane, worker-1, worker-2 via the gateway) connected, with lines flowing (last line under 1 s old). The control plane log shows getAssignment polls and pushData heartbeats from both workers every few seconds. GET 127.0.0.1:8081/public/nix-cache-info returns 200. No deployment yet (generation 0): T10 onward deploy.


### Step 2: deploy the python server and send requests to it

- [x] T10: `VM image builder` (status:done, 2026-12-13)
  - Scenario steps (`devtools/README.md`): 3.
  - `nix/lib/vmImage.nix`: `lib.<system>.vmImage { modules }` → `{ kernel, initrd, disk, cmdline }`, in one output directory.
  - It's a slim copy of the deleted `mkVm.nix` (`git show 0db67dd~1:nix/lib/mkVm.nix`) with only the full root disk mode, reusing `nix/lib/vm/{base,disk-image,kernel-modules,guest-agent}.nix`.
  - Done: `nix build` of an image works, and so does booting it by hand on worker-1 (T11 `worker create`).
  - Evidence: `nix build .#packages.x86_64-linux.vm-image` builds `kernel`, `initrd`, `rootfs.img` (1.1 GB, sparse) and `cmdline` (with `init=`) in one directory. Booting is not checked yet: that is T11.
  - Booted by hand on worker-1 (2026-12-13, through `pcr-test worker create`): the VM started and its health check passed (`VM started successfully`, `health OK`). The worker deleted it about 1 s later, on its next poll (F3 in the Findings).
  - Built as `nix/lib/vmImage.nix`, exposed as `lib.<system>.vmImage`. `nix/lib/vm/base.nix` moved to the journald `settings` option, which the nixpkgs in use requires.

- [ ] T11: `Manual-test CLI: pcr-test` (status:in-progress, 2026-12-13)
  - Scenario steps (`devtools/README.md`): 2–5, 8, 10–16.
  - A new workspace crate `devtools/`, separate from `cli/`, with **one binary, `pcr-test`**, and two subcommand groups: `pcr-test worker` tests a worker directly (Cap'n Proto `Worker`, no control plane involved), and `pcr-test cp` tests the control plane (Cap'n Proto `Master`; the control plane then drives the workers). Connecting, table/JSON output and errors are shared between the two groups. The crate's `README.md` is the test scenario from T02; T11 adds a command reference to it.
  - Move `cli/worker/main.rs` there and remove the `pcr-worker-test` bin from `cli/Cargo.toml`.
  - **`pcr-test worker …`**, talking Cap'n Proto `Worker`:
    - `--addr` defaults to `127.0.0.1:7100`, or `PCR_WORKER_ADDR` (worker-2 is `127.0.0.1:7102`);
    - `read`, `list`, `create --image <dir> [--id <id>]` (the T10 output; `--id` sets `VmSpec.id`, otherwise the worker picks one), `delete`, `pause`, `resume` and `logs <id>` (`readLogs`);
    - `curl <vm-id> <path> [curl args]` through the worker's TLS proxy: it mints the HS256 JWT from the worker's config, replacing the deleted `worker-token`/`worker-curl` apps;
    - table output, or `--json`.
  - **`pcr-test cp …`**, talking Cap'n Proto `Master`:
    - `--addr` defaults to `127.0.0.1:7001`, `--cache` to `http://127.0.0.1:8081/public`, `--netrc` to the write token;
    - `status` (`getClusterStatus`);
    - `publish <spec.json>`: `nix copy` of every VM's closure to the cache, then `publishState` with generation + 1, carrying each VM's `routes`;
    - `generations`, `events`.
  - **`pcr-test cp cache-token <name>`:** mints a write token with the admin token (default `dev-admin-token`) (`POST /_api/v1/tokens`) and writes the netrc.
  - **Reuse, without duplicating:**
    - the client in `control_plane/src/server.rs` (`publish_state_request` near line 975);
    - the spec encoding in `control_plane/src/embedded.rs` (`DesiredVm`/`VmImage`);
    - `Route` in `commands/schema/common.capnp`.
    - Shared code moves into `control_plane` or `commands`.
  - Follow the CLAUDE.md rules: private fields, borrowing, no `pub(crate)`, built-in errors.
  - Done: `cargo test -p devtools`; `pcr-test --help` lists `worker` and `cp`; every `pcr-test worker` subcommand passes scenario part A, and every `pcr-test cp` subcommand passes part B.

- [ ] T12: `Health check inside the guest` (status:todo)
  - Scenario steps (`devtools/README.md`): 4, 10.
  - A small module in `nix/lib/vm/` (e.g. `health.nix`): a per-service systemd timer that runs the check (here `curl -fsS localhost:8000/health`) and logs the result as the journal fields the worker parses (`worker/src/guest/health.rs`, `channel.rs`).
  - Bring back only that part of the deleted `nix/lib/system/vm.nix`.
  - Done: `RunningVm.health` shows `hello: passing` in `pcr-test cp status` and the console.

- [ ] T13: `Example: python server through the control plane` (status:todo)
  - Scenario steps (`devtools/README.md`): 3, 4, 10–12, 16.
  - `examples/python-server/flake.nix`:
    - `packages.vm`: a `vmImage` of the server as a NixOS service on port 8000, reusing `service.nix`, with T12's check on `/health`;
    - `packages.spec`: `spec.json`, with VM `hello-1` on `worker-1` and `hello-2` on `worker-2`, each with route `{ host = "hello.dev.python-server"; service = "hello"; port = 8000; }`;
    - remove the stale `procurator.libs` and `vms` draft.
  - The README flow:
    - `nix build .#vm .#spec`;
    - `pcr-test cp cache-token dev`;
    - `pcr-test cp publish result-spec/spec.json`;
    - `pcr-test cp status` until both VMs are running and healthy (worker-2 is slower the first time: it substitutes from the cache);
    - send requests on both workers' ingresses (`-H 'Host: hello.dev.python-server.apps.local'` on `127.0.0.1:18100` and `:18102`), `GET /` and `GET /health`;
    - the console: generation 1, both VMs, request counts per path, health;
    - `pcr-test worker logs <id>`, plus the direct paths for debugging (VM IP on `br0`, `pcr-test worker curl`).
  - Done: `/` and `/health` answer through both ingresses, the console shows the requests, and the `host` field in the `/` reply differs between the two VMs.

- [ ] T14: `Validation and cleanup` (status:todo)
  - Run `nix flake show`, `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` (the dev shell has the same toolchain as the Nix builds) and `cargo test -p control_plane -p worker -p devtools -p cli`.
  - Run the whole scenario in `devtools/README.md` (T02) from a clean state, with the worker-2 qcow2 deleted so it substitutes everything again. Record the result of each step, and add a row to **Findings** for anything that fails.
  - Update `nix/README.md`, `context-map.md` (the codebase map: `nix/`, `devtools/`, `examples/`) and a new `context/dev/local-dev.md` describing this setup.
  - Mark the task statuses.
  - Done: everything passes, and context and code match.

## Findings

| ID | Scenario step | Kind | What happened | Evidence |
|---|---|---|---|---|
| F1 | Part A, 2 (worker read) | bug | `worker read` returns the worker's listen address as `id` (`127.0.0.1:7100`, `0.0.0.0:7100` on worker-2), not `worker-1` | `worker/src/server.rs:418`: `worker_id = self.listen_addr.to_string()` |
| F2 | Part A, 3 (create --id) | bug | Fixed 2026-12-19 (deploy-and-atlas T13): VMs are keyed `<vm>.<environment>.<project>` from their labels. Was: `createVm` ignores `VmSpec.id`: the VM gets a generated UUID, so `--id hello-a` is not honored | `worker/src/server.rs` create_vm uses `msg.id()`; `pcr-test worker create --id vm-example-a` returned `01a27122-…` |
| F3 | `worker create` | by design | a VM created with `worker create` is kept until the control plane publishes a new generation, which removes every VM outside its assignment. Verified 2026-12-15: a hand-made VM survived several polls, and an empty generation 2 removed it. (The earlier note "removed on the next poll" was wrong.) | `cp publish` of an empty spec removed `01a276cc-…`; `worker list` empty after it |
| F4 | `cp generations`, `events` | resolved | metrics are active on the running control plane; both commands return rows (verified 2026-12-15) | `pcr-test cp generations`, `cp events --limit 5` |
| F5 | Part A, 2 | out of date | the scenario starts `nix run .#worker-1` (removed with T06). Host worker-1 runs as the NixOS unit `procurator-worker` | `nix/modules/worker/default.nix`; T06 |
| F6 | Part B, 15 (restart) | resolved | Resolved 2026-12-19 (deploy-and-atlas T08, T09): generations live in Nix profiles and the ledger is persisted, and workers no longer delete what an empty assignment omits. Was: the control plane keeps its desired state in memory. After a restart it answers generation 0 with no VMs, and every worker deletes its VMs on the next poll. Not yet tested on luctop | `worker/src/pull.rs` (reconcile removes VMs outside the assignment); no persisted state found in `control_plane/src` (only the metrics database) |
| F7 | `worker read` | resolved | Resolved 2026-12-19: workers no longer track a generation (T13). Was: the worker reports generation 0 and `up_to_date` false, whatever the applied generation is. `cp status` shows the same worker at generation 2, up to date | `worker/src/server.rs:435` (`worker.set_generation(0)`); `pcr-test worker read` 2026-12-15 |
| F8 | `worker list` | resolved | Fixed 2026-12-20: `listVms` answers `paused` for a VM paused by an operator. Was: the status is `running` or `failed` from the health check only, so a paused VM still shows `running` | `worker/src/server.rs:204`; `pause` then `list` 2026-12-15 |
| F9 | `worker curl` | gap | a VM with no service on the route port answers 504 after a timeout (the proxy used port 4096); an unknown VM answers 404 | journal `Handled proxy request … upstream_port 4096 … 504`; `curl nosuch` → 404 |
| F10 | `cp publish` | bug, fixed | an empty spec (no VMs) ran `nix copy` with no paths, which fell back to the flake in the cwd and failed. Now skipped | `devtools/src/cp.rs`; fixed in the devtools commit that follows |
| F11 | `pcr-test` | bug, fixed | piping output into `head` panicked on the broken pipe. Now SIGPIPE is restored at startup | `devtools/src/main.rs` |
| F12 | `cp publish` routes | gap | Fixed 2026-12-19 (deploy-and-atlas T13): `updateService` replaces a service's routes on the running VM. Was: a VM's routes are read only at create (`worker/src/ch/factory.rs`). A new generation that changes only the routes of an existing VM id leaves the old routes in place, and `drifted` stays false | 2026-12-15: `hello-a` published with a wrong route, then corrected at generation 6, still returned 404 from ingress; new id `hello-b` worked |
| F13 | `worker curl` | bug | the TLS proxy always targets port 4096 (the opencode port), so it cannot reach other services even when the route names port 8000 | `worker/src/proxy/core.rs:28`; journal `upstream_port":4096` for `hello-a` (2026-12-15) |
