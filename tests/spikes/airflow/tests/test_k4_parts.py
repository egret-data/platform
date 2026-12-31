#!/usr/bin/env python3
"""The parts of k4.sh that run without a cluster: the second instance, the fake Egret's
config, the pin measurement, the probe and the probe Dag. Manifests are read by the
Kubernetes models, which drop a field they do not know: a dropped field is a failure."""
from __future__ import annotations

import base64
import io
import json
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
LIB = ROOT / ("lib-k3" if (ROOT / "lib-k3").is_dir() else "lib")
sys.path[:0] = [str(LIB), str(ROOT / "image"), str(ROOT / "broker")]
MANIFESTS = ROOT / "manifests"

import yaml  # noqa: E402
from kubernetes import client  # noqa: E402

import k4_audit  # noqa: E402
import k4_config  # noqa: E402
import k4_redact  # noqa: E402
import k4_render  # noqa: E402
import releases  # noqa: E402
from egret_spike import probe  # noqa: E402

MODELS = {"ServiceAccount": "V1ServiceAccount", "NetworkPolicy": "V1NetworkPolicy",
          "Deployment": "V1Deployment", "Service": "V1Service", "ConfigMap": "V1ConfigMap",
          "Namespace": "V1Namespace", "Role": "V1Role", "RoleBinding": "V1RoleBinding",
          "Job": "V1Job", "Pod": "V1Pod"}


def dropped(given, kept, path=""):
    if isinstance(given, dict):
        missing = []
        for key, value in given.items():
            if not isinstance(kept, dict) or key not in kept:
                missing.append(f"{path}.{key}")
            else:
                missing += dropped(value, kept[key], f"{path}.{key}")
        return missing
    if isinstance(given, list):
        return [m for i, (a, b) in enumerate(zip(given, kept)) for m in dropped(a, b, f"{path}[{i}]")]
    return []


def read_strictly(document: dict) -> list[str]:
    api = client.ApiClient()
    model = api._ApiClient__deserialize(document, MODELS[document["kind"]])
    return dropped(document, api.sanitize_for_serialization(model))


def documents(text: str) -> list[dict]:
    return [d for d in yaml.safe_load_all(text) if d]


class ManifestTest(unittest.TestCase):
    def test_every_manifest_of_both_instances_has_only_known_fields(self):
        files = [*MANIFESTS.glob("*.yaml"), *(MANIFESTS / "k4").glob("*.yaml")]
        seen = 0
        for file in files:
            if "patch" in file.name:
                continue
            for text in (file.read_text(), k4_render.render(file.read_text())):
                for document in documents(text):
                    with self.subTest(file=file.name, name=document["metadata"]["name"]):
                        self.assertEqual(read_strictly(document), [])
                        seen += 1
                        if "worker.yaml" in document.get("data", {}):
                            self.assertEqual(read_strictly(yaml.safe_load(document["data"]["worker.yaml"])), [])
        self.assertGreater(seen, 40)
        self.assertEqual(
            read_strictly({"kind": "ServiceAccount", "apiVersion": "v1", "automountToken": False}),
            [".automountToken"])  # the reader does notice

    def test_instance_b_shares_no_name_with_a(self):
        files = [*MANIFESTS.glob("[023]*.yaml"), *MANIFESTS.glob("1*.yaml"), *MANIFESTS.glob("4*.yaml"),
                 *(MANIFESTS / "k4").glob("[iw]*.yaml"), MANIFESTS / "k4" / "airflow-env-patch.yaml"]
        for file in files:
            with self.subTest(file.name):
                self.assertNotRegex(k4_render.render(file.read_text()),
                                    r"\baf-a\b|\baf-db\b|shop-prod|egret-airflow-a\b|egret\.example/a\b")
        self.assertIn("egret-airflow-a0", k4_render.render("egret-airflow-a0"))  # the cluster's name

    def test_worker_pod_has_its_identity_and_backend(self):
        for text, environment in ((None, "shop-prod"), ("b", "shop-staging")):
            source = (MANIFESTS / "k4" / "worker-pod.yaml").read_text()
            source = source if text is None else k4_render.render(source)
            pod = yaml.safe_load(documents(source)[0]["data"]["worker.yaml"])
            env = {e["name"]: e["value"] for e in pod["spec"]["containers"][0]["env"]}
            self.assertEqual(env["EGRET_ENVIRONMENT"], environment)
            kwargs = json.loads(env["AIRFLOW__WORKERS__SECRETS_BACKEND_KWARGS"])
            self.assertEqual(kwargs["environment"], environment)
            self.assertFalse(pod["spec"]["automountServiceAccountToken"])
            projected = pod["spec"]["volumes"][0]["projected"]["sources"][0]["serviceAccountToken"]
            self.assertEqual((projected["audience"], projected["expirationSeconds"]), ("egret-broker", 600))


