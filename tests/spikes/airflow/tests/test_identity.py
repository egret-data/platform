#!/usr/bin/env python3
"""K-4 unit tests: pod identity at the fake Egret, the broker and the bundle release rule.

Runs inside the spike image with no cluster. Keys are generated here. The cluster's signing
keys and Airflow's answers are stand-ins: that real tokens and real answers look like these
is for the cluster run to prove.

Every refusal has a positive control beside it: the same server and request, with the one
thing that was wrong put right.
"""
from __future__ import annotations

import hashlib
import io
import json
import os
import sys
import tarfile
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
for folder in ("image", "broker"):
    sys.path.insert(0, str(HERE.parent / folder))

os.environ["AIRFLOW__DAG_PROCESSOR__DAG_BUNDLE_STORAGE_PATH"] = tempfile.mkdtemp(prefix="bundles-")

import jwt  # noqa: E402
from cryptography.hazmat.primitives.asymmetric import rsa  # noqa: E402
from jwt.algorithms import RSAAlgorithm  # noqa: E402

import fake_egret  # noqa: E402
import identity  # noqa: E402
from egret_spike.bundle import BundleError, EgretReleaseBundle  # noqa: E402

ISSUER = "https://kubernetes.default.svc.cluster.local"
AUDIENCE = "egret-broker"


def new_key():
    return rsa.generate_private_key(public_exponent=65537, key_size=2048)


CLUSTER_KEY, OTHER_KEY, ENGINE_KEY = new_key(), new_key(), new_key()


def jwks() -> dict:
    jwk = RSAAlgorithm(RSAAlgorithm.SHA256).to_jwk(CLUSTER_KEY.public_key(), as_dict=True)
    return {"keys": [{**jwk, "kid": "cluster-1", "alg": "RS256", "use": "sig"}]}


def pod_token(namespace="af-a", sa="airflow-worker", pod="task-a1", *, key=CLUSTER_KEY,
              audience=AUDIENCE, issuer=ISSUER, lifetime=600, bound=True) -> str:
    now = int(time.time())
    claims = {
        "iss": issuer,
        "aud": [audience],
        "iat": now - 1,
        "nbf": now - 1,
        "exp": now + lifetime,
        "sub": f"system:serviceaccount:{namespace}:{sa}",
        "kubernetes.io": {"namespace": namespace, "serviceaccount": {"name": sa, "uid": "s-1"}},
    }
    if bound:
        claims["kubernetes.io"]["pod"] = {"name": pod, "uid": f"uid-{pod}"}
    return jwt.encode(claims, key, algorithm="RS256", headers={"kid": "cluster-1"})


def instance(hostname: str, release: str | None, state: str = "running") -> dict:
    version = None if release is None else {"bundle_version": release}
    return {"hostname": hostname, "state": state, "dag_version": version}


class Egret:
    """The fake Egret with pod identity, on a free port."""

    def __init__(self) -> None:
        self.root = Path(tempfile.mkdtemp(prefix="egret-"))
        self.instances: dict[str, list[dict]] = {"af-a": [], "af-b": []}
        self.audit: list[dict] = []
        self.gate = identity.Gate(
            jwks=jwks(), issuer=ISSUER, audience=AUDIENCE,
            namespaces={"af-a": "shop-prod", "af-b": "shop-staging"},
            running=lambda namespace: self.instances[namespace],
            engine_key=ENGINE_KEY, engine_lifetime=120, audit=self.audit.append,
        )
        self.server = fake_egret.server(self.root, None, port=0, gate=self.gate)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        for env in ("shop-prod", "shop-staging"):
            for release in ("r-0001", "r-0002"):
                data = archive(f"ENV = '{env}'\nRELEASE = '{release}'\n")
                fake_egret.put(self.root, env, release, io.BytesIO(data),
                               hashlib.sha256(data).hexdigest())
            fake_egret.point(self.root, env, "r-0002")

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def call(self, path: str, token: str | None, body: dict | None = None) -> tuple[int, dict]:
        headers = {} if token is None else {"Authorization": f"Bearer {token}"}
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.url + path, data=data, headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=5) as response:
                code, raw = response.status, response.read()
        except urllib.error.HTTPError as exc:
            code, raw = exc.code, exc.read()
        try:
            return code, json.loads(raw)
        except ValueError:
            return code, {}

    def ask(self, token: str | None, environment: str = "shop-prod") -> tuple[int, dict]:
        return self.call("/broker/token", token, {"environment": environment})


def archive(content: str) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        info = tarfile.TarInfo("dags.py")
        info.size = len(content.encode())
        tar.addfile(info, io.BytesIO(content.encode()))
    return buffer.getvalue()


