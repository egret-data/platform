"""The engine proxy of a job pod (#1034): the only holder of the run-as engine token. stdlib only.

dbt (uid 1000) talks plain HTTP to `127.0.0.1:<port>` with no credential; this process, in the
`gate` container (uid 2000, its own mounts, not dumpable), adds `Authorization: Bearer <token>`
and forwards to the one engine egret configured, over TLS. So the token is not in dbt's
environment, in a file dbt can open, or in its memory: reading `/proc/<dbt>/environ` finds
nothing, and the token is not in the pod spec either.

egret configures it per step through the gate's control route (`POST /engine`, which needs the
control token that only the gate's own container can read) and clears it when the step ends.

What the proxy will and will not do:

- the destination is fixed by the configuration, never by a request: dbt cannot point the token
  at another host;
- only `/v1/` paths (the Trino client protocol) and only the methods that protocol uses;
- no redirect is followed, and the request's own `Authorization`/`Host`/`Cookie` are dropped;
- the engine's `scheme://host:port` in an answer (`nextUri`, ...) is rewritten to this listener,
  so a client that follows it comes back here instead of going around the proxy.
"""
import http.client
import re
import ssl
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from .errors import ApiError

MAX_REQUEST = 16 * 1024 * 1024
MAX_RESPONSE = 64 * 1024 * 1024
TIMEOUT = 300
METHODS = ("GET", "POST", "PUT", "DELETE", "HEAD")
_HOST = re.compile(r"^[A-Za-z0-9_.\-:\[\]]{1,255}$")
# Not forwarded from dbt: the proxy sets its own, or the header is hop-by-hop.
_DROP_REQUEST = {
    "authorization", "host", "cookie", "connection", "content-length", "transfer-encoding",
    "accept-encoding", "upgrade", "proxy-authorization", "proxy-connection", "te", "keep-alive",
    "expect",
}
_DROP_RESPONSE = {
    "connection", "content-length", "transfer-encoding", "content-encoding", "keep-alive",
    "proxy-authenticate", "set-cookie", "upgrade", "te", "trailer",
}


class Engine:
    """One configured engine: where to go, how to trust it, and the token."""

    def __init__(self, scheme, host, port, token, tls_cert, verify):
        self.scheme, self.host, self.port, self.token = scheme, host, port, token
        if scheme == "https":
            if not verify:
                ctx = ssl._create_unverified_context()
            elif tls_cert:
                ctx = ssl.create_default_context(cadata=tls_cert)
            else:
                ctx = ssl.create_default_context()
            self.ctx = ctx
        else:
            self.ctx = None
        default = 443 if scheme == "https" else 80
        base = re.escape(f"{scheme}://{host}")
        # `scheme://host:port`, or `scheme://host` when the port is the scheme's default.
        self.base_re = re.compile(
            base + (f"(?::{port})?" if port == default else f":{port}") + r"(?![\w.\-])"
        )


def parse(body):
    """The `/engine` request: a clean Engine, or ApiError."""
    if not isinstance(body, dict):
        raise ApiError(400, "invalid_input", "engine is required")
    host, port, scheme = body.get("host"), body.get("port"), body.get("http_scheme", "https")
    token, cert = body.get("token"), body.get("tls_cert")
    if not isinstance(host, str) or not _HOST.fullmatch(host):
        raise ApiError(400, "invalid_input", "engine.host is missing or invalid")
    if isinstance(port, bool) or not isinstance(port, int) or not 1 <= port <= 65535:
        raise ApiError(400, "invalid_input", "engine.port is missing or invalid")
    if scheme not in ("http", "https"):
        raise ApiError(400, "invalid_input", "engine.http_scheme must be http or https")
    if (
        not isinstance(token, str)
        or not token
        or len(token) > 16384
        or any(c in token for c in "\r\n\0")
    ):
        raise ApiError(400, "invalid_input", "engine.token is missing or invalid")
    if cert is not None and (not isinstance(cert, str) or len(cert) > 65536):
        raise ApiError(400, "invalid_input", "engine.tls_cert is invalid")
    try:
        return Engine(scheme, host, port, token, cert, body.get("verify", True) is not False)
    except (ssl.SSLError, ValueError):
        raise ApiError(400, "invalid_input", "engine.tls_cert is invalid")


class EngineProxy:
    def __init__(self):
        self._lock = threading.Lock()
        self._engine = None
        self.port = None

    def configure(self, body):
        eng = parse(body)
        with self._lock:
            self._engine = eng
        return {"ok": True}

    def clear(self, _body=None):
        with self._lock:
            self._engine = None
        return {"ok": True}

    def engine(self):
        with self._lock:
            return self._engine

    # -- the listener dbt talks to ------------------------------------------------------

    def server(self, port, host="127.0.0.1"):
        proxy = self

        class H(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *a):
                pass

            def _fail(self, status, msg):
                data = ('{"error":"%s"}' % msg).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Connection", "close")
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(data)
                self.close_connection = True

            def _forward(self):
                eng = proxy.engine()
                if eng is None:
                    return self._fail(503, "no engine is configured")
                path = self.path
                if not path.startswith("/v1/") or ".." in path or "\r" in path or "\n" in path:
                    return self._fail(404, "not found")
                try:
                    n = int(self.headers.get("Content-Length") or 0)
                except ValueError:
                    n = -1
                if n < 0 or n > MAX_REQUEST:
                    return self._fail(400, "bad Content-Length")
                body = self.rfile.read(n) if n else None
                headers = {
                    k: v for k, v in self.headers.items() if k.lower() not in _DROP_REQUEST
                }
                headers["Authorization"] = "Bearer " + eng.token
                headers["Accept-Encoding"] = "identity"
                try:
                    if eng.scheme == "https":
                        conn = http.client.HTTPSConnection(
                            eng.host, eng.port, timeout=TIMEOUT, context=eng.ctx
                        )
                    else:
                        conn = http.client.HTTPConnection(eng.host, eng.port, timeout=TIMEOUT)
                    try:
                        conn.request(self.command, path, body=body, headers=headers)
                        r = conn.getresponse()
                        data = r.read(MAX_RESPONSE + 1)
                    finally:
                        conn.close()
                except (OSError, http.client.HTTPException):
                    return self._fail(502, "the engine could not be reached")
                if len(data) > MAX_RESPONSE:
                    return self._fail(502, "the engine answer is too large")
                local = f"http://127.0.0.1:{self.server.server_address[1]}"
                ctype = r.getheader("Content-Type", "")
                if "json" in ctype.lower():
                    data = eng.base_re.sub(local, data.decode("utf-8", "replace")).encode()
                self.send_response(r.status)
                for k, v in r.getheaders():
                    if k.lower() not in _DROP_RESPONSE:
                        self.send_header(k, eng.base_re.sub(local, v))
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(data)

            do_GET = do_POST = do_PUT = do_DELETE = do_HEAD = lambda self: self._forward()

            def do_PATCH(self):
                self._fail(405, "method not allowed")

            do_OPTIONS = do_CONNECT = do_TRACE = do_PATCH

        srv = ThreadingHTTPServer((host, port), H)
        srv.daemon_threads = True
        self.port = srv.server_address[1]
        return srv