class ConfigTest(unittest.TestCase):
    def test_config_names_both_instances_as_their_manifests_do(self):
        config = k4_config.config("https://issuer")
        base = documents((MANIFESTS / "25-config.yaml").read_text())[0]["data"]
        for namespace, text in (("af-a", json.dumps(base)), ("af-b", k4_render.render(json.dumps(base)))):
            data, instance = json.loads(text), config["instances"][namespace]
            self.assertEqual(
                (instance["audience"], instance["issuer"], instance["workspace"]),
                (data["AIRFLOW__API_AUTH__JWT_AUDIENCE"], data["AIRFLOW__API_AUTH__JWT_ISSUER"],
                 data["EGRET_AIRFLOW_WORKSPACE"]))
        self.assertEqual(set(config["connections"]), {"shop-prod", "shop-staging"})
        canaries = [c["egret_static"]["password"] for c in config["connections"].values()]
        canaries += [c["egret_static"]["password"]
                     for c in k4_config.config("https://issuer")["connections"].values()]
        self.assertEqual(len(set(canaries)), 4)  # generated for each run and environment
        self.assertTrue(all(len(c) >= 32 and not c.startswith("eyJ") for c in canaries))
        self.assertNotIn("password", config["connections"]["shop-prod"]["egret_engine"])


class AuditTest(unittest.TestCase):
    def test_counts_what_airflow_said_at_each_fetch(self):
        lines = ["127.0.0.1 GET", 'audit {"result": 200, "path": "/broker/token"}'] + [
            "audit " + json.dumps({"result": 200, "path": "/p", **entry}) for entry in (
                {"pod": "p1", "run_lookup": "ok", "run_release": "r-0001", "matches_fetch": True},
                {"pod": "p2", "run_lookup": "ok", "run_release": "r-0002", "matches_fetch": False},
                {"pod": "p3", "run_lookup": "no_match", "running_hostnames": ["x"]})]
        self.assertEqual(k4_audit.pins(lines), {
            "worker_fetches": 3, "lookup": {"ok": 2, "no_match": 1}, "matched": 1,
            "mismatched": [["p2", "r-0002", "/p"]], "unmatched": [["p3", ["x"]]]})


class ProbeTest(unittest.TestCase):
    def test_probe_without_a_token_says_so_and_names_every_row_of_k4(self):
        answers = probe.boundary("shop-prod", connect=lambda host, port: host,
                                 token_file="/nonexistent")
        self.assertEqual(answers["own_token"], "no_token")
        self.assertEqual((answers["own_db"], answers["other_db"], answers["other_api"]),
                         ("postgres.af-db.svc", "postgres.af-b-db.svc", "airflow-api-server.af-b.svc"))
        script = (ROOT / "k4.sh").read_text() if (ROOT / "k4.sh").exists() else None
        if script:
            for row in answers:
                self.assertIn(f"{row}=", script)


class ParseLineTest(unittest.TestCase):
    def test_parse_line_has_no_quotes(self):
        line = probe.parse_line("shop-prod", token_file="/nonexistent")
        self.assertEqual(line, "K4_PARSE_PROBE token=no_token release=no_token")


class RedactTest(unittest.TestCase):
    def test_a_token_is_replaced_by_its_audience(self):
        def part(value):
            return base64.urlsafe_b64encode(json.dumps(value).encode()).decode().rstrip("=")

        token = f"{part({'alg': 'RS256'})}.{part({'aud': 'trino'})}.c2ln"
        text, seen = k4_redact.redact(f"password={token} other=eyJbroken and ***")
        self.assertEqual(text, "password=<jwt aud=trino> other=<jwt aud=?> and ***")
        self.assertEqual(seen, {"trino": 1, "?": 1})


class ProbeDagTest(unittest.TestCase):
    def test_the_release_holds_a_dag_that_imports(self):
        from airflow.dag_processing.dagbag import DagBag

        folder = Path(tempfile.mkdtemp(prefix="k4-"))
        with tarfile.open(fileobj=io.BytesIO(releases.build("r-0007", "k4"))) as tar:
            self.assertEqual(tar.getnames(), ["k4_probe.py"])
            tar.extractall(folder, filter="data")
        bag = DagBag(dag_folder=str(folder), bundle_name="t", bundle_path=folder)
        self.assertEqual(bag.import_errors, {})
        self.assertEqual(sorted(bag.dags["k4_probe"].task_ids),
                         ["boundary", "connection", "deferred", "long", "mapped", "retried", "templated"])
        self.assertEqual(set(bag.dags["k4_probe"].tags), {"r-0007"})  # a release is a new version


if __name__ == "__main__":
    unittest.main()
