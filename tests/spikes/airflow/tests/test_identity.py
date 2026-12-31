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
from airflow.sdk.exceptions import AirflowSecretsBackendAccessDenied  # noqa: E402

from egret_spike.bundle import BundleError, EgretReleaseBundle  # noqa: E402
from egret_spike.secrets import EgretSecretsBackend  # noqa: E402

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
            connections={
                "shop-prod": {"egret_engine": {"conn_type": "trino", "host": "trino.shop-prod", "port": 8443}},
                "shop-staging": {"egret_engine": {"conn_type": "trino", "host": "trino.shop-staging", "port": 8443},
                                 "staging_only": {"conn_type": "trino", "host": "trino.shop-staging", "port": 8443}},
            },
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

    def test_every_identity_reads_any_release_of_its_environment_only(self):
        for sa in ("airflow-worker", "airflow-dag-processor", "airflow-triggerer"):
            token = pod_token(sa=sa)
            for release in ("current", "r-0001", "r-0002"):
                with self.subTest(sa=sa, release=release):
                    self.assertEqual(self.get(token, release, env="shop-staging"), 403)
                    self.assertEqual(self.get(token, release), 200)

    def test_an_unknown_service_account_reads_nothing(self):
        self.assertEqual(self.get(pod_token(sa="default")), 401)
        self.assertEqual(self.get(pod_token()), 200)

    def test_a_download_needs_a_token(self):
        self.assertEqual(self.get(None), 401)
        self.assertEqual(self.egret.audit[-1]["reason"], "no_token")
        self.assertEqual(self.get(pod_token()), 200)


class MeasurementTest(Base):
    def fetch(self, instances, release="r-0001"):
        self.egret.instances["af-a"] = instances
        code = self.egret.call(f"/bundles/shop-prod/{release}.tar.gz", pod_token())[0]
        entry = self.egret.audit[-1]
        self.assertEqual((code, entry["result"]), (200, 200))  # measured, never decided
        return entry

    def test_records_whether_the_run_names_the_release(self):
        entry = self.fetch([instance("task-a1.af-a.svc", "r-0001")])
        self.assertEqual((entry["run_lookup"], entry["run_release"], entry["matches_fetch"]),
                         ("ok", "r-0001", True))
        entry = self.fetch([instance("task-a1", "r-0002")])
        self.assertEqual((entry["run_lookup"], entry["matches_fetch"]), ("ok", False))

    def test_records_why_the_run_is_unknown(self):
        cases = {
            "no_match": [instance("task-a9", "r-0001"), instance("task-a1", "r-0001", "success")],
            "many": [instance("task-a1", "r-0001"), instance("task-a1", "r-0002")],
            "no_version": [instance("task-a1", None)],
        }
        for expected, instances in cases.items():
            with self.subTest(expected):
                self.assertEqual(self.fetch(instances)["run_lookup"], expected)
        self.assertEqual(self.fetch(cases["no_match"])["running_hostnames"], ["task-a9"])

    def test_airflow_unreachable_is_recorded_and_the_fetch_works(self):
        def down(namespace):
            raise OSError("connection refused")

        self.egret.gate.running = down
        self.assertEqual(self.fetch([])["run_lookup"], "unavailable")


class ConnectionTest(Base):
    def connect(self, token, environment="shop-prod", name="egret_engine"):
        return self.egret.call("/broker/connection", token,
                               {"environment": environment, "name": name})

    def test_a_worker_gets_a_connection_of_its_environment_by_name(self):
        code, body = self.connect(pod_token())
        self.assertEqual((code, body["login"], body["host"]),
                         (200, "svc_dbt_shop_prod", "trino.shop-prod"))
        claims = jwt.decode(body["password"], ENGINE_KEY.public_key(), algorithms=["RS256"],
                            audience="trino")
        self.assertEqual(claims["sub"], "svc_dbt_shop_prod")
        self.assertNotIn(body["password"], json.dumps(self.egret.audit))

    def test_a_connection_with_its_own_password_keeps_it(self):
        self.egret.gate.connections["shop-prod"]["static"] = {
            "conn_type": "generic", "host": "h", "port": 1, "password": "not-a-jwt"}
        code, body = self.connect(pod_token(), name="static")
        self.assertEqual((code, body["password"], body["login"]), (200, "not-a-jwt", "svc_dbt_shop_prod"))

    def test_refusals(self):
        token = pod_token()
        self.assertEqual(self.connect(token, "shop-staging"), (403, {"error": "environment_not_mapped"}))
        self.assertEqual(self.connect(token, name="staging_only"), (404, {"error": "unknown_connection"}))
        self.assertEqual(self.connect(pod_token(sa="airflow-dag-processor"))[0], 401)
        self.assertEqual(self.connect(None)[0], 401)
        self.assertEqual(self.egret.call("/broker/connection", token, {"environment": "shop-prod"})[0], 400)
        self.assertEqual(self.connect(token)[0], 200)
        self.assertEqual(self.connect(pod_token("af-b"), "shop-staging", "staging_only")[0], 200)


    def claims(self, body):
        return jwt.decode(body["password"], ENGINE_KEY.public_key(), algorithms=["RS256"], audience="trino")

    def test_a_connection_can_give_its_token_a_lifetime_of_its_own(self):
        self.egret.gate.connections["shop-prod"]["long"] = {
            "conn_type": "trino", "host": "h", "port": 8443, "lifetime": 1200}
        _, long = self.connect(pod_token(), name="long")
        _, short = self.connect(pod_token())
        self.assertEqual([c["exp"] - c["iat"] for c in map(self.claims, (long, short))], [1200, 120])
        self.assertNotIn("lifetime", long)
        self.assertEqual(self.connect(pod_token(), name="long")[0], 200)  # the setting is not used up

    def test_a_connection_can_carry_the_token_in_extra_too(self):
        self.egret.gate.connections["shop-prod"]["trino"] = {
            "conn_type": "trino", "host": "h", "port": 8443, "token_extra": "jwt__token"}
        for _ in range(2):
            _, body = self.connect(pod_token(), name="trino")
            self.assertEqual(json.loads(body["extra"]), {"jwt__token": body["password"]})
        self.assertNotIn("token_extra", body)
        self.assertNotIn(body["password"], json.dumps(self.egret.audit))
        self.assertNotIn("extra", self.connect(pod_token())[1])


