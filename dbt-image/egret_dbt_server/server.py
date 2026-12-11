"""HTTP surface of the session server (spec section 6). stdlib only.

Every request but `/healthz` carries `Authorization: Bearer <EGRET_DBT_TOKEN>`. Egret also
sends `X-Egret-Ctx` (base64 JSON: default_branch, subdirectory, author); credentials travel
only in the body of init, pull, push and prune.
"""
import base64
import hmac
import json
import os
import tempfile
import threading
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

from . import fsops, lint, manifest, runner
from .invocations import Invocations, defer_state_dir
from .errors import ApiError
from .gitops import Git, Remote, check_branch
from .tls import TlsServerMixin

MAX_BODY = 12 * 1024 * 1024


class App:
    def __init__(self, workspace, token):
        self.workspace = os.path.realpath(workspace)
        self.repo_dir = os.path.join(self.workspace, "repo")
        self.token = token
        self.git_lock = threading.RLock()
        self.gate = runner.Gate()
        self.runner = runner.Runner(self.gate)
        self.invocations = Invocations(self.gate, self.workspace, self.repo_dir, self._head)

    def _head(self):
        import subprocess

        try:
            out = subprocess.run(
                ["git", "-C", self.repo_dir, "rev-parse", "HEAD"], capture_output=True,
                timeout=10, env={"PATH": os.environ.get("PATH", ""), "GIT_OPTIONAL_LOCKS": "0"},
            )
            return out.stdout.decode().strip() or None if out.returncode == 0 else None
        except Exception:
            return None

    def _follow_default_branch(self, branch, remote, cloned):
        """Check the new default branch out when the project's changed since the last init.

        The branch the last init used lives in a marker beside the clone (never inside it). A
        working copy that predates the marker is not switched: its branch is unknown to us. While
        the switch is blocked the marker stays, so every init repeats the warning until the user
        has cleaned up; returns the warning or None.
        """
        marker = os.path.join(self.workspace, "default_branch")
        try:
            with open(marker) as f:
                last = f.read().strip()
        except OSError:
            last = None
        if last and last != branch and not cloned:
            warning = Git(self.repo_dir, self.repo_dir, branch).switch_default(branch, remote)
            if warning:
                return warning
        if last != branch:
            with open(marker, "w") as f:
                f.write(branch + "\n")
        return None

    def put_defer_state(self, body):
        """Stage the manifest dbt `--defer --state` reads. Written whole, then renamed into place
        (a command never sees half of it), and made read-only for the file's owner."""
        manifest = body.get("manifest")
        if not isinstance(manifest, dict):
            raise ApiError(400, "invalid_input", "manifest must be a JSON object")
        d = defer_state_dir(self.workspace)
        os.makedirs(d, mode=0o755, exist_ok=True)
        # A temp file of its own per call: two commands staging together must not share one.
        fd, tmp = tempfile.mkstemp(prefix=".manifest-", suffix=".tmp", dir=d)
        try:
            with os.fdopen(fd, "w") as f:
                json.dump(manifest, f)
            os.chmod(tmp, 0o444)
            os.replace(tmp, os.path.join(d, "manifest.json"))
        except BaseException:
            try:
                os.chmod(tmp, 0o600)
                os.remove(tmp)
            except FileNotFoundError:
                pass
            raise
        return {"staged": True, "run_id": body.get("run_id")}

    def clear_defer_state(self):
        try:
            os.remove(os.path.join(defer_state_dir(self.workspace), "manifest.json"))
        except FileNotFoundError:
            pass
        return None

    def project_dir(self, sub):
        sub = fsops.clean_rel(sub)
        pdir = os.path.join(self.repo_dir, sub) if sub else self.repo_dir
        # A committed symlink must not move the project root outside the repository.
        real, repo = os.path.realpath(pdir), os.path.realpath(self.repo_dir)
        if real != repo and not real.startswith(repo + os.sep):
            raise ApiError(400, "invalid_path", "the project subdirectory leaves the repository")
        if any(fsops._hidden(t) for t in real[len(repo):].split(os.sep)):
            raise ApiError(400, "invalid_path", "invalid project subdirectory")
        return pdir

    def ctx(self, header):
        try:
            c = json.loads(base64.b64decode(header or "e30=")) if header else {}
        except Exception:
            raise ApiError(400, "invalid_input", "bad X-Egret-Ctx")
        if not os.path.isdir(os.path.join(self.repo_dir, ".git")):
            raise ApiError(409, "not_initialised", "the working copy is not cloned yet")
        pdir = self.project_dir(c.get("subdirectory", ""))
        if not os.path.isdir(pdir):
            raise ApiError(404, "not_found", "the project subdirectory is not in the repository")
        git = Git(self.repo_dir, pdir, c.get("default_branch", "main"), c.get("author"))
        return git, fsops.Root(pdir)

    # -- handlers: (git, root, query, body) -> json ----------------------------------

    def init(self, body):
        url = body.get("repo_url")
        branch = body.get("branch") or "main"
        if not isinstance(url, str) or not url:
            raise ApiError(400, "invalid_input", "repo_url is required")
        if url.startswith("-"):
            raise ApiError(400, "invalid_input", "invalid repo_url")
        with self.git_lock:
            remote = Remote(body.get("remote"))
            cloned = Git.clone(branch, self.repo_dir, remote)
            warning = self._follow_default_branch(branch, remote, cloned)
            pdir = self.project_dir(body.get("subdirectory", ""))
            if not os.path.isdir(pdir):
                raise ApiError(
                    422, "subdirectory_not_found",
                    "the project subdirectory is not in the repository",
                )
            runner.ensure_overrides(pdir, self.repo_dir)
        return {"cloned": cloned, "dbt_version": runner.dbt_version(), "warning": warning}


