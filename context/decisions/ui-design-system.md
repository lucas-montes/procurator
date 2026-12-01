# Decision: one design system, "Ledger", for the console and repohub

Date: 2026-11-30. Status: accepted (user chose proposal A of three: Ledger, Store path, Atlas).

- **What:** calm, dense, tabular. IBM Plex Sans for the interface, IBM Plex Mono for data (ids, hashes, store paths, numbers), one teal accent for links and Procurator's own actions, semantic colours for state, small square pills, hairline tables. Light by default, dark by OS preference; `data-theme="light"|"dark"` on `<html>` overrides both ways.
- **Why one system:** the console (control plane and workers) and repohub (CI, cache, deployments) show the same objects. A state such as `running`, `missing`, `failed` or `cached` must look and read the same in both.
- **Where:** crate `ui/` (workspace member):
  - `ui/css/tokens.css`: every colour, type, size and spacing token, light and dark.
  - `ui/css/components.css`: base, `.app-bar` (`.brand`, `nav a.active`, `.end`, `.live.on|off`), `.page`, `.panel`, `.grid`, `.stats/.stat`, tables (`.table-wrap`, `td.num`, `tr.clickable`), `.pill` with state classes, `.chipbtn`, `.btn` (`.secondary`/`.btn-secondary`), inputs, `.lineage > .step(.ok|.bad|.pend|.cache|.gen)`, `.meter`, `.log`, `.eyebrow`.
  - `ui::STYLESHEET` (both files, embedded with `include_str!`) served by each app at `ui::STYLESHEET_PATH` = `/assets/ui.css`. No npm, no build step.
- **Rules:** components use tokens only, never literal colours. App stylesheets keep only app-specific rules.
- **Pill states:** ok = `running passed built healthy public`; pend = `missing queued building orphan warming pending`; bad = `failed error errored unhealthy rejected timed_out`; cached = `cached private`; anything else is idle. A CI check that is `running` (in progress) needs `pend` explicitly, because `running` means a healthy VM.
- **Fonts:** named, not shipped. Pages fall back to the system UI and monospace fonts unless IBM Plex is installed. Open: embed Plex (OFL) as woff2 in `ui/`, or keep the fallback. No external font CDN, because these services run self-hosted.

## State (2026-11-30)

- **Console:** fully on the system. `assets/index.html` uses `.app-bar` and `.page`; `app.js`'s `badge()` emits `.pill`; `assets/app.css` keeps only the map, feeds and sparklines.
- **Repohub:** `base.html` links `/assets/ui.css` (route in `adapters/github/web.rs`, so the monolith serves it too) and uses the shared app bar. Every template's literal GitHub colours were mapped to tokens, so all pages follow light and dark. Its own `.btn` was removed in favour of the shared one.
- **Not yet:** repohub's page templates still carry their own inline rules (cards, emoji headings, modal, forms). Moving them onto the shared components belongs with the new CI, cache and deployment pages ([repohub-services-ui.md](repohub-services-ui.md)).
- **Verified:** console and repohub tests and builds; `nix build .#console .#repohub`; headless Chromium screenshots of the console (map, machines) and repohub (project, repo) in light and dark.
- **Proposals page:** https://claude.ai/artifact/AydN1MZKvCVkQGeiXxWwrP (A is the chosen one; it also mocks the run page with the lineage strip).
