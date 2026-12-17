#!/usr/bin/env python3
"""Project checks for g2_dataset_conditions (no Docker, no Egret).

Checks the consumer pipeline's condition against Airflow's `(raw_a & raw_b) | raw_c`, runs the
driver's asset-flow collect against the sentinel golden (match and mismatch), and checks the
scenario's four consumer outcomes.
"""
from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def load_drive(harness: Path):
    loader = importlib.machinery.SourceFileLoader("drive", str(harness / "lib" / "drive"))
    spec = importlib.util.spec_from_loader("drive", loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def tokenize_yaml(text: str) -> list[tuple[int, str]]:
    out: list[tuple[int, str]] = []
    for raw in text.splitlines():
        line = raw.split("#", 1)[0].rstrip()
        if not line.strip() or line.strip() == "---":
            continue
        out.append((len(line) - len(line.lstrip(" ")), line.strip()))
    return out


def unquote(value: str) -> str:
    return value.strip().strip("\"'")


def parse_node(tokens: list[tuple[int, str]], i: int, indent: int):
    if i < len(tokens) and tokens[i][1].startswith("- "):
        return parse_list(tokens, i, indent)
    return parse_map(tokens, i, indent)


def parse_list(tokens: list[tuple[int, str]], i: int, indent: int):
    result = []
    while i < len(tokens):
        ind, content = tokens[i]
        if ind < indent or ind > indent or not content.startswith("- "):
            break
        item = content[2:].strip()
        if ":" in item:
            key, value = item.split(":", 1)
            key, value = key.strip(), value.strip()
            node: dict = {}
            i += 1
            if value == "":
                child_indent = tokens[i][0] if i < len(tokens) else indent
                child, i = parse_node(tokens, i, child_indent)
                node[key] = child
            else:
                node[key] = unquote(value)
                while i < len(tokens) and tokens[i][0] > indent and not tokens[i][1].startswith("- "):
                    ck, cv = tokens[i][1].split(":", 1)
                    ck, cv = ck.strip(), cv.strip()
                    i += 1
                    if cv == "":
                        child_indent = tokens[i][0] if i < len(tokens) else indent
                        child, i = parse_node(tokens, i, child_indent)
                        node[ck] = child
                    else:
                        node[ck] = unquote(cv)
            result.append(node)
        else:
            result.append(unquote(item))
            i += 1
    return result, i


def parse_map(tokens: list[tuple[int, str]], i: int, indent: int):
    result = {}
    while i < len(tokens):
        ind, content = tokens[i]
        if ind != indent or content.startswith("- "):
            break
        key, value = content.split(":", 1)
        key, value = key.strip(), value.strip()
        i += 1
        if value == "":
            child_indent = tokens[i][0] if i < len(tokens) else indent
            child, i = parse_node(tokens, i, child_indent)
            result[key] = child
        else:
            result[key] = unquote(value)
    return result, i


def parse_yaml(text: str) -> dict:
    tokens = tokenize_yaml(text)
    doc, _ = parse_node(tokens, 0, tokens[0][0] if tokens else 0)
    assert isinstance(doc, dict), "document must be a map"
    return doc


def condition_true(cond: dict, satisfied: set[str]) -> bool:
    if "asset" in cond:
        return cond["asset"] in satisfied
    if "all" in cond:
        return all(condition_true(child, satisfied) for child in cond["all"])
    if "any" in cond:
        return any(condition_true(child, satisfied) for child in cond["any"])
    raise AssertionError(f"bad condition node: {cond}")


class RunsClient:
    def __init__(self, runs: list[dict]):
        self.runs = runs

    def get(self, path: str, accept: str | None = None):
        assert "/runs?" in path, path
        return {"items": list(self.runs), "next_cursor": None}


def fail(message: str) -> None:
    print(f"FAIL  {message}", file=sys.stderr)


def main(harness: Path) -> int:
    failures = 0

    def check(name: str, cond: bool, detail: str = "") -> None:
        nonlocal failures
        if cond:
            print(f"PASS  {name}")
        else:
            failures += 1
            fail(f"{name} {detail}")

    project = harness / "projects" / "g2_dataset_conditions"
    scenario_path = project / "scenario.yaml"
    golden_dir = project / "golden"
    consumer = parse_yaml((project / "egret" / "pipelines" / "consumer.yml").read_text())
    triggers = consumer.get("triggers") or []
    cond = (triggers[0].get("condition") if triggers else None) or {}
    check("consumer pipeline has an asset condition", bool(cond), repr(triggers))
    check("(raw_a & raw_b) | raw_c: only raw_a does not run",
          condition_true(cond, {"raw_a"}) is False)
    check("(raw_a & raw_b) | raw_c: only raw_b does not run",
          condition_true(cond, {"raw_b"}) is False)
    check("(raw_a & raw_b) | raw_c: raw_a and raw_b run",
          condition_true(cond, {"raw_a", "raw_b"}) is True)
    check("(raw_a & raw_b) | raw_c: raw_c alone runs",
          condition_true(cond, {"raw_c"}) is True)
    check("(raw_a & raw_b) | raw_c: raw_c with raw_a runs",
          condition_true(cond, {"raw_a", "raw_c"}) is True)

    scenario = parse_yaml(scenario_path.read_text())
    steps = scenario.get("steps") or []
    consumer_steps = [s for s in steps if s.get("action") == "consumer"]
    check("scenario: four consumer steps", len(consumer_steps) == 4, repr(consumer_steps))
    check("scenario: expected consumer run counts are 0,1,1,1",
          [s.get("expect_runs") for s in consumer_steps] == ["0", "1", "1", "1"],
          repr([s.get("expect_runs") for s in consumer_steps]))

    drive = load_drive(harness)
    runs = [
        {"id": "p1", "pipeline": "produce_a", "partition": "2026-01-01",
         "status": "success", "queued_at": "2026-01-01T00:00:01Z"},
        {"id": "p3", "pipeline": "produce_b", "partition": "2026-01-01",
         "status": "success", "queued_at": "2026-01-01T00:05:00Z"},
        {"id": "p2", "pipeline": "produce_a", "partition": "2026-01-01",
         "status": "success", "queued_at": "2026-01-01T00:10:00Z"},
        {"id": "p4", "pipeline": "produce_c", "partition": "2026-01-02",
         "status": "success", "queued_at": "2026-01-02T00:00:01Z"},
        {"id": "c1", "pipeline": "consumer", "partition": "2026-01-01",
         "status": "success", "queued_at": "2026-01-01T00:00:02Z"},
        {"id": "c2", "pipeline": "consumer", "partition": "2026-01-02",
         "status": "success", "queued_at": "2026-01-02T00:00:02Z"},
    ]
    checks = {
        "only_a_no_consumer": {"pipeline": "consumer", "partition": "2026-01-01",
                               "expect": 0, "observed": 0, "ok": True},
        "a_and_b_consumer_once": {"pipeline": "consumer", "partition": "2026-01-01",
                                  "expect": 1, "observed": 1, "ok": True},
        "republish_a_no_second_consumer": {"pipeline": "consumer", "partition": "2026-01-01",
                                           "expect": 1, "observed": 1, "ok": True},
        "c_alone_day2_consumer": {"pipeline": "consumer", "partition": "2026-01-02",
                                  "expect": 1, "observed": 1, "ok": True},
    }
    asset_events = [
        {"asset": "raw_a", "event": "published", "partition": "2026-01-01"},
        {"asset": "raw_b", "event": "published", "partition": "2026-01-01"},
        {"asset": "raw_a", "event": "published", "partition": "2026-01-01"},
        {"asset": "raw_c", "event": "published", "partition": "2026-01-02"},
    ]
    base_state = {
        "project_id": "p", "environment_id": "e", "target_schema": "conf_dev",
        "asset_flow": True, "asset_events": asset_events, "consumer_checks": checks,
    }
    table_rows = {
        "consumer": [{"id": 4, "src": "consumer"}],
        "raw_a": [{"id": 1, "src": "a"}],
        "raw_b": [{"id": 2, "src": "b"}],
        "raw_c": [{"id": 3, "src": "c"}],
    }
    drive.trino_query = lambda url, sql: (
        (["table_schema", "table_name"], [["conf_dev", name] for name in table_rows])
        if "information_schema" in sql
        else (["id", "src"], [[r["id"], r["src"]] for r in table_rows[_table_of(sql)]])
    )
    # sql like SELECT * FROM memory."conf_dev"."<name>"
    def _table_of(sql: str) -> str:
        return sql.rsplit('."', 1)[1].rstrip('"').rstrip("'")

    def run_collect(state: dict) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as tmp:
            os.environ["CONFORMANCE_ACTUAL_DIR"] = tmp
            drive.collect(RunsClient(runs), {"TRINO_BASE_URL": "http://trino.invalid"}, state)
            out = subprocess.run(
                [sys.executable, str(harness / "lib" / "compare"),
                 "--actual", tmp, "--golden", str(golden_dir),
                 "--scenario", str(scenario_path)],
                capture_output=True, text=True,
            )
            return out.returncode, out.stdout + out.stderr

    rc, output = run_collect(base_state)
    check("collect + compare: sentinel golden matches the four outcomes", rc == 0, output)

    mismatch = dict(base_state)
    mismatch["consumer_checks"] = dict(checks)
    mismatch["consumer_checks"]["only_a_no_consumer"] = {
        "pipeline": "consumer", "partition": "2026-01-01",
        "expect": 0, "observed": 1, "ok": False,
    }
    rc, output = run_collect(mismatch)
    check("consumer step expects no run but a run appears: compare exits 1", rc == 1, output)
    check("consumer step mismatch names the step",
          "consumer_step.only_a_no_consumer: FAIL" in output, output)

    print(f"\ng2 project tests: {'ok' if failures == 0 else str(failures) + ' failed'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
