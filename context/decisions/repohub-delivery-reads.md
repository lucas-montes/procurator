# How repohub reads the CI and the cache (2026-12-01, the user)

**Decision:** hexagonal. Repohub defines ports (`CiReads`, `CacheReads`); the
monolith plugs in adapters that call `ci_service` and `cache` use cases in
process; a standalone repohub uses HTTP adapters (`ci_url`, `cache_url`).

Also settled the same day:
- **Access:** a service's pages, metrics and app logs follow repo read access.
- **Charts:** a small pinned JS library (uPlot 1.6.30, vendored in `ui/js/`).
- **Health checks run in the guest** and reach the worker over the guest
  channel (vsock journal), shared with app logs.

Details: `../repohub/delivery-pages.md`, `../worker/pull-reconcile.md` ("Guest channel").
