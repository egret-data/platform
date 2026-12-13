"""dbt commands as subprocesses of the session server.

A command runs as `python -m dbt.cli.main ...` in its own process group so cancel and the
token-TTL deadline can stop it (an in-process run cannot be interrupted). argv is built by
`argv.build_argv` (allowlist) and the server adds the options the caller may never set. Log lines
are kept in memory with a monotonic `seq`; egret polls `GET /invocations/<id>?after=<seq>` and
keeps the durable copy, so a pod restart loses nothing egret already read.
"""
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
import uuid
from datetime import datetime, timezone

from . import profile
from .argv import build_argv
from .errors import ApiError
from .runner import ensure_overrides

MAX_LINES = 50000
MAX_LINE = 8192
# The kept log is bounded by total size too: 50000 lines of 8 KB would be ~400 MB of memory.
MAX_LOG_BYTES = 16 * 1024 * 1024
LINE_OVERHEAD = 64  # ts/level/dict overhead counted against the budget
KEEP = 50
RESULT_COMMANDS = {"build", "run", "test", "seed", "snapshot", "compile"}
# The commands dbt accepts `--defer` for.
DEFER_COMMANDS = {"build", "run", "test", "compile", "snapshot"}
LEVELS = {"debug": "debug", "info": "info", "warn": "warn", "warning": "warn", "error": "error",
          "test": "info"}
# Passed through to the child; nothing else (the session token is already removed at startup).
ENV_KEEP = ("PATH", "HOME", "LANG", "LC_ALL", "TMPDIR", "TZ", "PYTHONPATH", "PYTHONNOUSERSITE",
            "PYTHONDONTWRITEBYTECODE", "SSL_CERT_FILE", "REQUESTS_CA_BUNDLE", "NO_PROXY",
            "HTTP_PROXY", "HTTPS_PROXY", "no_proxy", "http_proxy", "https_proxy")


def defer_state_dir(workspace):
    """Where the staged manifest lives: beside the clone, never inside the repository."""
    return os.path.join(workspace, "defer-state")


def dbt_command():
    """The dbt entry point. `EGRET_DBT_COMMAND` (a JSON list) exists for the tests only."""
    over = os.environ.get("EGRET_DBT_COMMAND")
    return json.loads(over) if over else [sys.executable, "-m", "dbt.cli.main"]


def _now():
    return datetime.now(timezone.utc).isoformat()


def child_env(extra):
    env = {k: os.environ[k] for k in ENV_KEEP if k in os.environ}
    for k, v in os.environ.items():
        if k.startswith("DBT_") and k not in ("DBT_PROFILES_DIR", "DBT_PROJECT_DIR",
                                              "DBT_TARGET", "DBT_PROFILE"):
            env[k] = v
    env.update(extra)
    return env


# Two known-benign banners that bury real output in the log panel (#1011). Both are matched
# exactly: dbt's own event code Z050 (its "this dbt version is deprecated" note, which fires for
# every 1.10.x) and the trino client's INFO line about the optional keyring module (we use JWT
# auth, so no token is ever stored in a keyring). Every other line, including deprecation
# warnings about the user's project (D-codes, level warn) and every trino warning or error, is kept.
NOISE_CODES = {"Z050"}
NOISE_TEXT = re.compile(r"^INFO:trino\.auth:keyring module not found\b")


def is_noise(raw):
    raw = raw.rstrip("\r\n")
    if raw.startswith("{"):
        try:
            info = (json.loads(raw).get("info") or {})
        except ValueError:
            return False
        return info.get("code") in NOISE_CODES
    return bool(NOISE_TEXT.match(raw))


STOP_NOTE = "stopped: the engine token expired (dbt.engine_token_ttl_s)"


def is_stop_traceback(msg):
    """dbt's own report of the SIGINT the deadline sent: one event (MainStackTrace) that holds a
    whole traceback and ends in `KeyboardInterrupt`. Anything else, including a traceback that ends
    in another exception, is not it."""
    lines = msg.rstrip().splitlines()
    return (len(lines) > 1 and lines[0] == "Traceback (most recent call last):"
            and lines[-1] == "KeyboardInterrupt")


def parse_line(raw):
    """(level, message) of one `--log-format json` line; plain text becomes an info line."""
    raw = raw.rstrip("\r\n")
    if raw.startswith("{"):
        try:
            d = json.loads(raw)
            info = d.get("info") or {}
            msg = info.get("msg")
            if msg is not None:
                return LEVELS.get(str(info.get("level", "info")).lower(), "info"), str(msg)
        except ValueError:
            pass
    return "info", raw


