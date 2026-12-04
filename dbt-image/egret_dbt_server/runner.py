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


OVERRIDE_FILE = "egret_overrides.sql"  # also hidden from the file tree (fsops.HIDDEN)
_USER_OVERRIDES = re.compile(r"macro\s+trino__list_relations_without_caching\s*\(")


def _macro_paths(project_dir):
    """The project's `macro-paths` (default `macros`), only the safe relative ones."""
    paths = []
    try:
        with open(os.path.join(project_dir, "dbt_project.yml"), encoding="utf-8") as f:
            text = f.read()
        m = re.search(r"^macro-paths\s*:\s*\[([^\]]*)\]", text, re.M)
        if m:
            paths = [x.strip().strip("'\"") for x in m.group(1).split(",")]
        else:
            m = re.search(r"^macro-paths\s*:\s*\n((?:[ \t]+-[^\n]*\n?)+)", text, re.M)
            if m:
                paths = [ln.split("-", 1)[1].strip().strip("'\"") for ln in m.group(1).splitlines()
                         if "-" in ln]
    except OSError:
        pass
    safe = [p for p in paths if p and not os.path.isabs(p) and ".." not in p.split("/")]
    return safe or ["macros"]


def ensure_overrides(project_dir, repo_dir):
    """Make the egret override of `trino__list_relations_without_caching` take effect.

    dbt resolves an adapter macro through `adapter.dispatch`, and only the root project's macros
    (and the adapter's own) are searched unless the root `dbt_project.yml` carries a `dispatch:`
    entry. The user's project has none and we must not edit it, so the macro is copied into the
    first `macro-paths` directory of the root project at run time and kept out of `git status`
    (`.git/info/exclude`). A root-project macro of the same name written by the user wins: then
    nothing is copied. Idempotent; call before each dbt run."""
    if not os.path.isdir(OVERRIDES_SRC):
        return False
    src = os.path.join(OVERRIDES_SRC, "macros", "trino_list_relations.sql")
    if not os.path.isfile(src):
        return False
    _drop_legacy_package(project_dir)
    paths = _macro_paths(project_dir)
    real_proj = os.path.realpath(project_dir)
    for rel in paths:  # a user's own override of this macro takes precedence
        base = os.path.join(project_dir, rel)
        for dirpath, _dirs, files in os.walk(base):
            for fn in files:
                if fn.endswith(".sql") and fn != OVERRIDE_FILE:
                    try:
                        with open(os.path.join(dirpath, fn), encoding="utf-8") as f:
                            if _USER_OVERRIDES.search(f.read()):
                                return False
                    except (OSError, UnicodeDecodeError):
                        pass
    mdir = os.path.join(project_dir, paths[0])
    if os.path.islink(mdir) or not os.path.realpath(mdir).startswith(real_proj + os.sep):
        return False  # a committed link must not redirect the write outside the project
    os.makedirs(mdir, exist_ok=True)
    dest = os.path.join(mdir, OVERRIDE_FILE)
    if os.path.islink(dest) or os.path.isdir(dest):
        if os.path.isdir(dest) and not os.path.islink(dest):
            shutil.rmtree(dest)
        else:
            os.unlink(dest)
    shutil.copyfile(src, dest)
    _exclude(repo_dir, os.path.relpath(dest, repo_dir))
    return True


def _drop_legacy_package(project_dir):
    """Earlier sessions copied the macros to dbt_packages/egret_overrides, which dbt never used."""
    dest = os.path.join(project_dir, "dbt_packages", "egret_overrides")
    if os.path.isdir(dest) and not os.path.islink(dest):
        shutil.rmtree(dest, ignore_errors=True)


def _exclude(repo_dir, rel):
    exclude = os.path.join(repo_dir, ".git", "info", "exclude")
    try:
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
