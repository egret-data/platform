#!/usr/bin/env python3
"""The worker pod template for a Trino run: manifests/k4/worker-pod.yaml (of either instance)
on stdin, plus Trino's CA and the memory dbt needs.  k4_trino_pod.py <worker-pod.yaml"""
from __future__ import annotations

import sys

CHANGES = (
    ("            - {name: egret-identity, mountPath: /etc/egret/identity, readOnly: true}\n",
     "            - {name: egret-identity, mountPath: /etc/egret/identity, readOnly: true}\n"
     "            - {name: trino-ca, mountPath: /etc/egret/trino, readOnly: true}\n"),
    ("      volumes:\n", "      volumes:\n        - {name: trino-ca, configMap: {name: trino-ca}}\n"),
    ("requests: {memory: 512Mi}", "requests: {memory: 1Gi}"),
    ("limits: {memory: 512Mi,", "limits: {memory: 1Gi,"),
)


def template(text: str) -> str:
    for old, new in CHANGES:
        if text.count(old) != 1:
            raise ValueError(f"worker-pod.yaml changed: {old.strip()!r} occurs {text.count(old)} times")
        text = text.replace(old, new)
    return text


if __name__ == "__main__":
    sys.stdout.write(template(sys.stdin.read()))
