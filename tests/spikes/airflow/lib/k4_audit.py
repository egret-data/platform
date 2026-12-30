#!/usr/bin/env python3
"""Measurement from the fake Egret's log: did Airflow name the pod's run at each fetch?"""
from __future__ import annotations

import collections
import json
import sys


def entries(lines) -> list[dict]:
    return [json.loads(line[6:]) for line in lines if line.startswith("audit {")]


def pins(lines) -> dict:
    """One count per worker download that was measured."""
    measured = [e for e in entries(lines) if "run_lookup" in e]
    return {
        "worker_fetches": len(measured),
        "lookup": dict(collections.Counter(e["run_lookup"] for e in measured)),
        "matched": sum(1 for e in measured if e.get("matches_fetch") is True),
        "mismatched": [[e["pod"], e["run_release"], e["path"]]
                       for e in measured if e.get("matches_fetch") is False],
        "unmatched": [[e["pod"], e.get("running_hostnames")]
                      for e in measured if e["run_lookup"] == "no_match"],
    }


if __name__ == "__main__":
    print(json.dumps(pins(sys.stdin)))
