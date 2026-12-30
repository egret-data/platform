#!/usr/bin/env python3
"""A deployment is confirmed, not assumed (spec 5.2).

Confirmed: every expected DAG reports a version of the release and the bundle has no import
error. A parse timeout leaves no import error, so the versions are what catches it.

  confirm.py <release> <elapsed s> <dag_id,...>   stdin: {"versions": {...}, "import_errors": [...]}
"""
from __future__ import annotations

import json
import sys

TIMEOUT_SECONDS = 120
BUNDLE = "egret"


def decide(expected, release, versions, import_errors, elapsed, bundle=BUNDLE) -> str:
    seen = all(versions.get(dag_id) == release for dag_id in expected)
    if seen and not any(error.get("bundle_name") == bundle for error in import_errors):
        return "confirmed"
    return "failed" if elapsed >= TIMEOUT_SECONDS else "pending"


if __name__ == "__main__":
    release, elapsed, dags = sys.argv[1], float(sys.argv[2]), sys.argv[3].split(",")
    state = json.load(sys.stdin)
    print(decide(dags, release, state["versions"], state["import_errors"], elapsed))
