import json
import threading
from urllib.error import HTTPError
from urllib.request import urlopen

import pytest

from hello.server import Settings, greeting, make_server


@pytest.fixture
def config(tmp_path):
    path = tmp_path / "config.json"
    path.write_text(json.dumps({"port": 0, "name": "tests"}))
    return path


@pytest.fixture
def base_url(config):
    server = make_server("127.0.0.1", 0, Settings(config))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


def get(url):
    with urlopen(url, timeout=5) as resp:
        return resp.status, json.loads(resp.read())


def test_greeting():
    assert greeting("world") == "Hello, world!"


def test_health(base_url):
    assert get(f"{base_url}/health") == (200, {"status": "ok"})


def test_root_greets(base_url):
    status, body = get(f"{base_url}/")
    assert status == 200
    assert body["message"] == "Hello, tests!"


def test_unknown_path(base_url):
    with pytest.raises(HTTPError) as err:
        get(f"{base_url}/nope")
    assert err.value.code == 404
