#!/usr/bin/env python3
"""K-3 fake Egret: bundle downloads behind a bearer token. Standard library only.

  fake_egret.py serve [--port 8000]          FAKE_EGRET_ROOT, FAKE_EGRET_TOKEN_FILE
  fake_egret.py put <env> <release> <sha256> < archive.tar.gz
  fake_egret.py point <env> <release>

The sha256 is given, not computed, so a release with a wrong checksum can be published.
"""
from __future__ import annotations

import argparse
import hmac
import json
import os
import re
import shutil
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

NAME = r"[a-z0-9][a-z0-9-]*"
ROUTE = re.compile(rf"/bundles/({NAME})/(current|r-[0-9]+\.json|r-[0-9]+\.tar\.gz)")


def put(root: Path, env: str, release: str, data, sha256: str) -> None:
    folder = Path(root, "releases", env)
    folder.mkdir(parents=True, exist_ok=True)
    with (folder / f"{release}.tar.gz").open("wb") as out:
        shutil.copyfileobj(data, out)
    (folder / f"{release}.sha256").write_text(sha256)


def point(root: Path, env: str, release: str) -> None:
    folder = Path(root, "current")
    folder.mkdir(parents=True, exist_ok=True)
    staged = folder / f".{env}.new"
    staged.write_text(release)
    os.replace(staged, folder / env)


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):  # noqa: N802
        if self.path == "/healthz":
            return self._send(200, b"ok")
        given = self.headers.get("Authorization", "")
        if not hmac.compare_digest(given.encode(), f"Bearer {self.server.token}".encode()):
            return self._send(401, b"unauthorized")
        match = ROUTE.fullmatch(self.path)
        if not match:
            return self._send(404, b"not found")
        env, item = match.groups()
        root = self.server.root
        try:
            if item == "current":
                release = (root / "current" / env).read_text().strip()
                # The unit tests serve a hostile release name to check the client.
                if getattr(self.server, "unchecked_current", False):
                    return self._send(200, json.dumps({"release": release, "sha256": "0"}).encode())
                return self._send_meta(env, release)
            release = item.split(".", 1)[0]
            if item.endswith(".json"):
                return self._send_meta(env, release)
            return self._send(200, (root / "releases" / env / item).read_bytes())
        except FileNotFoundError:
            return self._send(404, b"not found")

    def _send_meta(self, env: str, release: str):
        sha256 = (self.server.root / "releases" / env / f"{release}.sha256").read_text()
        self._send(200, json.dumps({"release": release, "sha256": sha256}).encode())

    def _send(self, code: int, body: bytes):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def server(root: Path, token: str, *, port: int = 8000, host: str = "127.0.0.1"):
    httpd = ThreadingHTTPServer((host, port), Handler)
    httpd.root, httpd.token = Path(root), token
    return httpd


def main() -> None:
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("serve").add_argument("--port", type=int, default=8000)
    for name, extra in (("put", ["env", "release", "sha256"]), ("point", ["env", "release"])):
        sub = commands.add_parser(name)
        for argument in extra:
            sub.add_argument(argument)
    args = parser.parse_args()
    root = Path(os.environ.get("FAKE_EGRET_ROOT", "/var/egret"))
    if args.command == "put":
        put(root, args.env, args.release, sys.stdin.buffer, args.sha256)
    elif args.command == "point":
        point(root, args.env, args.release)
    else:
        token = Path(os.environ["FAKE_EGRET_TOKEN_FILE"]).read_text().strip()
        server(root, token, port=args.port, host="0.0.0.0").serve_forever()


if __name__ == "__main__":
    main()
