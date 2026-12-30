#!/usr/bin/env python3
"""Golden provenance checks (no Docker, no Egret).

Every golden must say it was recorded from plain Airflow 3.4.1 + Cosmos 1.16.1: the recorder,
the versions, the image digest, the DAG runs and the recording time live in
`golden/provenance.json`. `lib/compare` refuses a golden whose provenance names another
recorder (for example Egret's own run) or has none at all.
"""
from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
import tempfile
from datetime import datetime
from pathlib import Path

SHA256_RE = re.compile(r"^sha256:[0-9a-f]{64}$")
PROVENANCE_KEYS = {"recorder", "airflow", "cosmos", "image_id", "dag_runs", "recorded_at"}


def load_provenance(golden_dir: Path) -> tuple[dict | None, str]:
    path = golden_dir / "provenance.json"
    if not path.is_file():
        return None, f"missing {path}"
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except ValueError as exc:
        return None, f"invalid JSON in {path}: {exc}"
    if not isinstance(data, dict):
        return None, f"{path} is not a JSON object"
    return data, ""


def check_provenance(project_dir: Path, failures: list[str]) -> dict | None:
    project = project_dir.name
    golden = project_dir / "golden"
    data, error = load_provenance(golden)
    if data is None:
        failures.append(f"{project}: {error}")
        return None
    missing = sorted(PROVENANCE_KEYS - set(data))
    if missing:
        failures.append(f"{project}: provenance is missing {', '.join(missing)}")
        return data
    if data["recorder"] != "airflow":
        failures.append(f"{project}: provenance recorder is {data['recorder']!r}, expected 'airflow'")
    if data["airflow"] != "3.4.1":
        failures.append(f"{project}: provenance airflow is {data['airflow']!r}, expected '3.4.1'")
    readme = (golden / "README.md").read_text(encoding="utf-8") if (golden / "README.md").is_file() else ""
    if data["cosmos"] != "1.16.1":
        # demo_dwh is a private repository: when it cannot be re-recorded its provenance keeps
        # the older Cosmos pin and the golden README says why.
        if not (project == "demo_dwh" and data["cosmos"] == "1.16.0" and "1.16.0" in readme):
            failures.append(
                f"{project}: provenance cosmos is {data['cosmos']!r}, expected '1.16.1'"
            )
    if not isinstance(data["image_id"], str) or not SHA256_RE.match(data["image_id"]):
        failures.append(f"{project}: provenance image_id {data['image_id']!r} is not a sha256 digest")
    runs = data["dag_runs"]
    if not isinstance(runs, list) or not runs or not all(isinstance(r, str) and r for r in runs):
        failures.append(f"{project}: provenance dag_runs must be a non-empty list of strings")
    try:
        datetime.fromisoformat(str(data["recorded_at"]).replace("Z", "+00:00"))
    except ValueError:
        failures.append(f"{project}: provenance recorded_at {data['recorded_at']!r} is not ISO 8601")
    return data


def run_compare(harness: Path, golden: Path) -> tuple[int, str]:
    fixture = harness / "lib" / "tests" / "fixtures"
    out = subprocess.run(
        [sys.executable, str(harness / "lib" / "compare"),
         "--actual", str(fixture / "actual"),
         "--golden", str(golden),
         "--scenario", str(fixture / "scenario.yaml")],
        capture_output=True, text=True,
    )
    return out.returncode, out.stdout + out.stderr


def temp_golden(harness: Path, tmp: Path, provenance: dict | None) -> Path:
    fixture = harness / "lib" / "tests" / "fixtures" / "golden"
    golden = tmp / "golden"
    golden.mkdir(parents=True)
    for name in ("tables.json", "nodes.json", "assets.json"):
        shutil.copyfile(fixture / name, golden / name)
    if provenance is not None:
        (golden / "provenance.json").write_text(json.dumps(provenance), encoding="utf-8")
    return golden


