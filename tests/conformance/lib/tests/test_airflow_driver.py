#!/usr/bin/env python3
"""Unit tests for lib/airflow's DAG adaptation, overlay and macro node mapping (no Docker)."""
from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
import sys
import tempfile
from pathlib import Path


def load(harness: Path):
    loader = importlib.machinery.SourceFileLoader("conformance_airflow", str(harness / "lib" / "airflow"))
    spec = importlib.util.spec_from_loader("conformance_airflow", loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def main(harness: Path) -> int:
    failures = 0

    def check(name: str, cond: bool, detail: str = "") -> None:
        nonlocal failures
        if cond:
            print(f"PASS  {name}")
        else:
            failures += 1
            print(f"FAIL  {name} {detail}", file=sys.stderr)

    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        project = harness / "projects" / "g2_dataset_conditions"
        os.environ.update({
            "CONFORMANCE_STACK": "egretconf-test-1",
            "CONFORMANCE_PROJECT": "g2_dataset_conditions",
            "CONFORMANCE_PROJECT_DIR": str(project),
            "CONFORMANCE_OUT_DIR": str(out),
            "CONFORMANCE_DAG_ID": "consumer",
            "CONFORMANCE_RUN_ID": "run-1",
        })
        airflow = load(harness)
        driver = airflow.ConformanceAirflow()

        check("default image pins Cosmos 1.16.1",
              driver.image == "egret-conformance-airflow:3.4.1-cosmos1.16.1-dbt1.10", driver.image)

        source = (project / "airflow" / "producer_a.py").read_text(encoding="utf-8")
        adapted = driver._adapt_dag(
            source, "/opt/airflow/profiles/profiles.yml", dbt_path="/opt/airflow/dbt/g2_dataset_conditions"
        )
        check("adapted DAG: ProfileConfig points at profiles.yml",
              'profiles_yml_filepath="/opt/airflow/profiles/profiles.yml"' in adapted)
        check("adapted DAG: ProjectConfig points at the container dbt project",
              'ProjectConfig("/opt/airflow/dbt/g2_dataset_conditions")' in adapted, adapted)
        check("adapted DAG: a string schedule is None", "schedule=None" in adapted, adapted)
        consumer = (project / "airflow" / "consumer.py").read_text(encoding="utf-8")
        adapted_consumer = driver._adapt_dag(
            consumer, "/opt/airflow/profiles/profiles.yml",
            dbt_path="/opt/airflow/dbt/g2_dataset_conditions",
        )
        check("adapted DAG: the consumer asset schedule is kept",
              'schedule=(Dataset("raw_a") & Dataset("raw_b")) | Dataset("raw_c")' in adapted_consumer,
              adapted_consumer)
        narrowed = driver._adapt_dag(
            'RenderConfig(select=["a"])\n', "/p", select=["b"], dbt_path="/d"
        )
        check("adapted DAG: a scenario select narrows RenderConfig",
              'RenderConfig(select=["b"])' in narrowed, narrowed)
        asset_schedule = driver._adapt_dag(
            'DbtDag(schedule=(Dataset("raw_a") & Dataset("raw_b")) | Dataset("raw_c"))\n',
            "/p", dbt_path="/d",
        )
        check("adapted DAG: an asset condition schedule is kept",
              'schedule=(Dataset("raw_a") & Dataset("raw_b")) | Dataset("raw_c")' in asset_schedule,
              asset_schedule)

        driver._write_overlay()
        overlay = (out / "stack" / "airflow-compose.yml").read_text(encoding="utf-8")
        check("overlay: Airflow is capped at 6 GB", "mem_limit: 6g" in overlay, overlay)
        check("overlay: LocalExecutor with one Airflow container",
              "AIRFLOW__CORE__EXECUTOR: LocalExecutor" in overlay)
        check("overlay: image is the Cosmos 1.16.1 image",
              "image: egret-conformance-airflow:3.4.1-cosmos1.16.1-dbt1.10" in overlay)

        # A run-operation DAG maps its macro task to macro.<task_id>, and a seed that the DAG
        # does not run is not an error.
        driver._psql = lambda db, sql: json.dumps([
            {"task_id": "purge_old_rows", "state": "success"},
        ])
        driver._manifest_nodes = lambda: (
            {"seed.cleanup_example.events": {
                "name": "events", "resource_type": "seed", "attached_node": None, "depends_on": [],
            }},
            {"purge_old_rows": "macro.cleanup_example.purge_old_rows"},
        )
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            rc = driver.nodes()
        check("nodes: a run-operation task becomes macro.purge_old_rows",
              rc == 0 and json.loads(buffer.getvalue()) == {"macro.purge_old_rows": "success"},
              buffer.getvalue())

        # Without a macro, an unmapped manifest node is still an error.
        driver._manifest_nodes = lambda: (
            {"seed.cleanup_example.events": {
                "name": "events", "resource_type": "seed", "attached_node": None, "depends_on": [],
            }},
            {},
        )
        try:
            with contextlib.redirect_stdout(io.StringIO()):
                driver.nodes()
            check("nodes: an unmapped node without a macro is refused", False, "no error")
        except RuntimeError as exc:
            check("nodes: an unmapped node without a macro is refused",
                  "no Airflow task mapped" in str(exc), str(exc))

        check("usage: an unknown subcommand exits 2", airflow.main(["lib/airflow", "nope"]) == 2)
        check("usage: trigger-dag needs a run id",
              airflow.main(["lib/airflow", "trigger-dag", "a"]) == 2)

    print(f"\nairflow driver tests: {'ok' if failures == 0 else str(failures) + ' failed'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
