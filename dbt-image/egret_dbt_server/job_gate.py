"""The `gate` container of a job pod (#1034): the repository credential and the engine token live
here and nowhere else in the pod. stdlib only.

It runs as uid 2000 in its own container (own mounts, not dumpable, a separate process namespace),
so the dbt container (uid 1000) cannot read its environment, memory or files. It is the session
pod's git sidecar (`gitd`) plus the engine proxy (`engine_proxy`):

- `gitd` clones into a bare mirror that only it writes (dbt mounts it read-only and clones from
  it, as in a session). A job pod allows only `clone` and `fetch`: a step that holds the grant
  handle can never push.
- the engine proxy adds the token to dbt's requests to the engine.

Nothing secret is given to this container at start: not an env var, not a Secret. egret hands
over the repository credential and, per step, the engine token with `kubectl exec`-style calls
that run `ctl` below *inside this container*, on their stdin. The control listener is
`127.0.0.1:EGRET_GITD_PORT` and needs a bearer token this process made at start and wrote to a
0600 file in a volume only this container mounts, so only `ctl` (uid 2000) can call it.

Modes: `serve` (the container's command) and `ctl grant|engine|clear|ping`.
"""
import http.client
import json
import os
import secrets
import sys
import threading
import time

from . import engine_proxy, gitd

CTL_DIR = os.environ.get("EGRET_GATE_CTL", "/run/egret-gate-ctl")
TOKEN_FILE = "token"
JOB_OPS = ("clone", "fetch")
WAIT_S = 30


def _port():
    return int(os.environ.get("EGRET_GITD_PORT", "8081"))


def serve():
    gitd.harden_process()
    os.umask(0o022)  # the mirror is read by dbt's uid through a read-only mount
    token = secrets.token_urlsafe(32)
    proxy = engine_proxy.EngineProxy()
    tcp, unix, _ = gitd.serve(
        os.environ.get("EGRET_GATE_WORK", "/tmp"),  # gate-private: never the dbt-writable /work
        token,
        _port(),
        os.environ.get("EGRET_GITD_SOCKET", "/run/egret-gitd/gitd.sock"),
        "127.0.0.1",
        mirror_root=os.environ.get("EGRET_GITD_MIRROR") or None,
        ops=JOB_OPS,
        protocols="https",  # a job clones over https only: no ssh, no file:, no ext::
        extra_routes={("POST", "/engine"): proxy.configure, ("POST", "/engine/clear"): proxy.clear},
    )
    px = proxy.server(int(os.environ.get("EGRET_ENGINE_PROXY_PORT", "8089")))
    threading.Thread(target=px.serve_forever, daemon=True).start()
    threading.Thread(target=unix.serve_forever, daemon=True).start()
    # Written last: its presence means the control listener is up.
    os.makedirs(CTL_DIR, mode=0o700, exist_ok=True)
    path = os.path.join(CTL_DIR, TOKEN_FILE)
    tmp = path + ".tmp"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(token)
    os.replace(tmp, path)
    tcp.serve_forever()
    return 0


def _read_token():
    deadline = time.monotonic() + WAIT_S
    while True:
        try:
            with open(os.path.join(CTL_DIR, TOKEN_FILE)) as f:
                t = f.read().strip()
            if t:
                return t
        except OSError:
            pass
        if time.monotonic() > deadline:
            return None
        time.sleep(0.25)


ROUTES = {"grant": "/grants", "engine": "/engine", "clear": "/engine/clear"}


def ctl(what, stdin):
    """Run one control call inside the gate. Prints the JSON answer; the exit status is 0 only
    for a 200. Errors say the code, never the request."""
    token = _read_token()
    if token is None:
        print(json.dumps({"code": "gate_not_ready"}))
        return 3
    if what == "ping":
        path, body, method = "/healthz", None, "GET"
    else:
        route = ROUTES.get(what)
        if route is None:
            print(json.dumps({"code": "unknown_control"}))
            return 2
        path, body, method = route, stdin.read(), "POST"
    conn = http.client.HTTPConnection("127.0.0.1", _port(), timeout=60)
    try:
        conn.request(
            method, path, body=body,
            headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
        )
        r = conn.getresponse()
        data = r.read()
    except OSError:
        print(json.dumps({"code": "gate_not_ready"}))
        return 3
    finally:
        conn.close()
    if r.status != 200:
        try:
            code = json.loads(data).get("code", "refused")
        except ValueError:
            code = "refused"
        print(json.dumps({"code": str(code)[:64]}))
        return 4
    if what == "grant":
        try:
            handle = json.loads(data)["grant"]
        except (ValueError, KeyError, TypeError):
            print(json.dumps({"code": "bad_answer"}))
            return 4
        print(json.dumps({"grant": handle}))
    else:
        print(json.dumps({"ok": True}))
    return 0


def main(argv):
    mode = argv[1] if len(argv) > 1 else "serve"
    if mode == "serve":
        return serve()
    if mode == "ctl" and len(argv) > 2:
        return ctl(argv[2], sys.stdin.buffer)
    print("usage: job_gate serve | ctl grant|engine|clear|ping", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