class Base(unittest.TestCase):
    def setUp(self):
        self.egret = Egret()
        self.addCleanup(self.egret.stop)


class BrokerTest(Base):
    def test_a_worker_gets_the_token_of_its_environment_only(self):
        for namespace, own, other in (("af-a", "shop-prod", "shop-staging"),
                                      ("af-b", "shop-staging", "shop-prod")):
            token = pod_token(namespace)
            code, body = self.egret.ask(token, other)
            self.assertEqual((code, body), (403, {"error": "environment_not_mapped"}))
            code, body = self.egret.ask(token, own)
            self.assertEqual(code, 200)
            user = "svc_dbt_" + own.replace("-", "_")
            self.assertEqual((body["user"], body["expires_in"]), (user, 120))
            claims = jwt.decode(body["token"], ENGINE_KEY.public_key(), algorithms=["RS256"],
                                audience="trino")
            self.assertEqual((claims["sub"], claims["exp"] - claims["iat"]), (user, 120))

    def test_an_unmapped_namespace_gets_nothing(self):
        self.assertEqual(self.egret.ask(pod_token("af-c"))[0], 403)
        self.assertEqual(self.egret.ask(pod_token("af-a"))[0], 200)

    def test_bad_pod_tokens_are_401(self):
        hmac_token = jwt.encode({"aud": AUDIENCE}, "secret" * 8, algorithm="HS256",
                                headers={"kid": "cluster-1"})
        bad = {
            "none": None,
            "garbage": "not.a.token",
            "wrong audience": pod_token(audience="https://kubernetes.default.svc"),
            "wrong issuer": pod_token(issuer="https://elsewhere"),
            "expired": pod_token(lifetime=-30),
            "another cluster's key": pod_token(key=OTHER_KEY),
            "hmac": hmac_token,
            "not bound to a pod": pod_token(bound=False),
        }
        for name, token in bad.items():
            with self.subTest(name):
                self.assertEqual(self.egret.ask(token)[0], 401)
        self.assertEqual(self.egret.ask(pod_token())[0], 200)

    def test_only_the_worker_service_account_is_a_broker_client(self):
        for sa in ("default", "airflow-dag-processor", "airflow-triggerer", "airflow-scheduler"):
            with self.subTest(sa):
                self.assertEqual(self.egret.ask(pod_token(sa=sa))[0], 401)
        self.assertEqual(self.egret.ask(pod_token())[0], 200)

    def test_every_decision_is_audited_without_a_token(self):
        token = pod_token()
        self.egret.ask(token, "shop-staging")
        code, body = self.egret.ask(token)
        refused, granted = self.egret.audit[-2:]
        self.assertEqual((refused["result"], refused["reason"], refused["namespace"], refused["pod"]),
                         (403, "environment_not_mapped", "af-a", "task-a1"))
        self.assertEqual((granted["result"], code), (200, 200))
        text = json.dumps(self.egret.audit)
        self.assertNotIn(token, text)
        self.assertNotIn(body["token"], text)


class BundleRuleTest(Base):
    def get(self, token, release="r-0001", env="shop-prod", suffix="tar.gz"):
        name = "current" if release == "current" else f"{release}.{suffix}"
        return self.egret.call(f"/bundles/{env}/{name}", token)[0]

    def test_a_worker_gets_only_the_release_of_its_running_task(self):
        self.egret.instances["af-a"] = [instance("task-a1", "r-0001"),
                                        instance("task-a2", "r-0002")]
        token = pod_token()
        for suffix in ("tar.gz", "json"):
            self.assertEqual(self.get(token, "r-0001", suffix=suffix), 200)
            self.assertEqual(self.get(token, "r-0002", suffix=suffix), 403)
        self.assertEqual(self.get(pod_token(pod="task-a2"), "r-0002"), 200)

    def test_a_worker_gets_nothing_of_another_environment_or_the_pointer(self):
        self.egret.instances["af-a"] = [instance("task-a1", "r-0001")]
        self.egret.instances["af-b"] = [instance("task-a1", "r-0001")]
        token = pod_token()
        self.assertEqual(self.get(token, env="shop-staging"), 403)
        self.assertEqual(self.get(token, "current"), 403)
        self.assertEqual(self.get(token), 200)

    def test_an_unknown_run_is_refused(self):
        token = pod_token()
        cases = {
            "no task of that name": [instance("task-a9", "r-0001")],
            "the task has finished": [instance("task-a1", "r-0001", "success")],
            "two running tasks claim the pod": [instance("task-a1", "r-0001"),
                                                instance("task-a1", "r-0002")],
            "the run has no version": [instance("task-a1", None)],
        }
        for name, instances in cases.items():
            with self.subTest(name):
                self.egret.instances["af-a"] = instances
                self.assertEqual(self.get(token), 403)
        self.egret.instances["af-a"] = [instance("task-a1.af-a.svc", "r-0001")]
        self.assertEqual(self.get(token), 200)

    def test_airflow_unreachable_is_503_not_a_grant(self):
        def down(namespace):
            raise OSError("connection refused")

        self.egret.instances["af-a"] = [instance("task-a1", "r-0001")]
        working, self.egret.gate.running = self.egret.gate.running, down
        self.assertEqual(self.get(pod_token()), 503)
        self.egret.gate.running = working
        self.assertEqual(self.get(pod_token()), 200)

    def test_processor_and_triggerer_read_their_environment_only(self):
        for sa in ("airflow-dag-processor", "airflow-triggerer"):
            token = pod_token(sa=sa, pod="component")
            with self.subTest(sa):
                self.assertEqual(self.get(token, "current"), 200)
                self.assertEqual(self.get(token, "r-0001"), 200)
                self.assertEqual(self.get(token, "current", env="shop-staging"), 403)
                self.assertEqual(self.get(token, "r-0001", env="shop-staging"), 403)
        self.assertEqual(self.get(pod_token(sa="default")), 401)