def summarize(results):
    s = {"success": 0, "error": 0, "skipped": 0, "warn": 0, "pass": 0, "fail": 0}
    for r in results:
        st = r["status"]
        if st in ("error", "runtime error"):
            s["error"] += 1
        elif st in s:
            s[st] += 1
    return s


def read_results(project_dir, since, secret=None):
    path = os.path.join(project_dir, "target", "run_results.json")
    try:
        if os.stat(path).st_mtime < since - 1:
            return []  # left by an earlier run
        with open(path) as f:
            doc = json.load(f)
    except (OSError, ValueError):
        return []
    out = []
    for r in doc.get("results") or []:
        uid = r.get("unique_id") or ""
        parts = uid.split(".")
        adapter = r.get("adapter_response") or {}
        rows = adapter.get("rows_affected")
        out.append({
            "unique_id": uid,
            "name": parts[2] if len(parts) > 2 else uid,
            "resource_type": parts[0],
            "status": str(r.get("status", "")),
            "execution_time_s": float(r.get("execution_time") or 0),
            "message": profile.redact(r.get("message"), secret),
            "rows_affected": rows if isinstance(rows, int) and rows >= 0 else None,
            "compiled_sql": (r.get("compiled_code") or None)
            and profile.redact(r["compiled_code"], secret)[:20000],
        })
    return out


def _line_size(message):
    """What a line costs against MAX_LOG_BYTES: its UTF-8 bytes (not characters) plus overhead."""
    return len(message.encode("utf-8", "replace")) + LINE_OVERHEAD


class Invocation:
    def __init__(self, inv_id, command, argv, git_sha):
        self.id = inv_id
        self.command = command
        self.argv = argv
        self.git_sha = git_sha
        self.status = "running"
        self.exit_code = None
        self.error = None
        self.lines = []
        self.seq = 0
        self.dropped = 0
        self.log_bytes = 0
        self.noted_truncation = False
        self.results = None
        self.summary = None
        self.started = time.time()
        self.finished_at = None
        self.proc = None
        self.cancelled = False
        self.timed_out = False
        self.lock = threading.RLock()

    def _append(self, level, msg):
        self.seq += 1
        line = {"seq": self.seq, "ts": _now(), "level": level, "message": msg[:MAX_LINE]}
        self.lines.append(line)
        self.log_bytes += _line_size(line["message"])

    def add(self, level, msg):
        with self.lock:
            size = _line_size(msg[:MAX_LINE])
            full = len(self.lines) >= MAX_LINES or self.log_bytes + size > MAX_LOG_BYTES
            if full:
                self.dropped += 1
                if level == "debug":
                    return
                if not self.noted_truncation:
                    # Said once, in the log itself, so the reader knows the start is gone.
                    self.noted_truncation = True
                    self._append("warn", "log truncated: older lines were dropped "
                                 "(the session keeps the last 16 MB of output)")
            self._append(level, msg)
            while self.lines and (len(self.lines) > MAX_LINES or self.log_bytes > MAX_LOG_BYTES):
                gone = self.lines.pop(0)
                self.log_bytes -= _line_size(gone["message"])

    def snapshot(self, after):
        with self.lock:
            return {
                "id": self.id, "command": self.command, "argv": self.argv,
                "git_sha": self.git_sha, "status": self.status, "exit_code": self.exit_code,
                "error": self.error, "finished_at": self.finished_at,
                "lines": [l for l in self.lines if l["seq"] > after],
                "last_seq": self.seq, "results": self.results, "summary": self.summary,
            }


