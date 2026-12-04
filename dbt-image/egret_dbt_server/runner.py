"""dbt execution inside the session pod.

* `preview` / `compile` run in-process (`dbtRunner`): the Python process, its imports and the
  adapter stay loaded, so an action costs about 1.5 s instead of the ~5 s of a CLI start (P0 11.3).
  They are bounded by the egret-side call timeout only: a hung warehouse query cannot be killed
  from inside the process, so a hung preview keeps the pod busy until it returns.
* Commands (`build`, `run`, ...) run as a subprocess in their own process group (see
  `invocations.py`), so cancel and the token-TTL deadline can really stop them.

One thing runs at a time per session (`Gate`): the dbt manifest, `target/` and the adapter are not
re-entrant, and a user has one session. A second request answers 409 `session_busy`.
"""
import datetime
import decimal
import os
import re
import shutil
import threading
import time

from . import profile
from .errors import ApiError

OVERRIDES_SRC = os.environ.get("EGRET_DBT_OVERRIDES", "/opt/egret-dbt/packages/egret_overrides")
MAX_SQL = 1024 * 1024
DEFAULT_LIMIT = 500
MAX_LIMIT = 10000
_PATH_RE = re.compile(r"^[A-Za-z0-9_./\-]{1,500}$")


def dbt_version():
    try:
        from importlib.metadata import version

        return version("dbt-core")
    except Exception:
        return None


def ensure_overrides(project_dir, repo_dir):
    """Install the egret-owned override package under <project>/dbt_packages and keep it out
    of `git status`. Idempotent; `dbt deps` wipes the directory, so call before each run."""
    if not os.path.isdir(OVERRIDES_SRC):
        return False
    pk = os.path.join(project_dir, "dbt_packages")
    if os.path.islink(pk):  # a committed link must not redirect the copy
        os.unlink(pk)
    dest = os.path.join(pk, "egret_overrides")
    if os.path.islink(dest):
        os.unlink(dest)
    elif os.path.isdir(dest):
        shutil.rmtree(dest)
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    shutil.copytree(OVERRIDES_SRC, dest)
    exclude = os.path.join(repo_dir, ".git", "info", "exclude")
    try:
        rel = os.path.relpath(dest, repo_dir) + "/"
        cur = ""
        if os.path.exists(exclude):
            with open(exclude) as f:
                cur = f.read()
        if rel not in cur.split("\n"):
            os.makedirs(os.path.dirname(exclude), exist_ok=True)
            with open(exclude, "a") as f:
                f.write(("" if cur.endswith("\n") or not cur else "\n") + rel + "\n")
    except OSError:
        pass
    return True


class Gate:
    """Non-blocking mutual exclusion: one dbt action at a time."""

    def __init__(self):
        self._lock = threading.Lock()

    def acquire(self):
        if not self._lock.acquire(blocking=False):
            raise ApiError(409, "session_busy", "another dbt command is running in this session")

    def release(self):
        self._lock.release()


def _clean_sql(sql):
    if not isinstance(sql, str) or not sql.strip():
        raise ApiError(400, "invalid_input", "sql is empty")
    if len(sql) > MAX_SQL:
        raise ApiError(413, "file_too_large", "sql is too large")
    s = sql.strip()
    while s.endswith(";"):
        s = s[:-1].rstrip()
    # A leading newline keeps the text from ever reading as an option to the dbt parser.
    return "\n" + s


def _clean_path(path):
    if not isinstance(path, str) or not _PATH_RE.fullmatch(path) or path.startswith(("-", "/")) \
            or ".." in path.split("/"):
        raise ApiError(400, "invalid_path", "invalid path")
    return path


def _cell(v):
    if v is None or isinstance(v, (bool, int, float, str)):
        return v
    if isinstance(v, decimal.Decimal):
        return int(v) if v == v.to_integral_value() and "E" not in str(v).upper() else float(v)
    if isinstance(v, (datetime.datetime, datetime.date, datetime.time)):
        return v.isoformat()
    return str(v)


def _type_name(t):
    n = type(t).__name__.lower()
    return {"text": "varchar", "number": "number", "boolean": "boolean", "date": "date",
            "datetime": "timestamp", "timedelta": "interval"}.get(n, "varchar")


def _hint(msg):
    low = msg.lower()
    if "does not exist" in low or "not found" in low or "cannot be resolved" in low:
        return (msg + "\nHint: upstream models must be built in your personal schema "
                "(run `dbt build` on them first); `--defer` arrives with the production phase.")
    return msg


