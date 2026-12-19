"""Request spans as Procurator reads them: one JSON line on stdout per
request handled (`server`) or made (`client`), named after OpenTelemetry's
semantic conventions (see the repository's `context/specs/request-spans.md`).

Callers propagate the W3C `traceparent` header and name themselves in
`baggage: peer.service=<name>`, so the server's span says who called.

Only the standard library.
"""

import json
import secrets
import time


def new_trace_id() -> str:
    return secrets.token_hex(16)


def new_span_id() -> str:
    return secrets.token_hex(8)


def parent(traceparent: str | None) -> tuple[str, str]:
    """`(trace_id, parent_span_id)` of a `traceparent` header; a new trace
    and no parent when it is absent or malformed."""
    if traceparent:
        parts = traceparent.strip().split("-")
        if len(parts) == 4 and len(parts[1]) == 32 and len(parts[2]) == 16:
            return parts[1], parts[2]
    return new_trace_id(), ""


def traceparent(trace_id: str, span_id: str) -> str:
    return f"00-{trace_id}-{span_id}-01"


def caller(baggage: str | None) -> str | None:
    """The `peer.service` a caller put in `baggage`."""
    for item in (baggage or "").split(","):
        key, _, value = item.strip().partition("=")
        if key == "peer.service" and value:
            return value
    return None


def log(kind: str, **fields) -> None:
    """Writes one span line; `None` fields are left out."""
    line = {"span.kind": kind}
    line.update({key: value for key, value in fields.items() if value is not None})
    print(json.dumps(line, separators=(",", ":")), flush=True)


class Timer:
    """Wall-clock start and elapsed milliseconds of one span."""

    def __init__(self) -> None:
        self.start_unix_ms = int(time.time() * 1000)
        self._start = time.monotonic()

    def elapsed_ms(self) -> float:
        return round((time.monotonic() - self._start) * 1000, 3)
