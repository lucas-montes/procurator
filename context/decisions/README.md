# Decisions

Durable decisions, one file each: what, why, how to apply. Status `open` means waiting for the user.

| File | Decision | Status |
|---|---|---|
| [dev-configs.md](dev-configs.md) | Service configs are TOML (the worker's is JSON); binaries take an explicit config path, no defaults in code | accepted |
| [repohub-default-branch-main.md](repohub-default-branch-main.md) | Bare repos are created with `main` as `HEAD` | done |
| [ci-deploy-push-scope.md](ci-deploy-push-scope.md) | The CI pushes a deployment's whole closure; checks keep the built-here rule | done |
| [repohub-services-ui.md](repohub-services-ui.md) | Console shows the control plane and workers; repohub shows CI, cache and deployments | done (data path: repohub-delivery-reads.md) |
| [ui-design-system.md](ui-design-system.md) | One design system, "Ledger" (`ui/` crate, `/assets/ui.css`), for the console and repohub | done (console and repohub delivery pages) |
| [control-plane-reads-capnp.md](control-plane-reads-capnp.md) | Readers use `Master` (status and history over Cap'n Proto); no HTTP API on the control plane | done |
| [worker-app-ingress.md](worker-app-ingress.md) | Apps reach VMs through the worker's ingress by Host, which counts requests | done |
| [repohub-delivery-reads.md](repohub-delivery-reads.md) | Repohub reads CI and cache through ports (in process in the monolith, HTTP apart); access follows the repo; uPlot charts; health checks in the guest | done |
| [nix-crane.md](nix-crane.md) | The Rust crates build with crane: dependencies once for all packages and lints, source filtered to what the build reads; pinned to v0.23 for nixpkgs-25.11 | done |
| [cp-worker-separate.md](cp-worker-separate.md) | Control plane and worker are separate binaries and roles; a control plane never runs workloads; platform config is separate from project infra; one manual-test CLI, `pcr-test`, in `devtools/`; the QEMU worker has its own store | accepted |
