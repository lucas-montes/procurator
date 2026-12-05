# Decision: control plane and worker are separate; platform config is not project infra

Date: 2026-12-04. Status: accepted (user). Plan: [plans/platform-local.md](../plans/platform-local.md).

- **Separate binaries, separate roles:**
  - What:
    - `control_plane` and `worker` stay two crates, two binaries and two NixOS modules (`services.procurator.control-plane`, `services.procurator.worker`).
    - A machine runs a role only when that role's module is enabled. One machine may enable both.
  - Why, from the trade-offs reviewed 2026-12-04:
    - **Privileges:** the worker needs root or capabilities, KVM and a bridge; the control plane needs none of that.
    - **Smaller attack surface per machine:** each machine carries only the code for its role.
    - **Independent upgrades:** updating the control plane doesn't restart the data plane.
    - **Each keeps its own runtime:** the control plane runs on a single-threaded `LocalSet`, the worker on `current_thread`.
    - **Little to gain from one binary:** with Nix, shipping a single artifact saves almost nothing.
  - Prior art: production setups split roles at run time (Kubernetes, k0s by default, Nomad's production advice, Borg, OpenStack).
  - Not decided here: whether the monolith keeps embedding the control plane (`control_plane/src/embedded.rs`). It's untouched for now.
- **A control plane never runs workloads:** it only places, tracks and reports. VMs run only on machines with the worker role.
- **Platform config is separate from project infra:**
  - **Platform:** the control plane, workers, cache and console (machines, roles, addresses, worker inventory). It lives in the operator's NixOS config, for now `~/.dotfiles/services/procurator.nix`, plus the dev launchers in this repo.
  - **Project infra and workloads:** the VMs and services a project runs. They live in the project's own flake.
  - A project never names a worker or the control plane's address, and the platform config never names a project.
- **One manual-test CLI, in its own crate:**
  - `devtools/`, separate from the user-facing `cli/`, builds one binary, `pcr-test`. Its `README.md` holds the manual test scenario.
  - `pcr-test worker …` talks to a worker directly (Cap'n Proto `Worker`).
  - `pcr-test cp …` talks to the control plane (Cap'n Proto `Master`), which then drives the workers.
- **The QEMU test worker is a different machine:**
  - It never shares the host's Nix store.
  - Everything it runs is substituted from the platform's cache, as on a remote server.
  - It replaces the deleted `dev-worker-qemu` decision (`nix run .#dev-worker-<n>`); its isolation settings carry over into plan task T07.
- **Workers and the control plane keep their config shape:** no worker or control-plane config changes for testing. A VM created by hand with `pcr-test worker` on an attached worker may be deleted at the next generation (the reconciler in `worker/src/pull.rs`), and that is accepted while testing.
