# Repohub delivery pages

What a project's developers see of CI, the cache and the running system
(spec `../specs/observability-ui.md`). Code: `repohub/src/adapters/delivery/`,
`repohub/src/domain/{delivery,insights}.rs`, templates `repohub/templates/delivery/`.

## Pages

| Page | Path | Shows | Reads |
|---|---|---|---|
| runs | `/{user}/{project}/{repo}/-/runs` | run, status, branch, commit, tags, pusher, check counts, took; run/queue chart with deploy markers | CI, bare repo tags, generations |
| run | `…/-/runs/{id}` | commit, branch, tags; checks with output paths (`.drv` under "derivation"); cache uploads; the deploy (scope, revision, file) and its generation | CI, generations |
| deployments | `…/-/deployments` | now (each scope the repo deploys: generation, run, revision, file; its VMs with state, IP, uptime, health per service, requests/5xx); declared services; generations; CI deliveries; events (7 d) | cluster status, history, current files, CI |
| service | `…/-/services/{service}` | ports, placement; health results; CPU, memory, network, requests, latency charts (deploy markers, `?hours=`); log lines (`?all=true`: every unit) | current file (control plane), cluster series, worker logs |
| cache | `…/-/cache` | per cache the newest runs pushed to: hit rate, hits/misses, uploads, chart; uploads by run | CI pushes, cache stats |
| service map | `/{user}/{project}/-/map` | services of each repo's latest scope, placement and state (no arrows: files declare no dependencies); repos with nothing current | CI, cluster status, current files |
| insights | `/{user}/{project}/-/insights` | DORA and adjacent (28 d), run/queue chart | CI runs, generations, events, request series |
| redirect | `/-/repos/{owner}/{repo}/runs/{id}` | 303 to the run page (the console links here) | repohub DB |

`/-/` keeps the pages clear of repo or project names. Assets: `/assets/charts.js`
(uPlot 1.6.30 vendored in `ui/js/` + `charts.js`, draws `[data-chart]` JSON with
the Ledger tokens) and `/assets/charts.css`.

## Sources (decision `../decisions/repohub-delivery-reads.md`)
- **Ports** (`application/delivery/ports.rs`): `CiReads` (runs, run, deployments),
  `CacheReads` (stats). Viewer: the `Authorization: Bearer` repohub token, or none.
- **Monolith:** `src/delivery.rs` — `InProcessCi` (the CI runtime's `Service`,
  `Runtime::service()`), `InProcessCache` (the cache `Service`, `Principal::System`).
- **Standalone:** `adapters/delivery/{ci_http,cache_http}.rs` over `ci_url`,
  `cache_url` + `cache_token_file` (a token that may write to the caches).
- **Cluster:** `ClusterClient` (`adapters/cluster/`), Cap'n Proto to the control
  plane (`control_plane_addr`) and to each worker in `[worker_addrs]` (logs).

## Access
Whoever may read the repo (`AccessService::can_read`) sees its pages, logs
included (D6). Project pages include only readable repos. Private repos answer 404.

## Insights rules (`domain/insights.rs`, config `[insights]`)
`missing_grace_secs`, `failure_window_secs`, `error_rate_threshold`. A deploy
failed on `vm_failed`/`service_unhealthy` within the window and before the next
deploy, a 5xx share over the threshold, VMs pending past the grace period (the
active deploy), or a rollback (a commit replaced earlier). Restored at the
matching `vm_recovered`/`service_healthy`. No `[insights]`: the page says so.

## Scopes
- **Which scopes a repo has:** those its CI deployment records name (project, environment), newest first.
- **Services:** read from each scope's current file (`getDeployment` on the control plane, parsed with the `deployment` crate). Without a control plane, the service page answers 404 and the map lists the repo as not current.
- **Runs of generations:** a generation records no run; repohub matches it to the newest CI record of the same scope and revision.
- **VMs of a scope:** keys ending in `.<environment>.<project>`.

## Known limits
- Observed edges on the map, hit rate per worker and download time per deploy are not built.
