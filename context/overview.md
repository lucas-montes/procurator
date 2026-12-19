# Overview

## Current focus
- **Platform on one machine** (plan `plans/platform-local.md`, decision
  `decisions/cp-worker-separate.md`, started 2026-12-04):
  - **Why:** the old Nix (mkVm, mkSystem, format 1/2 releases, dev apps,
    the QEMU dev workers, the dev cluster, Nix tests) and the hand-written
    `dev/` configs were deleted on 2026-12-04, and the platform's Nix is
    being rebuilt.
  - **Target:**
    - control plane, cache and console as NixOS services on the host;
    - worker-1 on the host (`nix run .#worker-1`);
    - worker-2 in QEMU with its own store;
    - then `examples/python-server` deployed through the control plane
      (`pcr-test cp`), with workers tested directly (`pcr-test worker`): one CLI in a
      new `devtools/` crate.
  - **Test scenario:** `devtools/README.md`.
  - **Not yet in scope:** project infra (what a repo declares to run) and a
    system model. The ideas in `specs/system-model.md` are kept for that
    later plan.
- **CI service** (`ci_service/`, spec `specs/ci-service.md`):
  - **What it does:**
    - evaluates every flake check with `nix-eval-jobs`;
    - builds misses in one `nix build --keep-going` (remote builders per
      system, else the host, else `skipped`);
    - reads `procurator.nix` (checks, reruns, timeouts, webhooks, cache,
      retention, deploy);
    - stores and streams per-check logs with their dependencies;
    - pushes what it built to the cache;
    - delivers webhook events through an outbox;
    - deploys passing runs on the deploy branch (`procuratorDeployment`
      flake output → the control plane embedded in the monolith, or POST
      to `deploy.url`).
  - The root `procurator` binary runs CI, repohub, cache and optionally the
    control plane in one process.
  - **No Nix library currently produces a `procuratorDeployment`** (deleted
    2026-12-04).
  - **Open:** real access control (blocked on repohub credentials), VM
    isolation (`specs/ci-isolation.md`), the hook port and token, deploy
    ordering.
- Control plane ↔ worker: workers only dial out. A worker `register`s with
  its own `Worker` capability and sends a `heartbeat` every interval; on
  each heartbeat the control plane pulls `metrics` back, and `inventory`
  when its version changed (deployment pipeline P2, P8). Unit and loopback
  RPC tests cover both sides; there is no cross-crate e2e test, and the VM
  lifecycle RPCs (`pause_vm`/`resume_vm`) have no tests.
- **No deploy path while T13 is pending:** `publish(storePath)` and the
  CI's deploy set a scope's Nix profile and the node's desired state, and
  the reconciler calls each step on the worker's session, but workers answer
  every command "not implemented" (`getClusterStatus` shows the VMs as
  `pending`). VMs are created by hand with
  `pcr-test worker create`. No Nix builder writes schema 3 files until T11.
- Worker inventory is deterministic + Nix-configured (the control plane's
  `workers` list) with dynamic liveness from heartbeats; both binaries fail
  fast on invalid config.
- Worker runtime supervises its concurrent tasks: RPC server, TLS proxy,
  ingress, VM supervisor (drops a VM that fails its health check),
  heartbeat loop, and state lines.
- `worker` keeps its **TLS-terminated subdomain-based reverse proxy** for VM routes (unchanged behavior, see below).
- **Read-only `console`** (commit `6817a90`): live map, machine, unit, VM and
  sources pages built only from the services' JSON `tracing` logs (file,
  journal-gatewayd or journalctl). Control plane and worker now write
  message/state/change lines per `specs/log-events.md`. Inside-VM data is
  deferred. Details and gaps: `console/console.md`.
- Convergence per worker: its heartbeat's running VMs equal the active
  generation's desired VMs for it.
- Known limits: no CP persistence, no worker↔master auth (private net
  assumption), proxy JWT untouched.

## Worker proxy status
- Subdomain routing: `Host: <vm_id>.<base_domain>` extraction, VM registry
  lookup, URI rewrite to VM OpenCode upstream (`http://{vm_ip}:4096`), and
  response streaming passthrough.
- Proxy authn/authz gate using `Authorization: Bearer <jwt>` header or `Cookie: pcr_session=<jwt>`, with HS256 verification and `vm_id` membership check before forwarding.
- Cookie-bootstrap auth at `/_pcr/auth?token=<jwt>` for browser-based access.
- TLS listener wiring so proxy HTTPS and existing RPC listener run concurrently in the same worker process.
- Proxy request observability (`vm_id`, `upstream`, `status`, `latency_ms`, `auth_result`) and deterministic gateway timeout/error translation via configured upstream request timeout.
- `auth_result` log field distinguishes `"bearer"` (header auth) from `"cookie"` (bootstrap cookie auth).
- Config supports distinct listeners:
  - `rpc_listen_addr` (private worker RPC)
  - `proxy.public_listen_addr` (public TLS proxy)
- Proxy config includes TLS cert/key paths, `base_domain`, JWT HS256 secret, and optional upstream timeout knobs.
- Startup fails fast on invalid proxy config (missing TLS files, empty `base_domain`, empty JWT secret, listener conflict).
- Runtime proxy core behavior in `worker/src/proxy/core.rs`:
  - extracts vm id from `Host: <vm_id>.<base_domain>` header
  - accepts JWT via `Authorization: Bearer` header or `Cookie: pcr_session=<jwt>` cookie
  - verifies HS256 signature using `proxy.jwt_hs256_secret`
  - enforces VM-scoped authorization by checking `vm_id` in JWT claims
  - preserves original path and query in upstream dispatch
  - resolves VM IP from worker registry and forwards to `http://{vm_ip}:4096`
  - applies optional `proxy.upstream_request_timeout_millis` during upstream dispatch
  - streams upstream HTTP/SSE response body without buffering
  - returns `401` for missing/invalid token, `403` for token lacking VM access, `404` for unknown VM id, and deterministic gateway class errors (`502` transport/build failures, `504` timeout)
  - emits per-request logs with `vm_id`, `upstream`, `status`, `latency_ms`, and `auth_result`

## See also
- [architecture.md](./architecture.md)
- [control-plane/node-state.md](./control-plane/node-state.md)
- [worker/runtime.md](./worker/runtime.md)
- [worker/public-proxy.md](./worker/public-proxy.md)