class Invocations:
    def __init__(self, gate, workspace, repo_dir, git_sha):
        self.gate = gate
        self.workspace = workspace
        self.repo_dir = repo_dir
        self.git_sha = git_sha  # callable -> str|None
        self.items = {}
        self.order = []
        self.lock = threading.Lock()

    def start(self, project_dir, body):
        inv_id = body.get("id")
        try:
            inv_id = str(uuid.UUID(str(inv_id)))
        except ValueError:
            raise ApiError(400, "invalid_input", "id must be a uuid")
        command = body.get("command")
        argv = build_argv(command, body.get("select"), body.get("flags"))
        eng = profile.parse_engine(body.get("engine"))
        deadline = body.get("deadline_s")
        if isinstance(deadline, bool) or not isinstance(deadline, (int, float)) \
                or not 1 <= deadline <= 4 * 3600 + 600:
            raise ApiError(400, "invalid_input", "deadline_s is required")
        threads = 4
        defer_args = []
        if body.get("defer") is True and command in DEFER_COMMANDS:
            # egret staged the environment's manifest (PUT /defer-state); without it nothing
            # runs: dbt would rebuild everything instead of deferring.
            state = defer_state_dir(self.workspace)
            if not os.path.isfile(os.path.join(state, "manifest.json")):
                raise ApiError(409, "no_deferral_state", "the session has no deferral state staged")
            defer_args = ["--defer", "--state", state]
        self.gate.acquire()
        try:
            with self.lock:
                if inv_id in self.items:
                    raise ApiError(409, "conflict", "invocation id already used")
            ensure_overrides(project_dir, self.repo_dir)
            pd = profile.ProfileDir(self.workspace, eng, threads)
            inv = Invocation(inv_id, command, argv, self.git_sha())
            full = dbt_command() + [
                "--no-use-colors", "--log-format", "json",
            ] + argv + defer_args + [
                "--project-dir", project_dir, "--profiles-dir", pd.path,
                "--profile", profile.PROFILE_NAME, "--target", profile.TARGET,
            ]
            try:
                inv.proc = subprocess.Popen(
                    full, cwd=project_dir, env=child_env(pd.env), stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True,
                )
            except OSError as e:
                pd.close()
                raise ApiError(500, "internal", f"cannot start dbt: {e.strerror}")
        except BaseException:
            self.gate.release()
            raise
        with self.lock:
            self.items[inv_id] = inv
            self.order.append(inv_id)
            while len(self.order) > KEEP:
                old = self.order.pop(0)
                if self.items[old].status != "running":
                    self.items.pop(old, None)
                else:
                    self.order.insert(0, old)
                    break
        threading.Thread(target=self._pump, args=(inv, pd, project_dir, eng["token"]),
                         daemon=True).start()
        timer = threading.Timer(float(deadline), self._deadline, args=(inv,))
        timer.daemon = True
        timer.start()
        return inv.snapshot(0)

    def _pump(self, inv, pd, project_dir, token):
        stop_noted = False
        try:
            for raw in inv.proc.stdout:
                text = raw.decode("utf-8", "replace")
                if is_noise(text):
                    continue
                level, msg = parse_line(text)
                if inv.timed_out and is_stop_traceback(msg):
                    # The reason is the run's `error`; the log says it once instead of showing
                    # the user a Python traceback of the stop we sent.
                    if not stop_noted:
                        stop_noted = True
                        inv.add("warn", STOP_NOTE)
                    continue
                inv.add(level, profile.redact(msg, token))
            rc = inv.proc.wait()
            with inv.lock:
                inv.exit_code = rc
            results = []
            if inv.command in RESULT_COMMANDS:
                results = read_results(project_dir, inv.started, token)
            with inv.lock:
                inv.results = results
                inv.summary = summarize(results) if results else None
                if inv.cancelled:
                    inv.status = "cancelled"
                elif inv.timed_out:
                    inv.status, inv.error = "error", STOP_NOTE
                elif rc == 0:
                    inv.status = "success"
                else:
                    inv.status, inv.error = "error", f"dbt exited with code {rc}"
                inv.finished_at = _now()
        except Exception as e:  # never leave an invocation `running` forever
            with inv.lock:
                inv.status, inv.error = "error", f"session server error: {type(e).__name__}"
                inv.finished_at = _now()
        finally:
            pd.close()
            self.gate.release()

    def _signal(self, inv, sig):
        try:
            os.killpg(inv.proc.pid, sig)
        except (ProcessLookupError, PermissionError):
            pass

    def _stop(self, inv):
        """SIGINT lets dbt cancel its running queries; escalate if it does not exit."""
        self._signal(inv, signal.SIGINT)

        def escalate():
            for sig, wait in ((signal.SIGTERM, 10), (signal.SIGKILL, 10)):
                for _ in range(wait * 10):
                    if inv.proc.poll() is not None:
                        return
                    time.sleep(0.1)
                self._signal(inv, sig)

        threading.Thread(target=escalate, daemon=True).start()

    def _deadline(self, inv):
        with inv.lock:
            if inv.status != "running":
                return
            inv.timed_out = True
        self._stop(inv)

    def get(self, inv_id, after=0):
        with self.lock:
            inv = self.items.get(inv_id)
        if inv is None:
            raise ApiError(404, "not_found", "no such invocation")
        return inv.snapshot(after)

    def cancel(self, inv_id):
        with self.lock:
            inv = self.items.get(inv_id)
        if inv is None:
            raise ApiError(404, "not_found", "no such invocation")
        with inv.lock:
            if inv.status != "running":
                return inv.snapshot(0)
            inv.cancelled = True
        self._stop(inv)
        for _ in range(150):  # answer with the final state once dbt has stopped
            if inv.snapshot(0)["status"] != "running":
                break
            time.sleep(0.1)
        return inv.snapshot(0)

    def running(self):
        with self.lock:
            return [i for i in self.items.values() if i.status == "running"]

    def stop_all(self):
        for i in self.running():
            self.cancel(i.id)
