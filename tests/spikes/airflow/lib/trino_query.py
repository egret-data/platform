#!/usr/bin/env python3
"""One statement on Trino over HTTPS with a bearer token, standard library only, so the same
code asks from the host and from a task's pod.

    echo '{"token": "...", "sql": "SELECT 1"}' | trino_query.py <base url> <ca file>

Prints one line of JSON: {"status": "ok", "rows": [...]}, {"status": "http", "code": 401} when
Trino refuses the request, {"status": "error", "name": "PERMISSION_DENIED", "message": ...}
when it refuses the statement. The token is never printed.
"""
from __future__ import annotations

import json
import ssl
import sys
import urllib.error
import urllib.request


def ask(base: str, token: str | None, sql: str, cafile: str | None = None, user: str | None = None) -> dict:
    headers = {"X-Trino-Source": "a0-spike"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if user:
        headers["X-Trino-User"] = user
    context = ssl.create_default_context(cafile=cafile) if base.startswith("https") else None
    url, body, rows = base.rstrip("/") + "/v1/statement", sql.encode(), []
    while url:
        request = urllib.request.Request(url, data=body, headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=60, context=context) as response:
                answer = json.load(response)
        except urllib.error.HTTPError as exc:
            return {"status": "http", "code": exc.code,
                    "message": exc.read(300).decode(errors="replace").strip()}
        rows += answer.get("data", [])
        if error := answer.get("error"):
            return {"status": "error", "name": error.get("errorName"), "message": error.get("message")}
        url, body = answer.get("nextUri"), None
    return {"status": "ok", "rows": rows}


def rest(base: str, token: str, cafile: str, method: str, path: str) -> tuple[int, object]:
    """Trino's own REST API (/v1/query): the query list and its kill are ruled separately from SQL."""
    request = urllib.request.Request(base.rstrip("/") + path, method=method,
                                     headers={"Authorization": f"Bearer {token}"})
    try:
        with urllib.request.urlopen(request, timeout=30,
                                    context=ssl.create_default_context(cafile=cafile)) as response:
            body = response.read()
            return response.status, json.loads(body) if body else None
    except urllib.error.HTTPError as exc:
        return exc.code, None


def verdict(answer: dict) -> str:
    """ok, 401, 403, PERMISSION_DENIED, ... : what a check compares."""
    if answer["status"] == "ok":
        return "ok"
    return str(answer["code"] if answer["status"] == "http" else answer["name"])


if __name__ == "__main__":
    given = json.load(sys.stdin)
    print(json.dumps(ask(sys.argv[1], given.get("token"), given["sql"], sys.argv[2], given.get("user"))))