class Runner:
    def __init__(self, gate=None):
        self.gate = gate or Gate()

    def _invoke(self, args, project_dir, repo_dir, pd):
        from dbt.cli.main import dbtRunner

        ensure_overrides(project_dir, repo_dir)
        full = list(args) + [
            "--project-dir", project_dir, "--profiles-dir", pd.path,
            "--profile", profile.PROFILE_NAME, "--target", profile.TARGET, "--no-use-colors",
        ]
        old = {k: os.environ.get(k) for k in pd.env}
        os.environ.update(pd.env)
        try:
            return dbtRunner().invoke(full)
        finally:
            for k, v in old.items():
                if v is None:
                    os.environ.pop(k, None)
                else:
                    os.environ[k] = v

    @staticmethod
    def _fail(res, what, secret):
        exc = res.exception
        msg = str(exc) if exc else f"dbt {what} failed"
        # An adapter error can echo the connection settings: never the token.
        raise ApiError(400, f"{what}_failed", _hint(profile.redact(msg, secret)[:4000]))

    def compile(self, project_dir, repo_dir, workspace, body):
        sql, path = body.get("sql"), body.get("path")
        if (sql is None) == (path is None):
            raise ApiError(400, "invalid_input", "exactly one of sql or path is required")
        eng = profile.parse_engine(body.get("engine"))
        args = ["compile"]
        if sql is not None:
            args += ["--inline", _clean_sql(sql)]
        else:
            args += ["--select", "path:" + _clean_path(path)]
        self.gate.acquire()
        try:
            with profile.ProfileDir(workspace, eng) as pd:
                res = self._invoke(args, project_dir, repo_dir, pd)
        finally:
            self.gate.release()
        if not res.success:
            self._fail(res, "compile", eng["token"])
        return {"compiled_sql": profile.redact(_compiled(res), eng["token"])}

    def preview(self, project_dir, repo_dir, workspace, body):
        sql, path, sel = body.get("sql"), body.get("path"), body.get("selection")
        if (sql is None) == (path is None):
            raise ApiError(400, "invalid_input", "exactly one of sql or path is required")
        if sel is not None and sql is None:
            raise ApiError(400, "invalid_input", "selection needs sql")
        limit = body.get("limit")
        if limit is None:
            limit = DEFAULT_LIMIT
        if isinstance(limit, bool) or not isinstance(limit, int) or not 1 <= limit <= MAX_LIMIT:
            raise ApiError(400, "invalid_input", f"limit must be from 1 to {MAX_LIMIT}")
        eng = profile.parse_engine(body.get("engine"))
        # One extra row tells a result that fits from one that was cut.
        show = ["show", "--limit", str(limit + 1)]
        if sql is not None:
            run_sql = sel if sel is not None else sql
            show += ["--inline", _clean_sql(run_sql)]
        else:
            show += ["--select", "path:" + _clean_path(path)]
        t0 = time.monotonic()
        self.gate.acquire()
        try:
            with profile.ProfileDir(workspace, eng) as pd:
                if sel is not None:
                    # The whole text still has to compile, even if only a part runs.
                    full = self._invoke(["compile", "--inline", _clean_sql(sql)],
                                        project_dir, repo_dir, pd)
                    if not full.success:
                        self._fail(full, "compile", eng["token"])
                res = self._invoke(show, project_dir, repo_dir, pd)
        finally:
            self.gate.release()
        if not res.success:
            self._fail(res, "preview", eng["token"])
        r = _first(res)
        table = getattr(r, "agate_table", None)
        if table is None:
            raise ApiError(500, "internal", "dbt returned no rows")
        names = list(table.column_names)
        cols = [{"name": n, "type": _type_name(t)} for n, t in zip(names, table.column_types)]
        rows = [[_cell(c) for c in row] for row in table.rows]
        truncated = len(rows) > limit
        rows = rows[:limit]
        return profile.redact_deep({
            "columns": cols, "rows": rows, "row_count": len(rows), "truncated": truncated,
            "compiled_sql": _compiled(res), "elapsed_ms": int((time.monotonic() - t0) * 1000),
        }, eng["token"])


def _first(res):
    results = getattr(res.result, "results", None) or []
    if not results:
        raise ApiError(400, "invalid_input", "the selection matched no model")
    return results[0]


def _compiled(res):
    node = getattr(_first(res), "node", None)
    code = getattr(node, "compiled_code", None) or getattr(node, "raw_code", None)
    return code or ""
