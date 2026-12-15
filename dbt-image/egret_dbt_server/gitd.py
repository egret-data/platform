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

Invariant: gitd never runs git on a directory dbt can write (the working copy, any path under
the shared volume), and every git it starts has `GIT_DIR` pinned to a bare mirror that gitd owns.
Config, hooks and alternates (`alternateRefsCommand`, submodules, url-scoped `http.<url>.proxy`,
`credential.*`, `insteadOf`) are therefore only ever read from the mirror. The network step runs
in that mirror. Objects reach the working copy by the dbt server itself, as its own uid and with no
credential: it clones or fetches FROM the mirror, which is mounted read-only into its container.
They reach the mirror, for a push, as a `git bundle` the dbt server writes into the shared
incoming directory: gitd copies the regular file into its own scratch (never following a link)
and checks that the copy starts with a `# v2|v3 git bundle` header (a `gitdir:` file or any
other non-bundle is refused before git sees it), then fetches from the copy, which reads the
pack and its ref list, nothing else. A bundle is at most MAX_BUNDLE (1 GiB); the sidecar's
scratch volume is sized to hold one. Every call also
overrides the config that could redirect or leak the credential (hooks, proxy, helpers, TLS
checks), takes the URL from the grant, and scopes the https header to that URL. The protected
(default) branch is part of the grant egret registers, never a parameter of the caller.

Remaining limit: the git that reads a pushed bundle parses data dbt wrote (a pack), so a memory
bug in git's pack parser would run in gitd's uid. The credential is not in that process's
environment, and gitd is not dumpable.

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
from stat import S_ISREG as stat_isreg
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer

