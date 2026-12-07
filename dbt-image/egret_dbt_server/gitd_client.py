"""The session server's side of the git sidecar (gitd.py): one whitelisted operation per call.

The server never sees the repository credential. egret registers it with gitd directly and hands
the server only the opaque grant handle, which the server passes back here.
"""
import http.client
import json
import os
import socket

from .errors import ApiError

SOCKET = os.environ.get("EGRET_GITD_SOCKET", "/run/egret-gitd/gitd.sock")
TIMEOUT = 200


class _Conn(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("localhost", timeout=TIMEOUT)
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(TIMEOUT)
        self.sock.connect(self.path)


def call(grant, op, params=None, path=None):
    if not grant:
        raise ApiError(422, "git_grant_missing", "the request carries no git grant")
    conn = _Conn(path or SOCKET)
    try:
        conn.request(
            "POST", "/op", json.dumps({"grant": grant, "op": op, "params": params or {}}),
            {"Content-Type": "application/json"},
        )
        r = conn.getresponse()
        raw = r.read()
    except socket.timeout:
        raise ApiError(504, "git_timeout", f"git timed out after {TIMEOUT}s")
    except OSError:
        raise ApiError(503, "git_sidecar_unavailable", "the git sidecar is not reachable")
    finally:
        conn.close()
    try:
        data = json.loads(raw) if raw else {}
    except ValueError:
        data = {}
    if r.status != 200:
        raise ApiError(
            422 if r.status == 403 else r.status,
            data.get("code", "git_failed"),
            data.get("error", "git failed"),
        )
    return data