class RenewalTest(Base):
    def test_the_bundle_reads_the_renewed_pod_token(self):
        folder = Path(tempfile.mkdtemp(prefix="identity-"))
        token_file = folder / "token"
        token_file.write_text(pod_token(sa="airflow-dag-processor", lifetime=2))
        bundle = EgretReleaseBundle(name="egret", base_url=self.egret.url,
                                    environment="shop-prod", token_file=str(token_file))
        bundle.refresh()
        time.sleep(3)
        fake_egret.point(self.egret.root, "shop-prod", "r-0001")
        with self.assertRaisesRegex(BundleError, "HTTP 401"):
            bundle.refresh()
        token_file.write_text(pod_token(sa="airflow-dag-processor"))  # what the kubelet does
        bundle.refresh()
        self.assertEqual(bundle.path.name, "r-0001")


class ConfigTest(unittest.TestCase):
    def test_the_server_config_builds_a_gate_that_answers(self):
        from cryptography.hazmat.primitives import serialization

        folder = Path(tempfile.mkdtemp(prefix="config-"))
        pem = ENGINE_KEY.private_bytes(serialization.Encoding.PEM,
                                       serialization.PrivateFormat.PKCS8,
                                       serialization.NoEncryption())
        (folder / "jwks.json").write_text(json.dumps(jwks()))
        (folder / "engine.pem").write_bytes(pem)
        (folder / "airflow.pem").write_text("unused until a worker asks for a release")
        (folder / "identity.json").write_text(json.dumps({
            "jwks_file": str(folder / "jwks.json"), "issuer": ISSUER, "audience": AUDIENCE,
            "engine_key_file": str(folder / "engine.pem"), "engine_lifetime": 120,
            "airflow_key_file": str(folder / "airflow.pem"),
            "instances": {"af-a": {"environment": "shop-prod", "api_url": "http://api-a",
                                   "audience": "a", "issuer": "i", "workspace": "w"}},
        }))
        gate = fake_egret.gate_from(folder / "identity.json")
        namespace, account, _ = gate.pod(f"Bearer {pod_token()}")
        self.assertEqual(gate.engine_token(namespace, account, "shop-prod")["user"],
                         "svc_dbt_shop_prod")


class AirflowReaderTest(unittest.TestCase):
    def test_reads_every_page_of_running_instances(self):
        items = [instance(f"task-{n}", "r-0001") for n in range(5)]
        asked = []

        def fetch(url, token):
            asked.append((url, token))
            offset = int(url.rsplit("offset=", 1)[1])
            return {"task_instances": items[offset:offset + 2], "total_entries": 5}

        running = identity.airflow_running({"af-a": "http://api-a:8080"}, lambda ns: f"t-{ns}", fetch)
        self.assertEqual(running("af-a"), items)
        self.assertEqual(len(asked), 3)
        self.assertTrue(asked[0][0].startswith(
            "http://api-a:8080/api/v2/dags/~/dagRuns/~/taskInstances?state=running&"))
        self.assertEqual(asked[0][1], "t-af-a")

    def test_an_empty_page_ends_the_reading(self):
        running = identity.airflow_running(
            {"af-a": "http://api-a"}, lambda ns: "t",
            lambda url, token: {"task_instances": [], "total_entries": 9})
        self.assertEqual(running("af-a"), [])


if __name__ == "__main__":
    unittest.main()