class PathTest(Base):
    def test_only_the_broker_paths_take_a_post(self):
        body = {"environment": "shop-prod"}
        self.assertEqual(self.egret.call("/broker/other", pod_token(), body)[0], 404)
        self.assertEqual(self.egret.call("/broker/token", pod_token(), body)[0], 200)

    def test_a_subject_that_disagrees_with_the_bound_claims_is_401(self):
        claims = jwt.decode(pod_token(), options={"verify_signature": False})
        claims["sub"] = "system:serviceaccount:af-b:airflow-worker"
        forged = jwt.encode(claims, CLUSTER_KEY, algorithm="RS256", headers={"kid": "cluster-1"})
        self.assertEqual(self.egret.ask(forged)[0], 401)
        self.assertEqual(self.egret.ask(pod_token())[0], 200)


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


class SecretsBackendTest(Base):
    def backend(self, environment="shop-prod", **token):
        folder = Path(tempfile.mkdtemp(prefix="secrets-"))
        (folder / "token").write_text(pod_token(**token))
        return EgretSecretsBackend(broker_url=self.egret.url, environment=environment,
                                   token_file=str(folder / "token"))

    def test_a_connection_by_name(self):
        conn = self.backend().get_connection("egret_engine")
        self.assertEqual((conn.conn_type, conn.host, conn.login),
                         ("trino", "trino.shop-prod", "svc_dbt_shop_prod"))
        self.assertTrue(conn.password.startswith("eyJ"))

    def test_an_unknown_name_is_left_to_other_backends(self):
        self.assertIsNone(self.backend().get_connection("staging_only"))

    def test_a_refusal_is_final_and_names_no_token(self):
        for case in ({"environment": "shop-staging"}, {"sa": "airflow-triggerer"}):
            with self.subTest(case), self.assertLogs("egret_spike.secrets") as logs:
                with self.assertRaises(AirflowSecretsBackendAccessDenied) as refused:
                    self.backend(**case).get_connection("egret_engine")
            self.assertNotIn("eyJ", str(refused.exception) + "".join(logs.output))
        self.assertIsNotNone(self.backend().get_connection("egret_engine"))

    def test_the_renewed_pod_token_is_used(self):
        backend = self.backend(lifetime=-30)
        with self.assertRaises(AirflowSecretsBackendAccessDenied):
            backend.get_connection("egret_engine")
        Path(backend.token_file).write_text(pod_token())
        self.assertIsNotNone(backend.get_connection("egret_engine"))

    def test_airflow_loads_it_for_workers_and_masks_the_password(self):
        from airflow.sdk._shared.secrets_masker import redact
        from airflow.sdk.configuration import ensure_secrets_loaded
        from airflow.sdk.execution_time.context import _mask_connection_secrets
        from airflow.sdk.execution_time.secrets import DEFAULT_SECRETS_SEARCH_PATH_WORKERS

        backend = self.backend()
        os.environ["AIRFLOW__WORKERS__SECRETS_BACKEND"] = "egret_spike.secrets.EgretSecretsBackend"
        os.environ["AIRFLOW__WORKERS__SECRETS_BACKEND_KWARGS"] = json.dumps({
            "broker_url": backend.broker_url, "environment": "shop-prod",
            "token_file": backend.token_file})
        first = ensure_secrets_loaded(default_backends=DEFAULT_SECRETS_SEARCH_PATH_WORKERS)[0]
        self.assertEqual(type(first).__name__, "EgretSecretsBackend")
        conn = first.get_connection("egret_engine")
        rendered = {"env": {"P": f"x {conn.password}"}}
        self.assertIn(conn.password, str(redact(rendered, "env")))  # control: unmasked before
        _mask_connection_secrets(conn)
        self.assertNotIn(conn.password, str(redact(rendered, "env")))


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
