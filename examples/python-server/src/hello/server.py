"""HTTP service: `/` greets, `/health` answers for checks and probes.

Configured by a JSON file, `--config <file>` (`port`, `name`), reread on
SIGHUP: the greeting changes without a restart; the port needs one. A
secret, when the service has one, comes from systemd's credentials
directory. Only the standard library, so the package has no Python
dependencies.
"""

import argparse
import json
import os
import signal
import socket
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from . import spans

#: The credential a deployment may give the service (`secrets = ["token"]`).
TOKEN = "token"


def greeting(name: str) -> str:
    return f"Hello, {name}!"


class Settings:
    """The config file's values; `reload` reads the file again."""

    def __init__(self, path: Path) -> None:
        self._path = path
        self._lock = threading.Lock()
        self._values = self._read()

    def _read(self) -> dict:
        values = json.loads(self._path.read_text())
        return {
            "port": int(values.get("port", 8000)),
            "name": str(values.get("name", "procurator")),
        }

    def reload(self) -> None:
        values = self._read()
        with self._lock:
            self._values = values

    def get(self, key: str):
        with self._lock:
            return self._values[key]


def token_set() -> bool:
    """Whether systemd handed the service its `token` credential."""
    directory = os.environ.get("CREDENTIALS_DIRECTORY")
    return directory is not None and (Path(directory) / TOKEN).is_file()


class Handler(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        if self.path == "/health":
            self._json(200, {"status": "ok"})
            return
        timer = spans.Timer()
        trace_id, parent_span_id = spans.parent(self.headers.get("traceparent"))
        status = self._answer()
        spans.log(
            "server",
            trace_id=trace_id,
            span_id=spans.new_span_id(),
            parent_span_id=parent_span_id or None,
            **{
                "service.name": "hello",
                "peer.service": spans.caller(self.headers.get("baggage")),
                "http.request.method": "GET",
                "http.route": self.path if self.path == "/" else "other",
                "http.response.status_code": status,
            },
            duration_ms=timer.elapsed_ms(),
            start_unix_ms=timer.start_unix_ms,
        )

    def _answer(self) -> int:
        """Answers the request; its status."""
        if self.path == "/":
            name = self.server.settings.get("name")
            self._json(
                200,
                {
                    "message": greeting(name),
                    "host": socket.gethostname(),
                    "token": "set" if token_set() else "unset",
                },
            )
            return 200
        self._json(404, {"error": "not found"})
        return 404

    def _json(self, status: int, body: dict) -> None:
        payload = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def make_server(host: str, port: int, settings: Settings) -> ThreadingHTTPServer:
    server = ThreadingHTTPServer((host, port), Handler)
    server.settings = settings
    return server


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="hello-python")
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--host", default="0.0.0.0")
    args = parser.parse_args(argv)
    settings = Settings(args.config)
    server = make_server(args.host, settings.get("port"), settings)

    def reload(_signum, _frame) -> None:
        settings.reload()
        print(f"config reloaded: name={settings.get('name')}", flush=True)

    signal.signal(signal.SIGHUP, reload)
    print(f"listening on {args.host}:{settings.get('port')}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
