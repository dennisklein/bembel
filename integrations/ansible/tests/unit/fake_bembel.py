# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)
"""A fake Bembel API on 127.0.0.1 for the tests of the collection."""

from __future__ import annotations

import json
import os
import shutil
import site
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

HERE = os.path.dirname(os.path.abspath(__file__))


class FakeBembel:
    """Answers each `(method, path)` with a fixed `(status, body)`.

    The calls list holds each request: method, path, query, headers, body.
    """

    def __init__(self):
        self.routes = {}
        self.calls = []
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def handle_one(self, method):
                url = urlsplit(self.path)
                length = int(self.headers.get("Content-Length") or 0)
                raw = self.rfile.read(length) if length else b""
                fake.calls.append(
                    {
                        "method": method,
                        "path": url.path,
                        "query": {k: v[0] for k, v in parse_qs(url.query).items()},
                        "headers": dict(self.headers),
                        "body": json.loads(raw) if raw else None,
                    }
                )
                status, body = fake.routes.get((method, url.path), (404, {"code": "not-found", "title": "Not found"}))
                data = json.dumps(body).encode("utf-8")
                self.send_response(status)
                kind = "application/json" if status < 400 else "application/problem+json"
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self):
                self.handle_one("GET")

            def do_POST(self):
                self.handle_one("POST")

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = "http://127.0.0.1:%d" % self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.server.shutdown()
        self.server.server_close()

    def route(self, method, path, body, status=200):
        self.routes[(method, path)] = (status, body)


def fixture(*parts):
    with open(os.path.join(HERE, "fixtures", *parts), encoding="utf-8") as f:
        return json.load(f)


def collections_path():
    """The directory that holds `ansible_collections/bembel/core`."""
    path = HERE
    while os.path.basename(path) != "ansible_collections":
        parent = os.path.dirname(path)
        if parent == path:
            return None
        path = parent
    return os.path.dirname(path)


def ansible(tool, args, env, cwd):
    """Runs an Ansible command line tool with the collection of this tree."""
    binary = shutil.which(tool)
    if binary is None:
        return None
    full = dict(os.environ)
    full.update(
        {
            "ANSIBLE_COLLECTIONS_PATH": collections_path() or "",
            "ANSIBLE_NOCOLOR": "1",
            "ANSIBLE_HOST_KEY_CHECKING": "0",
            "ANSIBLE_LOCALHOST_WARNING": "0",
            "ANSIBLE_INVENTORY_UNPARSED_WARNING": "0",
            "no_proxy": "127.0.0.1,localhost",
            "NO_PROXY": "127.0.0.1,localhost",
        }
    )
    # Tests set HOME to a temporary directory; keep the user site packages.
    full.setdefault("PYTHONUSERBASE", site.getuserbase())
    for name in list(full):
        if name.startswith("BEMBEL_"):
            del full[name]
    full.update(env)
    return subprocess.run([binary] + args, env=full, cwd=cwd, capture_output=True, text=True, timeout=300, check=False)
