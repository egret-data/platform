#!/usr/bin/env python3
"""Keeps a log without its tokens: each one becomes <jwt aud=...>.

  k4_redact.py          the redacted text of stdin
  k4_redact.py --count  how many tokens of each audience stdin holds
"""
from __future__ import annotations

import base64
import collections
import json
import re
import sys

TOKEN = re.compile(r"eyJ[A-Za-z0-9_-]*(?:\.[A-Za-z0-9_-]+)*")


def audience(token: str) -> str:
    try:
        payload = token.split(".")[1]
        return str(json.loads(base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4)))["aud"])
    except (IndexError, KeyError, TypeError, ValueError):
        return "?"


def redact(text: str) -> tuple[str, dict[str, int]]:
    seen: collections.Counter[str] = collections.Counter()

    def replace(match: re.Match) -> str:
        name = audience(match.group(0))
        seen[name] += 1
        return f"<jwt aud={name}>"

    return TOKEN.sub(replace, text), dict(seen)


if __name__ == "__main__":
    text, seen = redact(sys.stdin.read())
    print(json.dumps(seen) if "--count" in sys.argv else text, end="")