def routes(app):
    def with_ctx(fn):
        def run(h, q, body):
            git, root = app.ctx(h.headers.get("X-Egret-Ctx"))
            return fn(git, root, q, body)

        return run

    def locked(fn):
        def run(git, root, q, body):
            with app.git_lock:
                return fn(git, root, q, body)

        return run

    def one(q, k):
        v = q.get(k)
        return v[0] if v else None

    def files(git, root, q, body):
        flags = git.flags()
        return fsops.list_dir(root, one(q, "path"), one(q, "recursive") == "true", flags)

    def remote_of(body):
        return Remote((body or {}).get("remote"))

    t = {
        ("GET", "/fs/list"): files,
        ("GET", "/fs/file"): lambda g, r, q, b: fsops.read_file(r, one(q, "path")),
        ("PUT", "/fs/file"): lambda g, r, q, b: fsops.save_file(r, one(q, "path"), b),
        ("DELETE", "/fs/file"): lambda g, r, q, b: fsops.delete_path(r, one(q, "path")),
        ("POST", "/fs/move"): lambda g, r, q, b: fsops.move_path(r, b.get("from"), b.get("to")),
        # Read-only: never queue behind a pull/push (up to minutes); GIT_OPTIONAL_LOCKS=0 keeps
        # them from taking the index lock.
        ("GET", "/git/status"): lambda g, r, q, b: g.status(),
        ("GET", "/git/diff"): lambda g, r, q, b: g.diff(one(q, "path")),
        ("GET", "/git/branches"): lambda g, r, q, b: g.branches(),
        ("POST", "/git/pull"): locked(lambda g, r, q, b: g.pull(bool(b.get("rebase")), remote_of(b))),
        ("POST", "/git/commit"): locked(lambda g, r, q, b: g.commit(b.get("message"), b.get("paths"))),
        ("POST", "/git/push"): locked(
            lambda g, r, q, b: g.push(b.get("set_upstream"), remote_of(b))
        ),
        ("POST", "/git/checkout"): locked(lambda g, r, q, b: g.checkout(b.get("branch"))),
        ("POST", "/git/branch"): locked(
            lambda g, r, q, b: g.create_branch(b.get("name"), b.get("from"))
        ),
        ("POST", "/git/revert"): locked(lambda g, r, q, b: g.revert(b.get("paths"))),
        ("POST", "/git/prune"): locked(lambda g, r, q, b: g.prune(remote_of(b))),
    }
    def after(q):
        v = one(q, "after")
        try:
            return int(v) if v else 0
        except ValueError:
            raise ApiError(400, "invalid_input", "after must be an integer")

    def uuid_of(v):
        import uuid

        try:
            return str(uuid.UUID(v))
        except ValueError:
            raise ApiError(404, "not_found", "no such invocation")

    def pdir(root):
        return root.path

    t.update({
        ("POST", "/preview"): lambda g, r, q, b: app.runner.preview(
            pdir(r), app.repo_dir, app.workspace, b),
        ("POST", "/compile"): lambda g, r, q, b: app.runner.compile(
            pdir(r), app.repo_dir, app.workspace, b),
        ("POST", "/invocations"): lambda g, r, q, b: app.invocations.start(pdir(r), b),
        ("POST", "/lint"): lambda g, r, q, b: lint.lint(r, pdir(r), b),
        ("POST", "/format"): lambda g, r, q, b: lint.format_sql(r, pdir(r), b),
        ("GET", "/manifest/lineage"): lambda g, r, q, b: manifest.lineage(
            pdir(r), one(q, "select")),
        ("GET", "/manifest/index"): lambda g, r, q, b: manifest.index(pdir(r)),
    })
    out = {k: with_ctx(v) for k, v in t.items()}
    # /invocations/<id> and /invocations/<id>/cancel: matched by prefix in the handler.
    out[("GET", "/invocations/*")] = lambda h, q, body, inv: app.invocations.get(
        uuid_of(inv), after(q))
    out[("POST", "/invocations/*/cancel")] = lambda h, q, body, inv: app.invocations.cancel(
        uuid_of(inv))
    out[("PUT", "/defer-state")] = lambda h, q, body: app.put_defer_state(body)
    out[("DELETE", "/defer-state")] = lambda h, q, body: app.clear_defer_state()
    out[("POST", "/init")] = lambda h, q, body: app.init(body)
    out[("GET", "/info")] = lambda h, q, body: {"dbt_version": runner.dbt_version()}
    return out