def main(harness: Path) -> int:
    failures: list[str] = []
    projects_dir = harness / "projects"
    projects = sorted(p for p in projects_dir.iterdir() if p.is_dir())

    def test_every_golden_names_airflow_as_recorder() -> None:
        if not projects:
            failures.append("no projects found")
            return
        for project_dir in projects:
            check_provenance(project_dir, failures)

    def test_g2_has_four_dag_runs_of_the_consumer_scenario() -> None:
        project_dir = projects_dir / "g2_dataset_conditions"
        data, error = load_provenance(project_dir / "golden")
        if data is None:
            failures.append(f"g2_dataset_conditions: {error}")
            return
        runs = data.get("dag_runs") or []
        counts: dict[str, int] = {}
        for entry in runs:
            if not isinstance(entry, str) or ":" not in entry:
                failures.append(f"g2_dataset_conditions: dag_runs entry {entry!r} is not '<dag_id>:<run_id>'")
                continue
            dag_id = entry.split(":", 1)[0]
            counts[dag_id] = counts.get(dag_id, 0) + 1
        for dag_id in ("produce_a", "produce_b", "produce_c"):
            if counts.get(dag_id, 0) < 1:
                failures.append(f"g2_dataset_conditions: provenance has no {dag_id} run")
        if counts.get("produce_a") != 2:
            failures.append(
                f"g2_dataset_conditions: provenance has {counts.get('produce_a', 0)} produce_a runs, expected 2"
            )
        if counts.get("produce_b") != 1 or counts.get("produce_c") != 1:
            failures.append(
                "g2_dataset_conditions: provenance producer runs are "
                f"{counts.get('produce_b', 0)} b, {counts.get('produce_c', 0)} c (expected 1 and 1)"
            )
        if counts.get("consumer") != 2:
            failures.append(
                f"g2_dataset_conditions: provenance has {counts.get('consumer', 0)} consumer runs, expected 2"
            )

    def test_a_golden_from_egret_is_refused() -> None:
        provenance = {
            "recorder": "egret", "airflow": "3.4.1", "cosmos": "1.16.1",
            "image_id": "sha256:" + "0" * 64, "dag_runs": ["consumer:run-1"],
            "recorded_at": "2026-12-30T00:00:00Z",
        }
        with tempfile.TemporaryDirectory() as tmp:
            golden = temp_golden(harness, Path(tmp), provenance)
            rc, out = run_compare(harness, golden)
            if rc == 0:
                failures.append("compare accepted a golden whose provenance recorder is 'egret'")
            elif "recorder" not in out and "airflow" not in out:
                failures.append(f"compare refused an egret golden without naming the reason: {out!r}")

    def test_a_golden_without_provenance_is_refused() -> None:
        with tempfile.TemporaryDirectory() as tmp:
            golden = temp_golden(harness, Path(tmp), None)
            rc, out = run_compare(harness, golden)
            if rc == 0:
                failures.append("compare accepted a golden with no provenance.json")
            elif "provenance" not in out:
                failures.append(f"compare refused a golden without naming provenance: {out!r}")

    def test_a_golden_without_image_digest_is_refused() -> None:
        provenance = {
            "recorder": "airflow", "airflow": "3.4.1", "cosmos": "1.16.1",
            "image_id": "not-a-digest", "dag_runs": ["consumer:run-1"],
            "recorded_at": "2026-12-30T00:00:00Z",
        }
        with tempfile.TemporaryDirectory() as tmp:
            golden = temp_golden(harness, Path(tmp), provenance)
            rc, out = run_compare(harness, golden)
            if rc == 0:
                failures.append("compare accepted a golden without a sha256 image_id")
            elif "image_id" not in out:
                failures.append(f"compare refused a bad image_id without naming it: {out!r}")

    def test_a_golden_without_airflow_run_ids_is_refused() -> None:
        provenance = {
            "recorder": "airflow", "airflow": "3.4.1", "cosmos": "1.16.1",
            "image_id": "sha256:" + "0" * 64, "dag_runs": [],
            "recorded_at": "2026-12-30T00:00:00Z",
        }
        with tempfile.TemporaryDirectory() as tmp:
            golden = temp_golden(harness, Path(tmp), provenance)
            rc, out = run_compare(harness, golden)
            if rc == 0:
                failures.append("compare accepted a golden with no dag_runs")
            elif "dag_runs" not in out:
                failures.append(f"compare refused empty dag_runs without naming it: {out!r}")

    tests = [
        test_every_golden_names_airflow_as_recorder,
        test_g2_has_four_dag_runs_of_the_consumer_scenario,
        test_a_golden_from_egret_is_refused,
        test_a_golden_without_provenance_is_refused,
        test_a_golden_without_image_digest_is_refused,
        test_a_golden_without_airflow_run_ids_is_refused,
    ]
    for test in tests:
        before = len(failures)
        test()
        if len(failures) == before:
            print(f"PASS  {test.__name__}")
        else:
            for failure in failures[before:]:
                print(f"FAIL  {failure}", file=sys.stderr)

    print(f"\ngolden provenance tests: {len(tests)} tests, {len(failures)} failures")
    return 0 if not failures else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
