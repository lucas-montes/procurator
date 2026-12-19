# Decisions

Durable decisions, one file each: what, why, how to apply. Status `open` means waiting for the user.

| File | Decision | Status |
|---|---|---|
| [dev-configs.md](dev-configs.md) | Service configs are TOML; binaries take an explicit config path, no defaults in code | accepted |
| [repohub-default-branch-main.md](repohub-default-branch-main.md) | Bare repos are created with `main` as `HEAD` | done |
| [ci-deploy-push-scope.md](ci-deploy-push-scope.md) | The CI pushes a deployment's whole closure; checks keep the built-here rule | done |
| [repohub-services-ui.md](repohub-services-ui.md) | Console shows the control plane and workers; repohub shows CI, cache and deployments | done (data path: repohub-delivery-reads.md) |
| [ui-design-system.md](ui-design-system.md) | One design system, "Ledger" (`ui/` crate, `/assets/ui.css`), for the console and repohub | done (console and repohub delivery pages) |
| [control-plane-reads-capnp.md](control-plane-reads-capnp.md) | Readers use `Master` (status and history over Cap'n Proto); no HTTP API on the control plane | done |
| [worker-app-ingress.md](worker-app-ingress.md) | Apps reach VMs through the worker's ingress by Host, which counts requests | done |
| [repohub-delivery-reads.md](repohub-delivery-reads.md) | Repohub reads CI and cache through ports (in process in the monolith, HTTP apart); access follows the repo; uPlot charts; health checks in the guest | done |
| [nix-crane.md](nix-crane.md) | The Rust crates build with crane: dependencies once for all packages and lints, source filtered to what the build reads; pinned to v0.23 for nixpkgs-25.11 | done |
| [cp-worker-separate.md](cp-worker-separate.md) | Control plane and worker are separate binaries and roles; a control plane never runs workloads; platform config is separate from project infra; one manual-test CLI, `pcr-test`, in `devtools/`; the QEMU worker has its own store | accepted |
| [deployment-schema-v3.md](deployment-schema-v3.md) | One deployment file, schema 3, for production and manual tests; services run on a generic base VM through systemd's D-Bus API (no custom agent); only what changed is touched; static placement enum; derived route hosts; declared health; config file and credentials, no env vars | done (built; the end-to-end VM run is pending, `../plans/deploy-and-atlas.md`) |
| [deployment-pipeline.md](deployment-pipeline.md) | Publish by store path into per-scope Nix profiles; the `deployment` crate's graph IR (Model) and one Plan both shown and run; the control plane reconciles against what dumb workers report and calls commands on the capability each worker registers (workers only dial out); labels are identity + store paths; commit inside the file; calls deferred and routed through the ingress; heartbeat pushed, metrics and inventory pulled; cache GC roots | done (built; the end-to-end VM run is pending, `../plans/deploy-and-atlas.md`) |
| [console-atlas.md](console-atlas.md) | The console becomes an interactive atlas: graph on the server, layout in vanilla JS; request spans from app logs (OTel-style) plus conntrack; declared links first, undeclared shown as drift; a directory plus layered declarations (cluster, tags, VM, service) with provenance; shared views in Nix; commands after login and audit; optional SNMP; cost from config plus measured power | done (built; the end-to-end VM run is pending, `../plans/deploy-and-atlas.md`) |
