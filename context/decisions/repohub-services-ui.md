# Decision: the console shows the cluster; repohub shows CI, cache and deployments

Date: 2026-11-30. Status: done. The split is accepted; the data path and pages are settled in [repohub-delivery-reads.md](repohub-delivery-reads.md) and built ([../repohub/delivery-pages.md](../repohub/delivery-pages.md)).

- **Console (user, 2026-11-30):** focuses on the control plane and workers: generations, desired state, worker health and metrics, VMs, the messages between them. Read-only, built from logs, live only. It is not part of repohub and does not show CI, cache or app traffic.
- **Repohub (user, 2026-11-30):** shows CI runs (checks, logs), the cache (what runs pushed, usage, hits) and deployments (history and what runs now), per repo, behind repohub's own users, tokens and private repos.
- **One look:** both use the shared design system ([ui-design-system.md](ui-design-system.md)). A deployed VM links between them: repohub → the console's VM page, the console → the repo's deployment.
- **Requirements (2026-12-01):** [../specs/observability-ui.md](../specs/observability-ui.md): identifiers, the service map, per-service data, metrics, history, app logs.
- **Proposed, waiting for the user:**
  - **Data path:** repohub reads the services' APIs (history lives there), not logs.
  - **What exists:** the CI's run API (`/api/repos/{owner}/{name}/runs`, run, checks, logs, SSE).
  - **What's missing:**
    - push results stored on a run;
    - a deployments endpoint on the CI;
    - a read query on the control plane (shared with `pcr cp status`, plan system-model T11);
    - cache hit and miss counters, and stats its owner can read.
  - **Order:** run pages first (the API exists), then deployments, then the cache.
  - **Cache detail:** counters per cache, or a request log (which paths each worker fetched).