def make_handler(app):
    table = routes(app)

    class H(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):  # no access log: paths can be sensitive
            pass

        def _send(self, status, obj):
            data = b"" if obj is None else json.dumps(obj).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def _handle(self, method):
            try:
                u = urlparse(self.path)
                if method == "GET" and u.path == "/healthz":
                    return self._send(200, {"ok": True})
                got = self.headers.get("Authorization", "")
                want = f"Bearer {app.token}"
                if not hmac.compare_digest(got.encode(), want.encode()):
                    return self._send(401, {"error": "unauthorized", "code": "unauthorized"})
                body = {}
                try:
                    n = int(self.headers.get("Content-Length") or 0)
                except ValueError:
                    n = -1
                if n < 0:
                    raise ApiError(400, "invalid_input", "bad Content-Length")
                if n > MAX_BODY:
                    raise ApiError(413, "file_too_large", "request too large")
                if n:
                    raw = self.rfile.read(n)
                    try:
                        body = json.loads(raw)
                    except ValueError:
                        raise ApiError(400, "invalid_input", "body is not JSON")
                    if not isinstance(body, dict):
                        raise ApiError(400, "invalid_input", "body must be an object")
                fn = table.get((method, u.path))
                extra = ()
                if fn is None:
                    parts = u.path.strip("/").split("/")
                    if parts[0] == "invocations" and len(parts) == 2:
                        fn, extra = table.get((method, "/invocations/*")), (parts[1],)
                    elif parts[0] == "invocations" and len(parts) == 3 and parts[2] == "cancel":
                        fn, extra = table.get((method, "/invocations/*/cancel")), (parts[1],)
                if fn is None:
                    raise ApiError(404, "not_found", "no such endpoint")
                res = fn(self, parse_qs(u.query), body, *extra)
                if res is None:
                    return self._send(204, None)
                self._send(200, res)
            except ApiError as e:
                self._send(e.status, {"error": e.message, "code": e.code})
            except Exception:  # never echo internals; they go to stderr
                traceback.print_exc()
                self._send(500, {"error": "internal error", "code": "internal"})

        def do_GET(self):
            self._handle("GET")

        def do_PUT(self):
            self._handle("PUT")

        def do_POST(self):
            self._handle("POST")

        def do_DELETE(self):
            self._handle("DELETE")

    return H


class _Server(TlsServerMixin, ThreadingHTTPServer):
    pass


def serve(host, port, workspace, token, tls=None):
    """`tls`: an `ssl.SSLContext` (see `tls.py`) to require mTLS; None serves plain HTTP."""
    app = App(workspace, token)
    srv = _Server((host, port), make_handler(app))
    srv.tls_context = tls
    srv.daemon_threads = True
    srv.app = app
    return srv
