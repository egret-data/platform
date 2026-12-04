"""SQL lint and format for the editor (spec P2): sqlfluff and sqlfmt, run as child processes.

* The text arrives on stdin and the result is read from stdout: nothing is written to disk, so
  the read-only root FS and the project tree stay untouched.
* Templater: always `jinja`, never the `dbt` templater. The dbt templater compiles the whole
  project through a live warehouse connection and writes under `target/`; lint must work with
  no engine token and must not write into the working copy. The jinja templater's built-in dbt
  stubs (`ref`, `source`, `config`, `var`, `is_incremental`) are enough to lint model SQL.
* Config: a `.sqlfluff` (or `pyproject.toml` `[tool.sqlfmt]`) in the project wins; otherwise the
  egret defaults in `/home/egret/.sqlfluff` (dialect trino) apply. The child's cwd is the
  project dir so both are found the usual way.
* Bounds: input up to MAX_BYTES, one child at a time per kind (two in total), TIMEOUT_S each; a
  child that overruns is killed with its process group.
"""
import json
import os
import signal
import subprocess
import sys
import threading

from . import fsops
from .errors import ApiError

MAX_BYTES = 1024 * 1024
TIMEOUT_S = float(os.environ.get("EGRET_DBT_LINT_TIMEOUT", "30"))
# Overridable so the tests can stand in for the real tools.
SQLFLUFF = os.environ.get("EGRET_DBT_SQLFLUFF", "").split() or [sys.executable, "-m", "sqlfluff"]
SQLFMT = os.environ.get("EGRET_DBT_SQLFMT", "").split() or [sys.executable, "-m", "sqlfmt"]

_slots = threading.BoundedSemaphore(2)


def _text(root, body, what):
    """(absolute path, text) of the request: unsaved `sql` when given, else the saved file."""
    path = body.get("path")
    if not isinstance(path, str) or not path:
        raise ApiError(400, "invalid_input", "path is required")
    rel, full = root.resolve(path, must_exist=False)
    if not rel.lower().endswith(".sql"):
        raise ApiError(400, "invalid_path", f"only .sql files can be {what}")
    sql = body.get("sql")
    if sql is None:
        if not os.path.isfile(full):
            raise ApiError(404, "not_found", "no such path")
        if os.path.getsize(full) > MAX_BYTES:
            raise ApiError(413, "file_too_large", "the file is too large")
        with open(full, "rb") as f:
            raw = f.read(MAX_BYTES + 1)
        try:
            sql = raw.decode("utf-8")
        except UnicodeDecodeError:
            raise ApiError(400, "invalid_input", "the file is not UTF-8 text")
    elif not isinstance(sql, str):
        raise ApiError(400, "invalid_input", "sql must be a string")
    if len(sql.encode("utf-8")) > MAX_BYTES:
        raise ApiError(413, "file_too_large", "sql is too large")
    return full, sql


def _run(argv, cwd, stdin):
    """Run a child with a clean environment, a deadline and no way to outlive it."""
    env = {
        "PATH": os.environ.get("PATH", ""),
        "HOME": os.environ.get("HOME", ""),
        "LANG": "C.UTF-8",
        "PYTHONDONTWRITEBYTECODE": "1",
        "PYTHONNOUSERSITE": "1",
    }
    if not _slots.acquire(timeout=TIMEOUT_S):
        raise ApiError(409, "session_busy", "too many lint or format runs at once")
    try:
        p = subprocess.Popen(
            argv, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, start_new_session=True,
        )
        try:
            out, err = p.communicate(stdin.encode("utf-8"), timeout=TIMEOUT_S)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except OSError:
                pass
            p.communicate()
            raise ApiError(400, "lint_failed", f"timed out after {TIMEOUT_S:g} s")
        except BaseException:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except OSError:
                pass
            raise
        return p.returncode, out.decode("utf-8", "replace"), err.decode("utf-8", "replace")
    except OSError as e:
        raise ApiError(500, "internal", f"cannot start the tool: {e.strerror}")
    finally:
        _slots.release()


def _violations(out):
    try:
        files = json.loads(out)
    except ValueError:
        return None
    if not isinstance(files, list):
        return None
    found = []
    for f in files:
        for v in f.get("violations", []):
            d = {
                "rule": str(v.get("code") or "?"),
                "message": str(v.get("description") or ""),
                "line": int(v.get("start_line_no") or 1),
                "column": int(v.get("start_line_pos") or 1),
            }
            if v.get("end_line_no"):
                d["end_line"] = int(v["end_line_no"])
            if v.get("end_line_pos"):
                d["end_column"] = int(v["end_line_pos"])
            found.append(d)
    return found


def lint(root, project_dir, body):
    full, sql = _text(root, body, "linted")
    fix = body.get("fix")
    if fix is not None and not isinstance(fix, bool):
        raise ApiError(400, "invalid_input", "fix must be true or false")
    common = ["--templater", "jinja", "--stdin-filename", full]
    code, out, err = _run(
        SQLFLUFF + ["lint", "--format", "json", *common, "-"], project_dir, sql)
    found = _violations(out) if code in (0, 1) else None
    if found is None:
        raise ApiError(400, "lint_failed", (err.strip() or out.strip() or "sqlfluff failed")[:500])
    res = {"diagnostics": found, "fixed_sql": None}
    if fix:
        code, out, err = _run(SQLFLUFF + ["fix", *common, "-"], project_dir, sql)
        # `fix` exits 1 when something could not be fixed; the text on stdout is still the best
        # effort. Anything else is a failure of the tool itself.
        if code not in (0, 1) or (not out and sql.strip()):
            raise ApiError(400, "lint_failed", (err.strip() or "sqlfluff fix failed")[:500])
        res["fixed_sql"] = out
    return res


def format_sql(root, project_dir, body):
    _, sql = _text(root, body, "formatted")
    code, out, err = _run(SQLFMT + ["-"], project_dir, sql)
    if code != 0:
        raise ApiError(400, "format_failed", (err.strip() or "sqlfmt failed")[:500])
    return {"formatted": out, "unchanged": out == sql}
