# Decision: the CI pushes a deployment's whole closure

Date: 2026-11-30. Status: accepted by the user ("we need to see how a local user and CI (or in the future a build farm) can push closures").

- **What:** on a run that deploys, after the deployment file is read and validated, the CI uploads the whole closure of the `procuratorDeployment` output to the repo's cache, downloaded dependencies included. `nix copy --to <cache>/<name> <path>` (recursive) skips what the cache already has.
- **Unchanged for checks:** outputs this run built, plus closure paths created on this host (`ultimate`), with `nix copy --no-recursive`.
- **Why:**
  - A worker is treated as a remote server with its own store. It substitutes a deployment from our cache (then cache.nixos.org), so the cache must hold everything the deployment references.
  - A prebuilt or `cached` deployment was never built in the run, so the checks rule pushed nothing for it. The dev cluster's worker failed with `cannot substitute …-initrd: don't know how to build`.
  - A binary cache refuses a path whose references it lacks (`cannot add … because the reference … is not valid`), so partial closures fail.
- **Cost:** cache space for nixpkgs paths the deployment uses.
- **Failure:** a failed closure push is a logged warning (`warning: deployment push to cache … failed`); the deploy still goes out. Same rule as check pushes: the cache never fails a run.
- **Code:** `Builder::push_closure` (`ci_service/src/application/ports.rs`), `NixBuilder` (`adapters/nix/builder.rs`), `ScriptedBuilder` (`adapters/scripted.rs`); `push_deployment` and `cache_for` in `application/service/pipeline.rs`. Test: `a_deploy_pushes_the_deployments_whole_closure_even_when_cached`.
- **Log line:** `pushed the deployment's closure (<n> paths) to cache <name>`.
- **Later:** a build farm pushes the same way: a closure to a named cache with a write token.
