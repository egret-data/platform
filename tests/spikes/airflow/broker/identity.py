"""K-4: who a pod is, and what the fake Egret gives it.

A pod presents its projected service account token (Egret's audience). The signature is
checked against the cluster's published keys, so no cluster-wide right is needed; a deleted
pod is not noticed until its token expires.

The namespace names the instance, and so the environment, and that is the whole rule: a pod
gets the engine token, the connections and the releases of its environment. No narrower rule
holds against a Dag author, who can replace a pod's labels and service account
(`pod_override`), and whose parse code can write Airflow's database.

For a worker's download the gate also records, without deciding anything by it, whether the
running task instance whose hostname is the pod names the release the pod asked for.
"""
from __future__ import annotations

import json
import time
import urllib.request
import uuid
from typing import Callable

import jwt

WORKER = "airflow-worker"
READERS = frozenset({"airflow-dag-processor", "airflow-triggerer"})


class Refused(Exception):
    def __init__(self, code: int, reason: str):
        super().__init__(reason)
        self.code, self.reason = code, reason


class Gate:
    def __init__(self, *, jwks: dict, issuer: str, audience: str, namespaces: dict[str, str],
                 running: Callable[[str], list[dict]], engine_key, engine_lifetime: int,
                 audit: Callable[[dict], None], engine_audience: str = "trino",
                 connections: dict[str, dict[str, dict]] | None = None):
        self.keys = {key["kid"]: jwt.PyJWK(key) for key in jwks["keys"]}
        self.issuer, self.audience = issuer, audience
        self.namespaces = namespaces
        self.running = running
        self.engine_key, self.engine_lifetime = engine_key, engine_lifetime
        self.engine_audience = engine_audience
        self.audit = audit
        self.connections = connections or {}

    # ------------------------------------------------------------------ who is asking
    def pod(self, authorization: str) -> tuple[str, str, str]:
        """(namespace, service account, pod name) of a valid pod-bound token, or 401."""
        scheme, _, token = authorization.partition(" ")
        if scheme.lower() != "bearer" or not token:
            raise Refused(401, "no_token")
        try:
            key = self.keys[jwt.get_unverified_header(token)["kid"]]
            claims = jwt.decode(
                token, key.key, algorithms=["RS256", "ES256"], audience=self.audience,
                issuer=self.issuer, options={"require": ["exp", "iat", "aud", "iss", "sub"]})
            bound = claims["kubernetes.io"]
            namespace = bound["namespace"]
            account = bound["serviceaccount"]["name"]
            pod = bound["pod"]["name"]
        except (jwt.InvalidTokenError, KeyError, TypeError) as exc:
            raise Refused(401, "bad_token") from exc
        if claims["sub"] != f"system:serviceaccount:{namespace}:{account}":
            raise Refused(401, "bad_token")
        return namespace, account, pod

    def _environment_of(self, namespace: str) -> str:
        environment = self.namespaces.get(namespace)
        if environment is None:
            raise Refused(403, "environment_not_mapped")
        return environment

    # ------------------------------------------------------------------ the broker
    def engine_token(self, namespace: str, account: str, environment: str,
                     lifetime: int | None = None) -> dict:
        if account != WORKER:
            raise Refused(401, "not_a_worker")
        if environment != self._environment_of(namespace):
            raise Refused(403, "environment_not_mapped")
        user = "svc_dbt_" + environment.replace("-", "_")
        lifetime = lifetime or self.engine_lifetime
        now = int(time.time())
        token = jwt.encode(
            {"sub": user, "aud": self.engine_audience, "iss": "egret-broker", "iat": now,
             "nbf": now, "exp": now + lifetime, "jti": uuid.uuid4().hex},
            self.engine_key, algorithm="RS256", headers={"kid": "egret-engine-1"})
        return {"token": token, "user": user, "expires_in": lifetime}

    def connection(self, namespace: str, account: str, environment: str, name: str) -> dict:
        """The environment's connection of that name. Its password is a fresh engine token,
        unless the connection has its own (the spike's masking canary). `lifetime` gives this
        connection's token its own, and `token_extra` also puts the token in that key of
        `extra`, where Cosmos's JWT profile mapping reads it."""
        grant = self.engine_token(namespace, account, environment)
        known = self.connections.get(environment, {}).get(name)
        if known is None:
            raise Refused(404, "unknown_connection")
        known = dict(known)
        if lifetime := known.pop("lifetime", None):
            grant = self.engine_token(namespace, account, environment, lifetime)
        if key := known.pop("token_extra", None):
            known["extra"] = json.dumps({**known.get("extra", {}), key: grant["token"]})
        return {"password": grant["token"], **known, "login": grant["user"]}

    # ------------------------------------------------------------------ releases
    def bundle(self, namespace: str, account: str, environment: str) -> None:
        """Raise unless this pod may read the releases of `environment`."""
        if account != WORKER and account not in READERS:
            raise Refused(401, "unknown_service_account")
        if environment != self._environment_of(namespace):
            raise Refused(403, "environment_not_mapped")

    def measure_pin(self, namespace: str, pod: str, release: str) -> dict:
        """What Airflow says about this pod's run while it fetches `release`. Never raises."""
        try:
            running = [ti for ti in self.running(namespace) if ti.get("state") == "running"]
        except (OSError, ValueError, KeyError, TypeError) as exc:
            return {"run_lookup": "unavailable", "lookup_error": type(exc).__name__}
        mine = [ti for ti in running if (ti.get("hostname") or "").split(".", 1)[0] == pod]
        if len(mine) != 1:
            return {"run_lookup": "many" if mine else "no_match",
                    "running_hostnames": sorted(str(ti.get("hostname")) for ti in running)}
        pinned = (mine[0].get("dag_version") or {}).get("bundle_version")
        if not pinned:
            return {"run_lookup": "no_version"}
        return {"run_lookup": "ok", "run_release": pinned, "matches_fetch": pinned == release}


def http_json(url: str, token: str) -> dict:
    request = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.load(response)


def airflow_running(api_urls: dict[str, str], token_for: Callable[[str], str],
                    fetch: Callable[[str, str], dict] = http_json) -> Callable[[str], list[dict]]:
    """The running task instances of the instance in a namespace, from its REST API."""
    def running(namespace: str) -> list[dict]:
        base = api_urls[namespace].rstrip("/")
        token = token_for(namespace)
        found: list[dict] = []
        while True:
            page = fetch(f"{base}/api/v2/dags/~/dagRuns/~/taskInstances?state=running"
                         f"&limit=100&offset={len(found)}", token)
            found += page["task_instances"]
            if not page["task_instances"] or len(found) >= page["total_entries"]:
                return found

    return running
