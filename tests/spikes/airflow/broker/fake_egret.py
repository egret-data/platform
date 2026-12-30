#!/usr/bin/env python3
"""Fake Egret for the spikes: bundle downloads (K-3) and the identity broker (K-4).

  fake_egret.py serve [--port 8000]          FAKE_EGRET_ROOT, and one of
      FAKE_EGRET_TOKEN_FILE  one static bundle token (K-3)
      FAKE_EGRET_IDENTITY    pod identity, a JSON file (K-4, see `gate_from`)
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

try:
    import identity  # K-4; needs PyJWT, which the K-3 server does not
except ImportError:
    identity = None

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
        gate = self.server.gate
        if not gate and not hmac.compare_digest(given.encode(), f"Bearer {self.server.token}".encode()):
            return self._send(401, b"unauthorized")
        match = ROUTE.fullmatch(self.path)
        if gate:
            seen, measured = {"path": self.path}, {}
            try:
                namespace, account, pod = gate.pod(given)
                seen.update(namespace=namespace, service_account=account, pod=pod)
                if not match:
                    return self._send(404, b"not found")
                env, item = match.groups()
                gate.bundle(namespace, account, env)
            except identity.Refused as refused:
                return self._refuse(gate, seen, refused)
            if account == identity.WORKER and item != "current":
                measured = gate.measure_pin(namespace, pod, item.split(".", 1)[0])
            gate.audit({**seen, **measured, "result": 200})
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

    def do_POST(self):  # noqa: N802
        gate = self.server.gate
        if not gate or self.path not in ("/broker/token", "/broker/connection"):
            return self._send(404, b"not found")
        seen = {"path": self.path}
        try:
            namespace, account, pod = gate.pod(self.headers.get("Authorization", ""))
            seen.update(namespace=namespace, service_account=account, pod=pod)
            length = int(self.headers.get("Content-Length") or 0)
            try:
                asked = json.loads(self.rfile.read(min(length, 4096)))
                environment = asked["environment"]
                name = asked["name"] if self.path == "/broker/connection" else ""
                if not isinstance(environment, str) or not isinstance(name, str):
                    raise ValueError
            except (ValueError, KeyError, TypeError):
                raise identity.Refused(400, "bad_request") from None
            seen["environment"] = environment
            if self.path == "/broker/connection":
                seen["name"] = name
                answer = gate.connection(namespace, account, environment, name)
            else:
                answer = gate.engine_token(namespace, account, environment)
        except identity.Refused as refused:
            return self._refuse(gate, seen, refused)
        gate.audit({**seen, "result": 200})
        return self._send(200, json.dumps(answer).encode())

    def _refuse(self, gate, seen: dict, refused):
        gate.audit({**seen, "result": refused.code, "reason": refused.reason})
        return self._send(refused.code, json.dumps({"error": refused.reason}).encode())

    def _send_meta(self, env: str, release: str):
        sha256 = (self.server.root / "releases" / env / f"{release}.sha256").read_text()
        self._send(200, json.dumps({"release": release, "sha256": sha256}).encode())

    def _send(self, code: int, body: bytes):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def server(root: Path, token: str | None, *, port: int = 8000, host: str = "127.0.0.1", gate=None):
    if not token and not gate:
        raise ValueError("a static token or a pod identity gate is required")
    httpd = ThreadingHTTPServer((host, port), Handler)
    httpd.root, httpd.token, httpd.gate = Path(root), token, gate
    return httpd


def gate_from(path: Path):
    """The identity gate of a cluster run. Keys named here are generated at run time.

    {"jwks_file", "issuer", "audience", "engine_key_file", "engine_lifetime",
     "airflow_key_file", "connections": {"shop-prod": {"egret_engine": {...}}},
     "instances": {"af-a": {"environment", "api_url", "audience",
                                               "issuer", "workspace"}}}
    """
    import time
    import uuid

    import jwt

    config = json.loads(Path(path).read_text())
    instances = config["instances"]
    airflow_key = Path(config["airflow_key_file"]).read_text()

    def token_for(namespace: str) -> str:
        instance, now = instances[namespace], int(time.time())
        claims = {"sub": "egret-broker", "email": "broker@egret.example", "op": "read",
                  "read_extra": ["rendered"], "workspace": instance["workspace"],
                  "aud": instance["audience"], "iss": instance["issuer"], "iat": now,
                  "nbf": now, "exp": now + 60, "jti": uuid.uuid4().hex}
        return jwt.encode(claims, airflow_key, algorithm="ES256", headers={"kid": "egret-1"})

    return identity.Gate(
        jwks=json.loads(Path(config["jwks_file"]).read_text()),
        issuer=config["issuer"], audience=config["audience"],
        namespaces={name: instance["environment"] for name, instance in instances.items()},
        running=identity.airflow_running(
            {name: instance["api_url"] for name, instance in instances.items()}, token_for),
        engine_key=Path(config["engine_key_file"]).read_text(),
        engine_lifetime=config["engine_lifetime"],
        audit=lambda entry: print("audit " + json.dumps(entry), flush=True),
        connections=config.get("connections"),
    )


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
        gate = token = None
        if config := os.environ.get("FAKE_EGRET_IDENTITY"):
            gate = gate_from(Path(config))
        else:
            token = Path(os.environ["FAKE_EGRET_TOKEN_FILE"]).read_text().strip()
        server(root, token, port=args.port, host="0.0.0.0", gate=gate).serve_forever()


if __name__ == "__main__":
    main()
