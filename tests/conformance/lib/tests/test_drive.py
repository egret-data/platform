#!/usr/bin/env python3
"""Unit tests for lib/drive (no Docker, no Egret): the driver's decisions, not its HTTP.

The module is loaded from the extensionless `lib/drive` file. A fake client stands in for Egret,
so a terminal failure is decided here and not by a real server.
"""
from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import sys
import tempfile
from pathlib import Path


def load_drive(harness: Path):
    loader = importlib.machinery.SourceFileLoader("drive", str(harness / "lib" / "drive"))
    spec = importlib.util.spec_from_loader("drive", loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class FakeClient:
    """Replays a list of run statuses and records what was asked for."""

    MAX_CALLS = 1000

    def __init__(self, statuses: list[str], run: dict | None = None):
        self.statuses = list(statuses)
        self.last = self.statuses[-1] if self.statuses else "running"
        self.run = run or {"id": "run-1"}
        self.calls: list[str] = []

    def _record(self, path: str) -> None:
        self.calls.append(path)
        if len(self.calls) > self.MAX_CALLS:
            raise AssertionError("poll loop without deadline")

    def get(self, path: str, accept: str | None = None):
        self._record(path)
        status = self.statuses.pop(0) if self.statuses else self.last
        return dict(self.run, status=status)

    def post(self, path: str, body=None):
        self._record(path)
        return dict(self.run, id="run-1", status="queued")


def main(harness: Path) -> int:
    drive = load_drive(harness)
    failures = 0

    def check(name: str, cond: bool, detail: str = "") -> None:
        nonlocal failures
        if cond:
            print(f"PASS  {name}")
        else:
            failures += 1
            print(f"FAIL  {name} {detail}", file=sys.stderr)

    # dbt statuses map onto the three outcomes compare knows.
    check("status: success/pass/warn -> success",
          drive.NODE_STATUS["success"] == "success" and drive.NODE_STATUS["pass"] == "success"
          and drive.NODE_STATUS["warn"] == "success")
    check("status: error/fail -> fail",
          drive.NODE_STATUS["error"] == "fail" and drive.NODE_STATUS["fail"] == "fail")
    check("status: skipped -> skip", drive.NODE_STATUS["skipped"] == "skip")

    # Job runs carry no `models` in the run detail: collect reads run_results.json instead.
    results = [{"unique_id": "model.jaffle_shop.orders", "status": "success"},
               {"unique_id": "test.jaffle_shop.not_null_orders_id", "status": "fail"}]
    check("run_results: nodes from the artifact",
          drive.nodes_from_results(results) == {
              "model.jaffle_shop.orders": "success",
              "test.jaffle_shop.not_null_orders_id": "fail",
          })

    class ArtifactClient:
        def get(self, path, accept=None):
            assert path.endswith("/artifacts/run_results.json"), path
            return {"results": results}

    check("run_results: used when the run has no models",
          drive.nodes_for_run(ArtifactClient(), {"project_id": "p"}, {"id": "run-1"}) ==
          drive.nodes_from_results(results))

    # A run that reaches error is a failed step, not a success.
    drive.time.sleep = lambda _seconds: None
    client = FakeClient(["running", "error"])
    try:
        drive.wait_for_run(client, {"project_id": "p"}, {"id": "run-1", "status": "running"}, timeout=2)
        check("terminal error: the step fails", False, "wait_for_run returned")
    except drive.DriveError as exc:
        check("terminal error: the step fails", "ended error" in str(exc), str(exc))

    # A run that succeeds is not failed by the poller.
    client = FakeClient(["success"])
    done = drive.wait_for_run(client, {"project_id": "p"}, {"id": "run-1", "status": "running"}, timeout=2)
    check("terminal success: the step passes", done["status"] == "success")

    # A run that never ends is a timeout, not a pass.
    client = FakeClient(["running"])
    try:
        drive.wait_for_run(client, {"project_id": "p"}, {"id": "run-1", "status": "running"}, timeout=0)
        check("run timeout: the step fails", False, "wait_for_run returned")
    except drive.DriveError as exc:
        check("run timeout: the step fails", "still running" in str(exc), str(exc))
    except AssertionError as exc:
        check("run timeout: the step fails", False, str(exc))

    # Scenario selectors become the dbt command's --select value.
    check("step command: run with select",
          drive.step_command("run", "dim_date") == (drive.project_name(), "build --select dim_date"))
    check("step command: seed plain", drive.step_command("seed")[1] == "seed")
    try:
        drive.step_command("run", "bad;select")
        check("step command: invalid select refused", False)
    except drive.DriveError as exc:
        check("step command: invalid select refused", exc.code == 2)

    # Unknown actions are refused (the scenario must not silently do nothing).
    try:
        drive.run_step(FakeClient([]), {}, {"project_id": "p"}, "s1", "deploy")
        check("unknown action: refused", False)
    except drive.DriveError as exc:
        check("unknown action: refused", exc.code == 2)

    # The seeded engine row must drop TLS verification: the stub certificate has other names.
    sql = drive.engine_bootstrap_sql({}, "db", "engine")
    check("engine sql: verify=false", '"verify":false' in sql)
    check("engine sql: dbt feature on", "'dbt', true" in sql)
    check("engine sql: engine linked to the database", "SET engine_id = e.id" in sql)

    # The engine key selects the engine; an unknown value is a usage error.
    check("engine: trino by default", drive.engine_of({"CONFORMANCE_ENGINE": "trino"}) == "trino")
    check("engine: starrocks", drive.engine_of({"CONFORMANCE_ENGINE": "starrocks"}) == "starrocks")
    try:
        drive.engine_of({"CONFORMANCE_ENGINE": "duckdb"})
        check("engine: unknown refused", False, "engine_of returned")
    except drive.DriveError as exc:
        check("engine: unknown refused", exc.code == 2, str(exc))

    # StarRocks: external engine name, JWT integration, run-as principal SQL and type mapping.
    env_sr = {"CONFORMANCE_STACK": "egretconf-starrocks-jaffle-shop-1234"}
    check("sr engine name: dashed and bounded",
          drive.starrocks_engine_name(env_sr) == "conf-egretconf-starrocks-jaffle-shop-1234")
    long_env = {"CONFORMANCE_STACK": "x" * 100}
    check("sr engine name: at most 63 chars",
          len(drive.starrocks_engine_name(long_env)) <= 63)
    create_sql = drive.starrocks_jwt_integration_create_sql(
        "http://egret:8080", "http://egret:8080/.well-known/jwks.json")
    check("sr integration: authentication_jwt and JWKS",
          'authentication_jwt' in create_sql
          and '"jwks_url"="http://egret:8080/.well-known/jwks.json"' in create_sql
          and '"required_issueer"' not in create_sql
          and '"required_issuer"="http://egret:8080"' in create_sql
          and '"principal_field"="preferred_username"' in create_sql)
    props = json.loads(drive.starrocks_jwt_properties(
        "http://egret:8080", "http://egret:8080/.well-known/jwks.json"))
    check("sr integration properties: all four fields",
          props == {
              "jwks_url": "http://egret:8080/.well-known/jwks.json",
              "principal_field": "preferred_username",
              "required_issuer": "http://egret:8080",
              "required_audience": "engine",
          }, repr(props))
    setup_sql = drive.starrocks_fe_setup_sql(
        "http://egret:8080", "http://egret:8080/.well-known/jwks.json",
        "svc_dbt_default_conformance", "conf_sr_dev")
    joined = "\n".join(setup_sql)
    check("sr setup: run-as JWT user", "IDENTIFIED WITH authentication_jwt" in joined
          and "svc_dbt_default_conformance" in joined)
    check("sr setup: target database and grants",
          "CREATE DATABASE IF NOT EXISTS `conf_sr_dev`" in joined
          and "GRANT ALL ON DATABASE `conf_sr_dev` TO USER 'svc_dbt_default_conformance'@'%'" in joined
          and "GRANT ALL ON ALL TABLES IN DATABASE `conf_sr_dev`" in joined
          and "GRANT USAGE ON CATALOG default_catalog" in joined)
    check("sr setup: jwt audience is engine", '"required_audience":"engine"' in joined)
    check("sr setup: jwt principal is preferred_username",
          '"principal_field":"preferred_username"' in joined)
    link_sql = drive.starrocks_link_sql({}, "conf_db", "conf-engine")
    check("sr link sql: engine row linked and dbt enabled",
          "engine_id = e.id" in link_sql and "conf-engine" in link_sql
          and "'dbt', true" in link_sql)
    check("sr values: int, decimal, null, date",
          drive.starrocks_value("42", "bigint") == 42
          and drive.starrocks_value("10.50", "decimal(10,2)") == 10.5
          and drive.starrocks_value("NULL", "varchar") is None
          and drive.starrocks_value("2018-01-01", "date") == "2018-01-01")

    # The external engine is registered through the control-plane API (never a direct INSERT).
    class EngineClient:
        def __init__(self):
            self.posts = []

        def find(self, path, name):
            assert path == "/api/control-plane/engines", path
            return None

        def post(self, path, body):
            self.posts.append((path, body))
            return {"id": "engine-1", **body}

    engine_client = EngineClient()
    sr_env = dict(env_sr, STARROCKS_ENGINE_HOST="starrocks", STARROCKS_ENGINE_PORT="9030")
    name = drive.ensure_starrocks_engine(engine_client, sr_env)
    path, body = engine_client.posts[0]
    check("sr engine registration: API path", path == "/api/control-plane/engines/external", path)
    check("sr engine registration: type and host",
          body["type"] == "starrocks" and body["host"] == "starrocks"
          and body["port"] == 9030 and body["rangerPluginVersion"] == "2.9.0")
    check("sr engine registration: name returned", name == body["name"])

    # ensure(): the database-create payload pins the extracted FE certificate (tls_cert) and
    # nothing drops it; the certificate must be non-empty.
    with tempfile.TemporaryDirectory() as tmp:
        cert_pem = "-----BEGIN CERTIFICATE-----\nconformance-ca\n-----END CERTIFICATE-----\n"
        cert_path = Path(tmp) / "cert.pem"
        cert_path.write_text(cert_pem)

        class EnsureClient:
            def __init__(self):
                self.posts = []
                self.logged_in = False

            def login(self, email, password):
                self.logged_in = True

            def find(self, path, name):
                if path.endswith("/databases") or path == "/api/control-plane/engines":
                    return None
                if path.endswith("/git-secrets"):
                    return {"id": "secret-1"}
                if path.endswith("/dbt/projects"):
                    return {"id": "project-1"}
                if path.endswith("/environments"):
                    return {
                        "id": "env-1",
                        "target_schema": "conf_sr_dev",
                        "run_as": {"principal": "svc_dbt_default_conformance"},
                    }
                return None

            def post(self, path, body=None):
                self.posts.append((path, body))
                return {"id": "new-1", **(body or {})}

        ensure_client = EnsureClient()
        ensure_env = {
            "CONFORMANCE_STACK": "egretconf-starrocks-jaffle-shop-1234",
            "CONFORMANCE_SCHEMA_PREFIX": "conf_sr_1234",
            "CONFORMANCE_ENGINE": "starrocks",
            "CONFORMANCE_OUT_DIR": tmp,
            "CONFORMANCE_PROJECT": "starrocks_jaffle_shop",
            "CONFORMANCE_GIT_URL": "https://githost-stub:8443/x.git",
            "STARROCKS_ENGINE_HOST": "starrocks",
            "STARROCKS_ENGINE_PORT": "9030",
            "STARROCKS_TLS_CERT_FILE": str(cert_path),
            "EGRET_ADMIN_EMAIL": "admin@egret.local",
            "EGRET_ADMIN_PASSWORD": "pw",
        }
        bootstraps = []
        old_psql = drive.psql
        old_bootstrap = drive.bootstrap_starrocks_fe
        old_environ = os.environ.copy()
        try:
            drive.psql = lambda env, sql: None
            drive.bootstrap_starrocks_fe = lambda env, principal, schema: bootstraps.append(
                (principal, schema))
            os.environ.update(ensure_env)
            drive.ensure(ensure_client, ensure_env, {})
        finally:
            drive.psql = old_psql
            drive.bootstrap_starrocks_fe = old_bootstrap
            os.environ.clear()
            os.environ.update(old_environ)
        db_body = next(body for path, body in ensure_client.posts
                       if path.endswith("/databases") and body)
        check("sr database create: engine is starrocks", db_body.get("engine") == "starrocks")
        pinned = (db_body.get("options") or {}).get("tls_cert", "")
        check("sr database create: carries non-empty tls_cert pin",
              pinned == cert_pem and bool(pinned.strip()), repr(pinned[:40]))
        check("sr ensure: bootstraps with the run-as principal",
              bootstraps == [("svc_dbt_default_conformance", "conf_sr_dev")])

    # bootstrap_starrocks_fe: the FE gets the JWT integration, the auth chain and the user/grants.
    with tempfile.TemporaryDirectory() as tmp:
        calls = []
        old_mysql = drive.starrocks_mysql
        try:
            def fake_mysql(env, sql, query=False):
                calls.append((sql, query))
                return []
            drive.starrocks_mysql = fake_mysql
            drive.bootstrap_starrocks_fe({
                "EGRET_ISSUER": "http://egret:8080",
                "EGRET_JWKS_URL": "http://egret:8080/.well-known/jwks.json",
            }, "svc_dbt_default_conformance", "conf_sr_dev")
        finally:
            drive.starrocks_mysql = old_mysql
        bootstrap_sql = calls[-1][0]
        check("sr bootstrap: creates the JWT integration",
              "CREATE SECURITY INTEGRATION egret_oidc" in bootstrap_sql
              and 'authentication_jwt' in bootstrap_sql)
        check("sr bootstrap: sets authentication_chain",
              '"authentication_chain"="native,egret_oidc"' in bootstrap_sql)
        check("sr bootstrap: creates the run-as user and grants",
              "CREATE USER IF NOT EXISTS 'svc_dbt_default_conformance'@'%' "
              "IDENTIFIED WITH authentication_jwt" in bootstrap_sql
              and "GRANT ALL ON DATABASE `conf_sr_dev` TO USER 'svc_dbt_default_conformance'@'%'" in bootstrap_sql
              and "GRANT ALL ON ALL TABLES IN DATABASE `conf_sr_dev`" in bootstrap_sql)

    # StarRocks collect reads tables/columns over the MySQL port and writes rows as JSON.
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["CONFORMANCE_ACTUAL_DIR"] = tmp
        client = FakeClient([], run={"id": "run-sr", "status": "success",
                                     "models": [{"unique_id": "model.jaffle_shop.customers",
                                                 "status": "success"}]})
        old_tables = drive.starrocks_collect_tables
        old_trino = drive.trino_query
        try:
            drive.starrocks_collect_tables = lambda env: {
                "customers": [{"customer_id": 1, "first_name": "Michael"}]
            }
            drive.trino_query = lambda *a, **k: (_ for _ in ()).throw(AssertionError("trino used"))
            drive.collect(client, {"CONFORMANCE_ENGINE": "starrocks"}, {
                "project_id": "p", "last_run": "run-sr", "target_schema": "conf_sr_dev",
            })
        finally:
            drive.starrocks_collect_tables = old_tables
            drive.trino_query = old_trino
        tables = json.loads((Path(tmp) / "tables.json").read_text())
        nodes = json.loads((Path(tmp) / "nodes.json").read_text())
        check("sr collect: tables are rows",
              tables == {"customers": [{"customer_id": 1, "first_name": "Michael"}]})
        check("sr collect: nodes map outcomes",
              nodes == {"model.jaffle_shop.customers": "success"})

    # StarRocks collect lists tables across every non-system schema, like Trino, and never
    # lists a system schema (information_schema, _statistics_, sys) or reads its rows.
    sr_queries: list[str] = []
    old_mysql = drive.starrocks_mysql
    try:
        def fake_sr_mysql(env, sql, query=False):
            sr_queries.append(sql)
            if "information_schema.tables" in sql:
                return [
                    ["information_schema", "tables"],
                    ["_statistics_", "column_statistics"],
                    ["sys", "grants"],
                    ["conf_sr_dev", "customers"],
                    ["dim", "dim_date"],
                ]
            if "information_schema.columns" in sql:
                return [["id", "bigint"]]
            if "`conf_sr_dev`.`customers`" in sql:
                return [["1"]]
            if "`dim`.`dim_date`" in sql:
                return [["7"]]
            if any(f"`{schema}`." in sql for schema in
                   ("information_schema", "_statistics_", "sys")):
                return [["9"]]
            raise AssertionError(f"unexpected StarRocks query: {sql}")

        drive.starrocks_mysql = fake_sr_mysql
        tables = drive.collect_tables(
            {"CONFORMANCE_ENGINE": "starrocks", "CONFORMANCE_STACK": "s"},
            {"target_schema": "conf_sr_dev"},
        )
    finally:
        drive.starrocks_mysql = old_mysql
    check("sr collect: lists tables across non-system schemas",
          tables == {"customers": [{"id": 1}], "dim_date": [{"id": 7}]}, repr(tables))
    check("sr collect: system schemas not listed",
          not any(name in tables for name in
                  ("information_schema", "_statistics_", "sys",
                   "tables", "column_statistics", "grants")), repr(tables))
    check("sr collect: no rows queried from system schemas",
          not any(bad in query for query in sr_queries if "information_schema.tables" not in query
                  for bad in ("`information_schema`.", "`_statistics_`.", "`sys`.",
                              "'information_schema'", "'_statistics_'", "'sys'")),
          repr(sr_queries))

    # Two non-system schemas with the same table name are ambiguous: StarRocks collect fails
    # with the same error as Trino instead of overwriting one table with the other.
    old_mysql = drive.starrocks_mysql
    try:
        def duplicate_sr_mysql(env, sql, query=False):
            if "information_schema.tables" in sql:
                return [["conf_sr_dev", "customers"], ["dim", "customers"]]
            if "information_schema.columns" in sql:
                return [["id", "bigint"]]
            return [["1"]]

        drive.starrocks_mysql = duplicate_sr_mysql
        try:
            drive.collect_tables({"CONFORMANCE_ENGINE": "starrocks"},
                                 {"target_schema": "conf_sr_dev"})
            check("sr collect: duplicate table name across schemas refused", False,
                  "collect_tables returned")
        except drive.DriveError as exc:
            check("sr collect: duplicate table name across schemas refused",
                  "appears in schemas" in str(exc) and "conf_sr_dev" in str(exc)
                  and "dim" in str(exc), str(exc))
    finally:
        drive.starrocks_mysql = old_mysql

    # collect writes the three files compare reads, tables as row objects.
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["CONFORMANCE_ACTUAL_DIR"] = tmp
        client = FakeClient([], run={
            "id": "run-1",
            "status": "success",
            "models": [
                {"unique_id": "model.jaffle_shop.customers", "status": "pass"},
                {"unique_id": "model.jaffle_shop.orders", "status": "error"},
            ],
        })
        queries = []

        def fake_trino(url, sql):
            queries.append(sql)
            if "information_schema" in sql:
                return (
                    ["table_schema", "table_name"],
                    [["conf_dev", "customers"], ["dim", "dim_date"]],
                )
            if "dim_date" in sql:
                return (["date_day"], [["2026-01-01"]])
            return (["id", "amount"], [[1, 10]])

        drive.trino_query = fake_trino
        drive.collect(client, {"TRINO_BASE_URL": "http://trino.invalid"}, {
            "project_id": "p", "last_run": "run-1", "target_schema": "conf_dev",
        })
        tables = json.loads((Path(tmp) / "tables.json").read_text())
        nodes = json.loads((Path(tmp) / "nodes.json").read_text())
        assets = json.loads((Path(tmp) / "assets.json").read_text())
        check("collect: tables are rows", tables == {
            "customers": [{"id": 1, "amount": 10}],
            "dim_date": [{"date_day": "2026-01-01"}],
        })
        check("collect: tables across target and custom schemas",
              "table_schema <> 'information_schema'" in queries[0]
              and any('memory."dim"."dim_date"' in q for q in queries))
        check("collect: nodes map outcomes",
              nodes == {"model.jaffle_shop.customers": "success",
                        "model.jaffle_shop.orders": "fail"})
        check("collect: assets empty list", assets == [])

    # Scenario step fields are read from scenario.yaml by step id.
    step = drive.scenario_step(
        harness / "projects" / "g2_dataset_conditions" / "scenario.yaml",
        "only_a_no_consumer",
    )
    check("scenario step: action/target/partition/expect",
          step.get("action") == "consumer" and step.get("target") == "consumer"
          and step.get("partition") == "2026-01-01" and step.get("expect_runs") == "0",
          repr(step))

    # G2 asset flow: a consumer step with expect 0 records a mismatch when a run appears (no
    # raise: compare reports it), and an expect > 0 wait that never arrives exits 5.
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["CONFORMANCE_OUT_DIR"] = tmp
        os.environ["CONFORMANCE_ACTUAL_DIR"] = tmp

        class ListClient:
            def __init__(self, runs):
                self.runs = runs

            def get(self, path, accept=None):
                assert "/runs?" in path, path
                return {"items": list(self.runs), "next_cursor": None}

        appeared = [{"id": "c1", "pipeline": "consumer", "partition": "2026-01-01",
                     "status": "success", "queued_at": "2026-01-01T00:00:00Z"}]
        state: dict = {"project_id": "p", "environment_id": "e"}
        check_obs = drive.observe_consumer(
            ListClient(appeared), state, "only_a_no_consumer", "consumer", "2026-01-01",
            expect=0, timeout=0, settle=0,
        )
        check("expect 0 consumer: a run appearing is recorded as a mismatch",
              check_obs["ok"] is False and check_obs["observed"] == 1, repr(check_obs))

        try:
            drive.observe_consumer(
                ListClient([]), state, "consumer_wait", "consumer", "2026-01-02",
                expect=1, timeout=0, settle=0,
            )
            check("consumer wait timeout: exit 5", False, "observe_consumer returned")
        except drive.DriveError as exc:
            code = exc.code
            check("consumer wait timeout: exit 5", code == 5, str(code))
            check("consumer wait timeout: names the step",
                  "consumer_wait" in str(exc), str(exc))

        # collect writes pipeline runs, consumer-step observations and asset/run events.
        runs = [
            {"id": "a1", "pipeline": "produce_a", "partition": "2026-01-01",
             "status": "success", "queued_at": "2026-01-01T00:00:01Z"},
            {"id": "a2", "pipeline": "produce_a", "partition": "2026-01-01",
             "status": "success", "queued_at": "2026-01-01T00:00:02Z"},
            {"id": "c1", "pipeline": "consumer", "partition": "2026-01-01",
             "status": "success", "queued_at": "2026-01-01T00:00:03Z"},
        ]
        flow_state = {
            "project_id": "p", "environment_id": "e", "target_schema": "conf_dev",
            "asset_flow": True,
            "asset_events": [{"asset": "raw_a", "event": "published", "partition": "2026-01-01"}],
            "consumer_checks": {
                "only_a_no_consumer": {"pipeline": "consumer", "partition": "2026-01-01",
                                       "expect": 0, "observed": 1, "ok": False},
            },
        }
        drive.trino_query = lambda url, sql: (
            (["table_schema", "table_name"], [["conf_dev", "consumer"]])
            if "information_schema" in sql
            else (["id", "src"], [[4, "consumer"]])
        )
        drive.collect(ListClient(runs), {"TRINO_BASE_URL": "http://trino.invalid"}, flow_state)
        nodes = json.loads((Path(tmp) / "nodes.json").read_text())
        assets = json.loads((Path(tmp) / "assets.json").read_text())
        check("collect asset flow: consumer runs and occurrences",
              nodes == {
                  "produce_a@2026-01-01#1": "success",
                  "produce_a@2026-01-01#2": "success",
                  "consumer@2026-01-01#1": "success",
                  "consumer_step.only_a_no_consumer": "fail",
              }, repr(nodes))
        check("collect asset flow: published event and consumer run event",
              assets == [
                  {"asset": "raw_a", "event": "published", "partition": "2026-01-01"},
                  {"asset": "consumer", "event": "run", "partition": "2026-01-01",
                   "occurrence": 1},
              ], repr(assets))

    # A table name in two schemas is ambiguous: collect must fail instead of overwriting.
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["CONFORMANCE_ACTUAL_DIR"] = tmp
        old_trino = drive.trino_query
        try:
            def duplicate_trino(url, sql):
                if "information_schema" in sql:
                    return (["table_schema", "table_name"],
                            [["conf_dev", "customers"], ["dim", "customers"]])
                return (["id"], [[1]])
            drive.trino_query = duplicate_trino
            try:
                drive.collect(client, {"TRINO_BASE_URL": "http://trino.invalid"}, {
                    "project_id": "p", "last_run": "run-1", "target_schema": "conf_dev",
                })
                check("collect: duplicate table name across schemas refused", False, "collect returned")
            except drive.DriveError as exc:
                check("collect: duplicate table name across schemas refused",
                      "appears in schemas" in str(exc) and "conf_dev" in str(exc)
                      and "dim" in str(exc), str(exc))
        finally:
            drive.trino_query = old_trino

    print(f"\ndrive tests: {'ok' if failures == 0 else str(failures) + ' failed'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
