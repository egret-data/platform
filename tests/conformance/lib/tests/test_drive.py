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
        drive.trino_query = lambda url, sql: (
            (["table_name"], [["customers"]])
            if "information_schema" in sql
            else (["id", "amount"], [[1, 10]])
        )
        drive.collect(client, {"TRINO_BASE_URL": "http://trino.invalid"}, {
            "project_id": "p", "last_run": "run-1", "target_schema": "conf_dev",
        })
        tables = json.loads((Path(tmp) / "tables.json").read_text())
        nodes = json.loads((Path(tmp) / "nodes.json").read_text())
        assets = json.loads((Path(tmp) / "assets.json").read_text())
        check("collect: tables are rows", tables == {"customers": [{"id": 1, "amount": 10}]})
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
            (["table_name"], [["consumer"]])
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

    print(f"\ndrive tests: {'ok' if failures == 0 else str(failures) + ' failed'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
