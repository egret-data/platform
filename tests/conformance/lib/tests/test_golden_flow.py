#!/usr/bin/env python3
"""Unit tests for lib/golden's asset-flow recording and scenario parsing (no Docker)."""
from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import sys
from pathlib import Path


def load(harness: Path, name: str):
    loader = importlib.machinery.SourceFileLoader(name.replace(".", "_"), str(harness / "lib" / name))
    spec = importlib.util.spec_from_loader(name.replace(".", "_"), loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class FakeAirflow:
    """A small model of Airflow's asset scheduling for record_asset_flow."""

    def __init__(self, reset_after_run: bool = True):
        self.reset = reset_after_run
        self.events: list[dict] = []
        self.runs = {"consumer": []}
        self.seen = {"raw_a": 0, "raw_b": 0, "raw_c": 0}
        self.consumed = {"raw_a": 0, "raw_b": 0, "raw_c": 0}
        self.evaluated = {"raw_a": 0, "raw_b": 0, "raw_c": 0}
        self.calls: list[str] = []

    def _maybe_trigger(self) -> None:
        if self.seen == self.evaluated:
            return
        a = self.seen["raw_a"] - self.consumed["raw_a"]
        b = self.seen["raw_b"] - self.consumed["raw_b"]
        c = self.seen["raw_c"] - self.consumed["raw_c"]
        self.evaluated = dict(self.seen)
        if not ((a > 0 and b > 0) or c > 0):
            return
        count = len(self.runs["consumer"]) + 1
        self.runs["consumer"].append({
            "run_id": f"asset_triggered__{count}",
            "state": "success",
            "queued_at": f"2026-01-01T00:00:0{count}Z",
        })
        if self.reset:
            self.consumed = dict(self.seen)

    def __call__(self, subcommand: str):
        self.calls.append(subcommand)
        parts = subcommand.split()
        if parts[0] == "unpause-dag":
            return 0, "", ""
        if parts[0] == "trigger-dag":
            dag, run_id = parts[1], parts[2]
            asset = dag.replace("produce_", "raw_")
            self.events.append({
                "asset": asset, "source_dag_id": dag, "source_run_id": run_id,
            })
            # Cosmos's model-level URI event, not the scenario's outlet asset.
            self.events.append({
                "asset": f"memory.conf_golden.{asset}", "source_dag_id": dag, "source_run_id": run_id,
            })
            self.seen[asset] += 1
            return 0, f"triggered {dag} run {run_id}", ""
        if parts[0] == "state-of":
            return 0, "success\n", ""
        if parts[0] == "assets-all":
            return 0, json.dumps(self.events), ""
        if parts[0] == "runs-of":
            self._maybe_trigger()
            return 0, json.dumps(self.runs["consumer"]), ""
        return 2, "", f"unexpected subcommand {subcommand}"


def main(harness: Path) -> int:
    golden = load(harness, "golden")
    failures = 0

    def check(name: str, cond: bool, detail: str = "") -> None:
        nonlocal failures
        if cond:
            print(f"PASS  {name}")
        else:
            failures += 1
            print(f"FAIL  {name} {detail}", file=sys.stderr)

    g2 = harness / "projects" / "g2_dataset_conditions"
    steps = golden.scenario_steps(g2 / "scenario.yaml")
    check("g2 scenario: eight steps with produce and consumer",
          len(steps) == 8 and sum(s.get("action") == "consumer" for s in steps) == 4,
          repr(steps))
    check("g2 scenario: consumer steps expect 0,1,1,1",
          [s.get("expect_runs") for s in steps if s.get("action") == "consumer"] == ["0", "1", "1", "1"])

    dag_ids = golden.detect_dag_ids("g2_dataset_conditions", g2)
    check("g2 project: all four DAG ids are found",
          dag_ids == ["consumer", "produce_a", "produce_b", "produce_c"], repr(dag_ids))

    real_sleep = golden.time.sleep
    golden.time.sleep = lambda _seconds: None
    try:
        # Airflow resets the asset condition after each consumer run: the expected outcome.
        fake = FakeAirflow(reset_after_run=True)
        nodes, assets, dag_runs = golden.record_asset_flow(fake, steps, "golden_1")
    finally:
        golden.time.sleep = real_sleep
    check("reset: two consumer runs are recorded",
          [k for k in nodes if k.startswith("consumer@")] == [
              "consumer@2026-01-01#1", "consumer@2026-01-02#1"], repr(nodes))
    check("reset: all four consumer steps match", all(
        nodes.get(f"consumer_step.{s['id']}") == "success"
        for s in steps if s.get("action") == "consumer"), repr(nodes))
    check("reset: producer runs are numbered per partition",
          nodes.get("produce_a@2026-01-01#2") == "success"
          and nodes.get("produce_b@2026-01-01#1") == "success"
          and nodes.get("produce_c@2026-01-02#1") == "success", repr(nodes))
    check("reset: asset events are the four publications and two consumer runs",
          sorted((a["asset"], a["event"]) for a in assets) == [
              ("consumer", "run"), ("consumer", "run"),
              ("raw_a", "published"), ("raw_a", "published"),
              ("raw_b", "published"), ("raw_c", "published")], repr(assets))
    check("reset: asset events are written in a deterministic order",
          assets == sorted(assets, key=lambda e: json.dumps(e, sort_keys=True)), repr(assets))
    check("reset: provenance dag_runs name every run",
          len(dag_runs) == 6
          and sum(r.startswith("produce_a:") for r in dag_runs) == 2
          and sum(r.startswith("consumer:") for r in dag_runs) == 2, repr(dag_runs))

    # Plain Airflow without a reset triggers a consumer run for every producer event: the
    # golden must record that, and the mismatching consumer steps become fail nodes.
    golden.time.sleep = lambda _seconds: None
    try:
        fake = FakeAirflow(reset_after_run=False)
        nodes, assets, dag_runs = golden.record_asset_flow(fake, steps, "golden_2")
    finally:
        golden.time.sleep = real_sleep
    check("no reset: the Airflow result is recorded, not the expected one",
          nodes.get("consumer_step.republish_a_no_second_consumer") == "fail"
          and len([k for k in nodes if k.startswith("consumer@")]) == 3, repr(nodes))
    check("no reset: all consumer runs are in provenance",
          sum(r.startswith("consumer:") for r in dag_runs) == 3, repr(dag_runs))

    print(f"\ngolden flow tests: {'ok' if failures == 0 else str(failures) + ' failed'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
