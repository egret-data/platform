"""gitd: the git sidecar of a dbt session pod (#1002). stdlib only.

It runs as its own uid (2000), in its own container, so the repository credential exists only in
this process and the git children it starts: the dbt container (uid 1000) cannot read their
environment, nor the temporary ssh key file. Two listeners:

- TCP (`EGRET_GITD_PORT`), `Authorization: Bearer <EGRET_GIT_TOKEN>`: only egret holds that token
  (a Secret key mounted into this container alone). `POST /grants` registers a credential and
  returns an opaque handle; the credential never passes through the dbt server.
- unix socket (`EGRET_GITD_SOCKET`), used by the dbt server: `POST /op` runs one whitelisted git
  operation for a handle. The socket is reachable by uid 1000 (the server and dbt share it), so a
  handle is the capability: it lives in the server's memory, is short-lived, and the operations
  are fixed (clone, fetch, push, ls-remote) against the URL egret registered, never argv.

A git that holds a credential never reads a config dbt can write. The working copy's `.git/config`
(url-scoped `http.<url>.proxy`, `sslVerify`, `credential.*`, `insteadOf`, `remote.*`) beats any
global `-c` override, so the network step runs in a bare mirror that only gitd owns (under gitd's
own temp dir, never on the shared volume), with `GIT_DIR` pinned to it. Objects move between the
mirror and the working copy by a second, credential-free git over the `file` transport. Every call
also overrides the config that could redirect or leak the credential (hooks, proxy, helpers, TLS
checks), takes the URL from the grant, and scopes the https header to that URL. The protected
(default) branch is part of the grant egret registers, never a parameter of the caller.

In the dev launcher gitd runs as the same uid as the dbt server, so there this is defence in
depth, not a boundary; the boundary is the pod profile (separate uid, own container).
"""
import base64
import hashlib
import hmac
import json
import os
import re
import secrets
import shlex
import shutil
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer
from urllib.parse import urlparse

from .errors import ApiError

TIMEOUT_REMOTE = 180
GRANT_TTL = 600
MAX_GRANTS = 64
GRANT_REUSE_MIN = 60  # seconds of life a grant must have left to be handed out again
MAX_BODY = 1024 * 1024
KNOWN_HOSTS = os.environ.get("EGRET_DBT_KNOWN_HOSTS", "/etc/egret-dbt/known_hosts")
_BRANCH_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._/-]{0,199}$")
ALL_HEADS = "+refs/heads/*:refs/remotes/origin/*"
ALL_TO_MIRROR = "+refs/heads/*:refs/heads/*"
PUSH_REF = "refs/egret/push"


def harden_process():
    """Refuse `/proc/<pid>/{environ,mem}` and ptrace to other processes of the same uid (Linux).

    Popping a variable from `os.environ` does not clear the bytes the kernel keeps for
    `/proc/<pid>/environ`, and a grant handle lives in this process's memory."""
    try:
        import ctypes

        libc = ctypes.CDLL(None, use_errno=True)
        PR_SET_DUMPABLE = 4
        if libc.prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) != 0:
            return False
        return True
    except (OSError, AttributeError):
        return False


def check_branch(name):
    if (
        not isinstance(name, str)
        or not _BRANCH_RE.fullmatch(name)
        or ".." in name
        or name.endswith("/")
        or name.endswith(".lock")
        or "//" in name
    ):
        raise ApiError(400, "invalid_input", "invalid branch name")
    return name


def _is_ip(host):
    import ipaddress

    try:
        ipaddress.ip_address(host)
        return True
    except ValueError:
        return False


def _redact(text, secrets_):
    for s in secrets_:
        if s and len(s) >= 4:
            text = text.replace(s, "***")
    return text


