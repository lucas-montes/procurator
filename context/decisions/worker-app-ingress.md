# Worker app ingress by host (2026-12-01, the user)

**Decision:** the worker serves apps through a plain HTTP ingress routed by
Host `<service>.<environment>.<system>.<domain>` to the service's `http` port
from the release model, and counts requests per service and path. No TLS yet.

**Why:** request metrics need app traffic to pass through the worker; the JWT
proxy only reached port 4096. Alternatives not taken: one host port per
published port; deferring request metrics. Details: `../worker/ingress.md`.