from . import tls as tlsmod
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
# A job run may check out a tag (`git_ref`): its clone asks for the tags too. Sessions never do.
TAGS_TO_MIRROR = "+refs/tags/*:refs/tags/*"
PUSH_REF = "refs/egret/push"
INCOMING = ".egret-incoming"  # in the working volume: where dbt drops a bundle to push
MAX_BUNDLE = 1024 * 1024 * 1024
BUNDLE_HEADERS = (b"# v2 git bundle\n", b"# v3 git bundle\n")
_BUNDLE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,99}\.bundle$")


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
    def __init__(self, workspace, token, protocols=None, mirror_root=None, ops=None):
        self.workspace = os.path.realpath(workspace)
        # The operations this sidecar will run: all four in a session pod; a job pod's only
        # clones and fetches, so a step that holds the handle can never push.
        self.ops = frozenset(ops) if ops else frozenset(("clone", "fetch", "push", "ls_remote"))
        self.token = token
        self.protocols = protocols or os.environ.get("EGRET_DBT_GIT_PROTOCOLS", "https:ssh")
        self.grants = {}
        self.lock = threading.Lock()
        # gitd's own scratch: never on the shared working volume, so dbt cannot replace it.
        # TemporaryDirectory ties its lifetime to this object: close() on shutdown, or the
        # finalizer at interpreter exit, removes the whole tree (including mirrors in dev).
        self._state = tempfile.TemporaryDirectory(prefix="egret-gitd-")
        self.state = self._state.name
        os.chmod(self.state, 0o700)
        self.git_lock = threading.Lock()
        # The mirrors: gitd's, never writable by dbt. In a pod this is a volume gitd mounts
        # read-write and the dbt container read-only, so the dbt server can clone and fetch from it.
        self.mirror_root = os.path.realpath(mirror_root or os.path.join(self.state, "mirrors"))
        os.makedirs(self.mirror_root, mode=0o755, exist_ok=True)
        self._open_mirror_root()

    def _open_mirror_root(self):
        """The dbt container (another uid) must be able to read the mirrors. In a pod the root is
        a volume the kubelet made group-writable (`fsGroup`, mode 2777) and owned by root: this
        uid may use it but may not chmod it (EPERM), so a refused chmod is fine exactly when the
        directory already lets everyone in; anything less is an error."""
        try:
            os.chmod(self.mirror_root, 0o755)
        except PermissionError:
            if os.stat(self.mirror_root).st_mode & 0o555 != 0o555:
                raise

    def close(self):
        """Remove gitd's state directory. Idempotent; call while the servers are stopping."""
        state = getattr(self, "_state", None)
        if state is not None:
            self._state = None
            state.cleanup()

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
        if fn is None or name not in self.ops:
            raise ApiError(400, "invalid_input", "unknown operation")
        return fn(g, p)

    def _mirror(self, g):
        """The bare repository every git runs in: gitd's own, one per URL. Returns
        `(dir, bare, rel)`; `rel` is what the dbt server needs to find it under its read-only
        mount."""
        h = hashlib.sha256(g.url.encode()).hexdigest()[:16]
        d = os.path.join(self.mirror_root, h)
        bare = os.path.join(d, "mirror.git")
        if not os.path.isdir(bare):
            os.makedirs(d, mode=0o755, exist_ok=True)
            self._local(["init", "--bare", "-q", bare], cwd=d, git_dir=bare)
        return d, bare, f"{h}/mirror.git"

    def _remote(self, g, args):
        """A git with the credential, over the mirror only. Returns stdout."""
        d, bare, _ = self._mirror(g)
        return self._git(g, args, cwd=d, git_dir=bare)

    def _clone(self, g, p):
        """Bring every branch into the mirror and check `branch` is there. The dbt server makes
        the working copy itself, from the mirror, as its own uid."""
        branch = check_branch(p.get("branch"))
        with self.git_lock:
            _, bare, rel = self._mirror(g)
            specs = [ALL_TO_MIRROR] + ([TAGS_TO_MIRROR] if p.get("tags") is True else [])
            self._remote(g, ["fetch", "--prune", "--no-recurse-submodules", "--", g.url, *specs])
            if self._local(
                ["rev-parse", "--verify", "-q", f"refs/heads/{branch}"], cwd=bare, git_dir=bare,
                check=False,
            ).strip() == "":
                raise ApiError(422, "git_failed", f"fatal: Remote branch {branch} not found in upstream origin")
        return {"mirror": rel, "url": g.url}

    def _fetch(self, g, p):
        """`branch`: one branch; none: every branch (optionally `prune`). Into the mirror only;
        the dbt server then fetches from the mirror."""
        prune = bool(p.get("prune"))
        if p.get("branch") is not None:
            b = check_branch(p["branch"])
            into_mirror = f"+refs/heads/{b}:refs/heads/{b}"
        else:
            into_mirror = ALL_TO_MIRROR
        with self.git_lock:
            _, _, rel = self._mirror(g)
            self._remote(
                g, ["fetch", "--no-recurse-submodules", *(["--prune"] if prune and p.get("branch") is None else []), "--",
                    g.url, into_mirror],
            )
        return {"mirror": rel, "url": g.url}

    def _take_bundle(self, name, dest_dir):
        """Copy the bundle dbt left in the incoming directory into gitd's scratch. A link, a
        directory or an oversized file is refused; the copy is what git reads."""
        if not isinstance(name, str) or not _BUNDLE_RE.fullmatch(name):
            raise ApiError(400, "invalid_input", "invalid bundle name")
        try:
            dfd = os.open(
                os.path.join(self.workspace, INCOMING),
                os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW,
            )
        except OSError:
            raise ApiError(422, "git_failed", "no bundle to push")
        try:
            try:
                fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=dfd)
            except OSError:
                raise ApiError(422, "git_failed", "no bundle to push")
        finally:
            os.close(dfd)
        try:
            st = os.fstat(fd)
            if not stat_isreg(st.st_mode) or st.st_size > MAX_BUNDLE:
                raise ApiError(422, "git_failed", "the bundle is not a regular file or is too large")
            out = os.path.join(dest_dir, "in.bundle")
            with open(out, "wb") as o, os.fdopen(fd, "rb", closefd=False) as f:
                # A file git would treat as a repository (a `gitdir:` file) or as anything but a
                # bundle never reaches git: the first line of the copy must be a bundle header.
                head = f.read(len(BUNDLE_HEADERS[0]))
                if head not in BUNDLE_HEADERS:
                    raise ApiError(422, "git_failed", "the file is not a git bundle")
                o.write(head)
                left = MAX_BUNDLE - len(head)
                while left > 0:
                    chunk = f.read(min(1 << 20, left))
                    if not chunk:
                        break
                    o.write(chunk)
                    left -= len(chunk)
            return out
        finally:
            os.close(fd)

    def _push(self, g, p):
        branch = check_branch(p.get("branch"))
        if branch == g.default_branch:
            raise ApiError(
                422, "protected_branch", "the current branch is protected; create a branch first"
            )
        scratch = tempfile.mkdtemp(prefix="egret-bundle-", dir=self.state)
        os.chmod(scratch, 0o700)
        try:
            copy = self._take_bundle(p.get("bundle"), scratch)
            with self.git_lock:
                _, bare, _ = self._mirror(g)
                # The objects come from a bundle (a pack and its ref list), read in the mirror
                # with no credential and no working copy; then the credentialed push runs there.
                self._local(
                    ["fetch", "--no-tags", "--no-recurse-submodules", "--", copy,
                     f"+refs/heads/{branch}:{PUSH_REF}"],
                    cwd=bare, git_dir=bare,
                )
                self._remote(g, ["push", "--", g.url, f"{PUSH_REF}:refs/heads/{branch}"])
        finally:
            shutil.rmtree(scratch, ignore_errors=True)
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

    def _local(self, args, cwd, git_dir, check=True):
        """A git with NO credential, in a mirror (init, rev-parse, reading a bundle). Only the
        `file` transport is allowed, and `GIT_DIR` is always the mirror."""
        g = Grant("-", None, None, "-", "")
        return self._git(g, args, cwd=cwd, git_dir=git_dir, local=True, check=check)

    def _git(self, g, args, cwd, git_dir, local=False, check=True):
        if not git_dir:
            raise RuntimeError("git must run in a pinned mirror")
        for path in (cwd, git_dir):
            real = os.path.realpath(path)
            if real != self.mirror_root and not real.startswith(self.mirror_root + os.sep):
                # Never a directory dbt can write: not the working copy, not the shared volume.
                raise RuntimeError("git must run inside gitd's own mirror directory")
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
            env["GIT_DIR"] = git_dir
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
                raise ApiError(504, "git_timeout", f"git timed out after {TIMEOUT_REMOTE}s")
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


