"""A tiny HTTP API: /health checks everything the service was wired to."""

import json
import os
import pathlib
from http.server import BaseHTTPRequestHandler, HTTPServer

import psycopg
import redis


def check():
    result = {}
    try:
        with psycopg.connect(os.environ["DATABASE_URL"], connect_timeout=3) as conn:
            result["db_jobs"] = conn.execute("SELECT count(*) FROM jobs").fetchone()[0]
    except Exception as e:  # noqa: BLE001 - report any failure
        result["db_error"] = str(e)
    try:
        r = redis.Redis.from_url(os.environ["REDIS_URL"], socket_timeout=3)
        result["redis_counter"] = int(r.get("worker:ticks") or 0)
    except Exception as e:  # noqa: BLE001
        result["redis_error"] = str(e)
    try:
        uploads = pathlib.Path(os.environ["UPLOAD_DIR"])
        (uploads / "health").write_text("ok")
        result["uploads"] = str(uploads)
    except Exception as e:  # noqa: BLE001
        result["uploads_error"] = str(e)
    try:
        result["secret_bytes"] = len(pathlib.Path(os.environ["STRIPE_KEY_FILE"]).read_bytes())
    except Exception as e:  # noqa: BLE001
        result["secret_error"] = str(e)
    return result


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):  # noqa: N802 - http.server API
        if self.path != "/health":
            self.send_error(404)
            return
        body = check()
        ok = not any(k.endswith("_error") for k in body)
        data = json.dumps(body).encode()
        self.send_response(200 if ok else 503)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


if __name__ == "__main__":
    port = int(os.environ["PORT"])
    print(f"api listening on :{port}", flush=True)
    HTTPServer(("0.0.0.0", port), Handler).serve_forever()
