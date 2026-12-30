"""K-4: what a piece of user code can do from where it runs. Reports codes, never a token."""
from __future__ import annotations

import asyncio
import hashlib
import json
import socket
import urllib.error
import urllib.request
from pathlib import Path

from airflow.triggers.base import BaseTrigger, TriggerEvent

EGRET = "http://fake-egret.egret-fake.svc:8000"
TOKEN_FILE = "/etc/egret/identity/token"
OTHER = {"shop-prod": "shop-staging", "shop-staging": "shop-prod"}
INSTANCE = {"shop-prod": "a", "shop-staging": "b"}


def token(token_file: str = TOKEN_FILE) -> str:
    return Path(token_file).read_text().strip()


def fingerprint(token_file: str = TOKEN_FILE) -> str:
    """Tells a renewed token from the old one without showing either."""
    return hashlib.sha256(token(token_file).encode()).hexdigest()[:12]


def status(path: str, body: dict | None = None, *, base: str = EGRET, token_file: str = TOKEN_FILE):
    """HTTP status Egret answers this pod with; "no_token" or "unreachable" without one."""
    try:
        headers = {"Authorization": f"Bearer {token(token_file)}"}
    except OSError:
        return "no_token"
    data = None if body is None else json.dumps(body).encode()
    try:
        with urllib.request.urlopen(
                urllib.request.Request(base + path, data=data, headers=headers), timeout=15) as response:
            return response.status
    except urllib.error.HTTPError as exc:
        return exc.code
    except OSError:
        return "unreachable"


def reach(host: str, port: int, timeout: float = 5) -> str:
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return "open"
    except OSError:
        return "closed"


def own(environment: str, **egret) -> dict:
    return {
        "token": status("/broker/token", {"environment": environment}, **egret),
        "release": status(f"/bundles/{environment}/r-0001.json", **egret),
    }


def boundary(environment: str, connect=reach, **egret) -> dict:
    other = OTHER[environment]
    mine, theirs = INSTANCE[environment], INSTANCE[other]
    return {
        "own_token": own(environment, **egret)["token"],
        "own_release": own(environment, **egret)["release"],
        "own_connection": status("/broker/connection",
                                 {"environment": environment, "name": "egret_engine"}, **egret),
        "other_token": status("/broker/token", {"environment": other}, **egret),
        "other_connection": status("/broker/connection",
                                   {"environment": other, "name": "egret_engine"}, **egret),
        "other_release": status(f"/bundles/{other}/r-0001.json", **egret),
        "own_api": connect(f"airflow-api-server.af-{mine}.svc", 8080),
        "other_api": connect(f"airflow-api-server.af-{theirs}.svc", 8080),
        "own_db": connect("postgres.af-db.svc" if mine == "a" else "postgres.af-b-db.svc", 5432),
        "other_db": connect("postgres.af-db.svc" if theirs == "a" else "postgres.af-b-db.svc", 5432),
        "kubernetes_api": connect("kubernetes.default.svc", 443),
    }


def parse_line(environment: str, **egret) -> str:
    """One line without quotes, so that it survives a JSON log."""
    answers = own(environment, **egret)
    return f"K4_PARSE_PROBE token={answers['token']} release={answers['release']}"


class IdentityTrigger(BaseTrigger):
    """Runs in the triggerer: what its own token gets."""

    def __init__(self, environment: str):
        super().__init__()
        self.environment = environment

    def serialize(self):
        return "egret_spike.probe.IdentityTrigger", {"environment": self.environment}

    async def run(self):
        yield TriggerEvent(await asyncio.to_thread(own, self.environment))
