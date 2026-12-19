"""Calls other services through the worker's ingress, and logs each answer.

Configured by a JSON file, `--config <file>`:

- `calls`: the hosts it declared (`<service>.<environment>.<project>`),
  written by `procurator.lib.<system>.service` from the service's `calls`;
- `undeclared`: one host it calls without declaring it, to show the
  ingress refusing it (403);
- `ingress_port`: the worker ingress's port; the ingress is reached at the
  VM's default gateway (the worker's bridge);
- `interval`: seconds between rounds.

Only the standard library.
"""

import argparse
import json
import socket
import struct
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

from . import spans


# The name it gives itself in `baggage`, and logs as `service.name`.
SERVICE = "caller"


def gateway() -> str:
    """The default route's gateway, from `/proc/net/route`."""
    for line in Path("/proc/net/route").read_text().splitlines()[1:]:
        fields = line.split()
        if fields[1] == "00000000":
            return socket.inet_ntoa(struct.pack("<L", int(fields[2], 16)))
    raise RuntimeError("no default route")


def call(address: str, port: int, host: str) -> str:
    """One GET / with `Host: host`, in a new trace; the status, or why it
    failed. Logs its client span."""
    timer = spans.Timer()
    trace_id, span_id = spans.new_trace_id(), spans.new_span_id()
    headers = {
        "Host": host,
        "traceparent": spans.traceparent(trace_id, span_id),
        "baggage": f"peer.service={SERVICE}",
    }
    request = urllib.request.Request(f"http://{address}:{port}/", headers=headers)
    status, error_type = None, None
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            status = response.status
            outcome = str(status)
    except urllib.error.HTTPError as error:
        status = error.code
        outcome = str(status)
    except OSError as error:
        error_type = type(error).__name__
        outcome = f"error: {error}"
    spans.log(
        "client",
        trace_id=trace_id,
        span_id=span_id,
        **{
            "service.name": SERVICE,
            # The called service: the first label of `<service>.<env>.<project>`.
            "peer.service": host.split(".")[0],
            "server.address": host,
            "server.port": port,
            "http.request.method": "GET",
            "http.route": "/",
            "http.response.status_code": status,
            "error.type": error_type,
        },
        duration_ms=timer.elapsed_ms(),
        start_unix_ms=timer.start_unix_ms,
    )
    return outcome


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    args = parser.parse_args()
    settings = json.loads(args.config.read_text())
    port = int(settings["ingress_port"])
    hosts = [(host, "declared") for host in settings.get("calls", [])]
    if settings.get("undeclared"):
        hosts.append((settings["undeclared"], "undeclared"))
    while True:
        address = gateway()
        for host, kind in hosts:
            print(f"{kind} {host}: {call(address, port, host)}", flush=True)
        time.sleep(float(settings.get("interval", 10)))


if __name__ == "__main__":
    sys.exit(main())
