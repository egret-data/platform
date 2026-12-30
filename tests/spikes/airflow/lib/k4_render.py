#!/usr/bin/env python3
"""The second instance of K-4: instance a's manifests with b's names.  k4_render.py FILE..."""
from __future__ import annotations

import re
import sys
from pathlib import Path

NAMES = (
    (r"\baf-a\b", "af-b"),
    (r"\baf-db\b", "af-b-db"),
    (r"\begret-airflow-a\b", "egret-airflow-b"),
    (r"egret\.example/a\b", "egret.example/b"),
    (r"\bshop-prod\b", "shop-staging"),
)


def render(text: str) -> str:
    for pattern, name in NAMES:
        text = re.sub(pattern, name, text)
    return text


if __name__ == "__main__":
    print("\n---\n".join(render(Path(p).read_text()) for p in sys.argv[1:]))