class Grant:
    def __init__(self, url, credential, pin, default_branch, key):
        self.url = url
        self.cred = credential
        self.pin = pin
        self.default_branch = default_branch
        self.key = key
        self.expires = time.monotonic() + GRANT_TTL

    def secrets(self):
        c = self.cred or {}
        out = [c.get("password"), c.get("key")]
        if c.get("kind") == "basic":
            out.append(
                base64.b64encode(
                    f"{c.get('username', '')}:{c.get('password', '')}".encode()
                ).decode()
            )
        return [s for s in out if s]


class Gitd:
    def __init__(self, workspace, token, protocols=None):
        self.workspace = os.path.realpath(workspace)
        self.repo_dir = os.path.join(self.workspace, "repo")
        self.token = token
        self.protocols = protocols or os.environ.get("EGRET_DBT_GIT_PROTOCOLS", "https:ssh")
        self.grants = {}
        self.lock = threading.Lock()
        # gitd's own scratch: never on the shared working volume, so dbt cannot replace it.
        self.state = tempfile.mkdtemp(prefix="egret-gitd-")
        os.chmod(self.state, 0o700)
        self.git_lock = threading.Lock()

    # -- grants -----------------------------------------------------------------------

    def register(self, body):
        url = body.get("url")
        if not isinstance(url, str) or not url or url.startswith("-"):
            raise ApiError(400, "invalid_input", "invalid url")
        cred = body.get("credential")
        if cred is not None:
            if not isinstance(cred, dict) or cred.get("kind") not in ("basic", "ssh"):
                raise ApiError(400, "invalid_input", "invalid credential")
        pin = body.get("pin")
        if pin is not None and not (
            isinstance(pin, dict) and all(k in pin for k in ("ip", "host", "port"))
        ):
            raise ApiError(400, "invalid_input", "invalid pin")
        # The protected branch is fixed here, by egret, not by whoever later holds the handle.
        default = body.get("default_branch")
        if default is None:
            raise ApiError(400, "invalid_input", "default_branch is required")
        default = check_branch(default)
        key = hashlib.sha256(
            json.dumps([url, cred, pin, default], sort_keys=True).encode()
        ).hexdigest()
        now = time.monotonic()
        with self.lock:
            for h in [h for h, g in self.grants.items() if g.expires <= now]:
                del self.grants[h]
            # The same session registers the same grant for every command: hand back the live
            # one instead of filling the table (it is never extended, so it still expires).
            for h, g in self.grants.items():
                if g.key == key and g.expires - now > GRANT_REUSE_MIN:
                    return {"grant": h}
            if len(self.grants) >= MAX_GRANTS:
                raise ApiError(429, "too_many_grants", "too many open grants")
            handle = secrets.token_urlsafe(32)
            self.grants[handle] = Grant(url, cred, pin, default, key)
        return {"grant": handle}

    def grant_of(self, handle):
        with self.lock:
            g = self.grants.get(handle) if isinstance(handle, str) else None
            if g is None or g.expires <= time.monotonic():
                self.grants.pop(handle, None) if isinstance(handle, str) else None
                raise ApiError(403, "grant_invalid", "unknown or expired grant")
            return g

    # -- operations -------------------------------------------------------------------

    def op(self, body):
        g = self.grant_of(body.get("grant"))
        name = body.get("op")
        p = body.get("params") or {}
        if not isinstance(p, dict):
            raise ApiError(400, "invalid_input", "params must be an object")
        fn = {
            "clone": self._clone,
            "fetch": self._fetch,
            "push": self._push,
            "ls_remote": self._ls_remote,
        }.get(name)
        if fn is None:
            raise ApiError(400, "invalid_input", "unknown operation")
        return fn(g, p)

    def _mirror(self, g):
        """The bare repository the credentialed git runs in: gitd's own, one per URL."""
        d = os.path.join(self.state, hashlib.sha256(g.url.encode()).hexdigest()[:16])
        bare = os.path.join(d, "mirror.git")
        if not os.path.isdir(bare):
            os.makedirs(d, mode=0o700, exist_ok=True)
            self._local(["init", "--bare", "-q", bare], cwd=d, git_dir=bare)
        return d, bare

    def _remote(self, g, args):
        """A git with the credential, over the mirror only. Returns stdout."""
        d, bare = self._mirror(g)
        return self._git(g, args, cwd=d, git_dir=bare)

    def _clone(self, g, p):
        branch = check_branch(p.get("branch"))
        if os.path.isdir(os.path.join(self.repo_dir, ".git")):
            return {"cloned": False}
        os.makedirs(self.workspace, exist_ok=True)
        with self.git_lock:
            _, bare = self._mirror(g)
            self._remote(g, ["fetch", "--prune", "--", g.url, ALL_TO_MIRROR])
            if self._local(
                ["rev-parse", "--verify", "-q", f"refs/heads/{branch}"], cwd=bare, git_dir=bare,
                check=False,
            ).strip() == "":
                raise ApiError(422, "git_failed", f"fatal: Remote branch {branch} not found in upstream origin")
            # No credential from here: a local clone of the mirror, then point it at the real url.
            self._local(
                ["clone", "--branch", branch, "-c", "core.sharedRepository=group", "--", bare,
                 self.repo_dir],
                cwd=self.workspace,
            )
            self._local(["remote", "set-url", "origin", g.url], cwd=self.repo_dir)
        return {"cloned": True}

    def _fetch(self, g, p):
        """`branch`: one branch; none: every branch (optionally `prune`)."""
        prune = bool(p.get("prune"))
        if p.get("branch") is not None:
            b = check_branch(p["branch"])
            into_mirror = f"+refs/heads/{b}:refs/heads/{b}"
            into_repo = f"+refs/heads/{b}:refs/remotes/origin/{b}"
        else:
            into_mirror = ALL_TO_MIRROR
            into_repo = ALL_HEADS
        with self.git_lock:
            _, bare = self._mirror(g)
            self._remote(
                g, ["fetch", *(["--prune"] if prune and p.get("branch") is None else []), "--",
                    g.url, into_mirror],
            )
            self._local(
                ["fetch", *(["--prune"] if prune else []), "--", bare, into_repo],
                cwd=self.repo_dir,
            )
        return {}

    def _push(self, g, p):
        branch = check_branch(p.get("branch"))
        if branch == g.default_branch:
            raise ApiError(
                422, "protected_branch", "the current branch is protected; create a branch first"
            )
        with self.git_lock:
            _, bare = self._mirror(g)
            # Objects come over the credential-free local transport, then the credentialed
            # push runs in the mirror.
            self._local(
                ["fetch", "--no-tags", "--", self.repo_dir, f"+refs/heads/{branch}:{PUSH_REF}"],
                cwd=bare, git_dir=bare,
            )
            self._remote(g, ["push", "--", g.url, f"{PUSH_REF}:refs/heads/{branch}"])
        return {}

    def _ls_remote(self, g, p):
        out = self._remote(g, ["ls-remote", "--", g.url])
        return {"refs": out.count("\n")}

    # -- git --------------------------------------------------------------------------

    def _env(self, g, tmpdir):
        env = {
            "PATH": os.environ.get("PATH", ""),
            "HOME": tmpdir,
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_ALLOW_PROTOCOL": self.protocols,
            "GIT_LITERAL_PATHSPECS": "1",
            "GIT_OPTIONAL_LOCKS": "0",
            "LC_ALL": "C",
        }
        # Command-line style overrides beat the repository config, which dbt can write.
        conf = [
            ("safe.directory", "*"),
            ("core.hooksPath", "/dev/null"),
            ("core.fsmonitor", "false"),
            ("core.sshCommand", ""),
            ("core.gitProxy", ""),
            ("core.askPass", ""),
            ("core.sharedRepository", "group"),
            ("credential.helper", ""),
            ("http.proxy", ""),
            ("http.sslVerify", "true"),
            ("http.followRedirects", "false"),
            ("gc.auto", "0"),
            ("maintenance.auto", "false"),
            ("fetch.fsckObjects", "false"),
        ]
        pin = g.pin
        ssh_pin = ""
        if pin:
            if pin.get("ssh"):
                ssh_pin = (
                    " -o " + shlex.quote(f"HostName={pin['ip']}")
                    + " -o " + shlex.quote(f"HostKeyAlias={pin['host']}")
                )
            elif not _is_ip(pin["host"]):
                conf.append(
                    ("http.curloptResolve", f"{pin['host']}:{pin['port']}:{pin['ip']}")
                )
        ssh_base = (
            "ssh -o BatchMode=yes -o ProxyCommand=none -o ProxyJump=none "
            f"-o StrictHostKeyChecking=yes -o {shlex.quote('UserKnownHostsFile=' + KNOWN_HOSTS)}"
            f"{ssh_pin}"
        )
        cred = g.cred
        if cred and cred.get("kind") == "basic":
            tok = base64.b64encode(f"{cred['username']}:{cred['password']}".encode()).decode()
            # Scoped to the registered URL: a rewritten or redirected URL never gets it.
            conf.append((f"http.{g.url}.extraHeader", f"Authorization: Basic {tok}"))
        elif cred and cred.get("kind") == "ssh":
            keyfile = os.path.join(tmpdir, "id")
            body = cred["key"]
            if not body.endswith("\n"):
                body += "\n"
            fd = os.open(keyfile, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write(body)
            env["GIT_SSH_COMMAND"] = f"{ssh_base} -i {shlex.quote(keyfile)} -o IdentitiesOnly=yes"
        elif ssh_pin:
            env["GIT_SSH_COMMAND"] = ssh_base
        env["GIT_CONFIG_COUNT"] = str(len(conf))
        for i, (k, v) in enumerate(conf):
            env[f"GIT_CONFIG_KEY_{i}"] = k
            env[f"GIT_CONFIG_VALUE_{i}"] = v
        return env

    def _local(self, args, cwd, git_dir=None, check=True):
        """A git with NO credential (init, local clone/fetch between gitd's mirror and the working
        copy). Only the `file` transport is allowed. In the working copy `GIT_DIR` is unset so git
        finds `.git`; the repository's config is read here, but nothing secret is in reach."""
        g = Grant("-", None, None, "-", "")
        return self._git(g, args, cwd=cwd, git_dir=git_dir, local=True, check=check, work=True)

    def _git(self, g, args, cwd, git_dir, local=False, check=True, work=False):
        if g.cred and g.cred.get("kind") == "ssh" and not os.path.isfile(KNOWN_HOSTS):
            raise ApiError(
                422,
                "ssh_host_unverified",
                "no known_hosts is configured for ssh remotes; ask the operator",
            )
        tmpdir = tempfile.mkdtemp(prefix="egret-git-")
        os.chmod(tmpdir, 0o700)
        try:
            env = self._env(g, tmpdir)
            # Never discover a repository: the one git works in is gitd's own.
            if git_dir:
                env["GIT_DIR"] = git_dir
            elif not work:
                env["GIT_DIR"] = os.path.join(tmpdir, "none.git")
            if local:
                env["GIT_ALLOW_PROTOCOL"] = "file"
            # `-c` after `clone`'s subcommand is a clone option; global ones go before it.
            argv = ["git", *args]
            p = subprocess.Popen(
                argv,
                cwd=cwd,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                start_new_session=True,
            )
            try:
                out, err = p.communicate(timeout=TIMEOUT_REMOTE)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                p.communicate()
                raise ApiError(504, "git_timeout", "git timed out")
            if p.returncode != 0 and not check:
                return ""
            if p.returncode != 0:
                msg = _redact(err.decode("utf-8", "replace"), g.secrets()).strip()
                lines = [ln for ln in msg.splitlines() if ln.strip()]
                line = next(
                    (ln for ln in lines if ln.startswith(("fatal:", "error:"))),
                    lines[0] if lines else "git failed",
                )
                raise ApiError(422, "git_failed", line[:300])
            return out.decode("utf-8", "replace")
        finally:
            shutil.rmtree(tmpdir, ignore_errors=True)


# -- HTTP -----------------------------------------------------------------------------


def _handler(app, routes, token):
    class H(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):
            pass

        def _send(self, status, obj):
            data = json.dumps(obj).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def _handle(self, method):
            try:
                path = urlparse(self.path).path
                if method == "GET" and path == "/healthz":
                    return self._send(200, {"ok": True})
                fn = routes.get((method, path))
                if fn is None:
                    raise ApiError(404, "not_found", "no such endpoint")
                if token is not None:
                    got = self.headers.get("Authorization", "")
                    if not hmac.compare_digest(got.encode(), f"Bearer {token}".encode()):
                        raise ApiError(401, "unauthorized", "unauthorized")
                try:
                    n = int(self.headers.get("Content-Length") or 0)
                except ValueError:
                    n = -1
                if n < 0 or n > MAX_BODY:
                    raise ApiError(400, "invalid_input", "bad Content-Length")
                body = {}
                if n:
                    try:
                        body = json.loads(self.rfile.read(n))
                    except ValueError:
                        raise ApiError(400, "invalid_input", "body is not JSON")
                    if not isinstance(body, dict):
                        raise ApiError(400, "invalid_input", "body must be an object")
                self._send(200, fn(body))
            except ApiError as e:
                self._send(e.status, {"error": e.message, "code": e.code})
            except Exception:
                traceback.print_exc()
                self._send(500, {"error": "internal error", "code": "internal"})

        do_GET = lambda self: self._handle("GET")  # noqa: E731
        do_POST = lambda self: self._handle("POST")  # noqa: E731

    return H


class _UnixServer(socketserver.ThreadingMixIn, HTTPServer):
    address_family = __import__("socket").AF_UNIX
    daemon_threads = True

    def server_bind(self):
        socketserver.UnixStreamServer.server_bind(self)
        self.server_name = "unix"
        self.server_port = 0

    def get_request(self):
        req, _ = self.socket.accept()
        return req, ("unix", 0)


def serve(workspace, token, port, socket_path, host="0.0.0.0", protocols=None):
    """Returns (tcp_server, unix_server, app); the caller runs serve_forever on both."""
    app = Gitd(workspace, token, protocols)
    # Egret registers grants (token required); the dbt server runs operations (handle required).
    tcp = ThreadingHTTPServer((host, port), _handler(app, {("POST", "/grants"): app.register}, token))
    tcp.daemon_threads = True
    old = os.umask(0o007)  # the socket is reachable by the group (1000) only
    try:
        if os.path.exists(socket_path):
            os.unlink(socket_path)
        unix = _UnixServer(socket_path, _handler(app, {("POST", "/op"): app.op}, None))
    finally:
        os.umask(old)
    return tcp, unix, app


def main():
    token = os.environ.get("EGRET_GIT_TOKEN", "")
    if len(token) < 16:
        print("EGRET_GIT_TOKEN is missing or too short", file=sys.stderr)
        return 2
    os.environ.pop("EGRET_GIT_TOKEN", None)
    harden_process()
    # Group-writable files: the dbt uid (same group) works in what gitd clones and fetches.
    os.umask(0o002)
    tcp, unix, _ = serve(
        os.environ.get("EGRET_DBT_WORKSPACE", "/workspace"),
        token,
        int(os.environ.get("EGRET_GITD_PORT", "8081")),
        os.environ.get("EGRET_GITD_SOCKET", "/run/egret-gitd/gitd.sock"),
        os.environ.get("EGRET_GITD_HOST", "0.0.0.0"),
    )
    port_file = os.environ.get("EGRET_GITD_PORT_FILE")
    if port_file:
        tmp = port_file + ".tmp"
        with open(tmp, "w") as f:
            f.write(str(tcp.server_address[1]))
        os.replace(tmp, port_file)
    threading.Thread(target=unix.serve_forever, daemon=True).start()
    tcp.serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