class _TcpServer(tlsmod.TLSMixin, ThreadingHTTPServer):
    pass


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


def serve(workspace, token, port, socket_path, host="0.0.0.0", protocols=None, mirror_root=None,
          ops=None, extra_routes=None, tls_ctx=None):
    """Returns (tcp_server, unix_server, app); the caller runs serve_forever on both.

    `extra_routes` are more token-protected TCP routes (the job pod's engine proxy)."""
    app = Gitd(workspace, token, protocols, mirror_root, ops)
    # Egret registers grants (token required); the dbt server runs operations (handle required).
    routes = {("POST", "/grants"): app.register, **(extra_routes or {})}
    tcp = _TcpServer((host, port), _handler(app, routes, token))
    tcp.tls_ctx = tls_ctx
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
    try:
        tls_ctx = tlsmod.context_from_env()
    except tlsmod.TlsConfigError as e:
        print(str(e), file=sys.stderr)
        return 2
    harden_process()
    # The mirror is read by the dbt uid through a read-only mount: world-readable, owner-writable.
    os.umask(0o022)
    socket_path = os.environ.get("EGRET_GITD_SOCKET", "/run/egret-gitd/gitd.sock")
    tcp, unix, app = serve(
        os.environ.get("EGRET_DBT_WORKSPACE", "/workspace"),
        token,
        int(os.environ.get("EGRET_GITD_PORT", "8081")),
        socket_path,
        os.environ.get("EGRET_GITD_HOST", "0.0.0.0"),
        mirror_root=os.environ.get("EGRET_GITD_MIRROR") or None,
        tls_ctx=tls_ctx,
    )

    def stop(signum, frame):
        raise SystemExit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    try:
        port_file = os.environ.get("EGRET_GITD_PORT_FILE")
        if port_file:
            tmp = port_file + ".tmp"
            with open(tmp, "w") as f:
                f.write(str(tcp.server_address[1]))
            os.replace(tmp, port_file)
        threading.Thread(target=unix.serve_forever, daemon=True).start()
        tcp.serve_forever()
    finally:
        app.close()
        tcp.server_close()
        unix.server_close()
        try:
            os.unlink(socket_path)
        except FileNotFoundError:
            pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
