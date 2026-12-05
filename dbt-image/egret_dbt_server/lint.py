"""SQL lint and format for the editor (spec P2): sqlfluff and sqlfmt, run as child processes.

* The text arrives on stdin and the result is read from stdout: nothing is written to disk, so
  the read-only root FS and the project tree stay untouched.
* Templater: always `jinja`, never the `dbt` templater. The dbt templater compiles the whole
  project through a live warehouse connection and writes under `target/`; lint must work with
  no engine token and must not write into the working copy. The jinja templater's built-in dbt
  stubs (`ref`, `source`, `config`, `var`, `is_incremental`) are enough to lint model SQL.
* Config: a `.sqlfluff` (or `pyproject.toml` `[tool.sqlfmt]`) in the project wins; otherwise the
  egret defaults apply (dialect trino). They live in `lint_home/.sqlfluff` next to this file and
  the child's HOME points there, so the default does not depend on the launcher's HOME (the
  subprocess launcher runs with the developer's own). Passing `--dialect` instead would beat the
  project's own `.sqlfluff`. The child's cwd is the project dir so the project config is found
  the usual way.
* Bounds: input up to MAX_BYTES; at most two children at all, whatever their kind (one shared
  semaphore); a request waits up to SLOT_WAIT_S for a free slot, then gets 409 `session_busy`;
  each child gets TIMEOUT_S and is killed with its process group when it overruns.
* Errors: a tool's stderr is never passed on as is (it may be a traceback with paths of the
  image); `_reason` keeps the exception line (or the last non-frame line), without absolute paths.
"""
import configparser
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import threading

from . import fsops
from .errors import ApiError

MAX_BYTES = 1024 * 1024
TIMEOUT_S = float(os.environ.get("EGRET_DBT_LINT_TIMEOUT", "30"))
# Overridable so the tests can stand in for the real tools.
SQLFLUFF = os.environ.get("EGRET_DBT_SQLFLUFF", "").split() or [sys.executable, "-m", "sqlfluff"]
SQLFMT = os.environ.get("EGRET_DBT_SQLFMT", "").split() or [sys.executable, "-m", "sqlfmt"]

# Defaults for the child: HOME holds the egret `.sqlfluff` (see the docstring).
LINT_HOME = os.path.join(os.path.dirname(os.path.abspath(__file__)), "lint_home")
SLOT_WAIT_S = float(os.environ.get("EGRET_DBT_LINT_WAIT", "5"))
_slots = threading.BoundedSemaphore(2)
_PATH_RE = re.compile(r"(?:[A-Za-z]:)?(?:/[^\s'\":,()]+)+")


_EXC_RE = re.compile(r"^[A-Za-z_][\w.]*(?:Error|Exception)\b")
_AT_LINE_RE = re.compile(r"^(?:at )?line \d+\b")


def _reason(err, fallback):
    """One safe line out of a tool's stderr, at most 300 characters.

    A Python tool ends a traceback with the exception line, sometimes followed by a position
    (`  line 1`): that line (plus the position) is the reason. Without an exception line the last
    line that is not a traceback frame is. Every absolute path is cut to its file name."""
    lines = [ln.strip() for ln in (err or "").splitlines() if ln.strip()]
    line = None
    for i in range(len(lines) - 1, -1, -1):
        if _EXC_RE.match(lines[i]):
            line = lines[i]
            if i + 1 < len(lines) and _AT_LINE_RE.match(lines[i + 1]):
                line += f" ({lines[i + 1]})"
            break
    if line is None:
        keep = [ln for ln in lines if not ln.startswith(("Traceback", "File \"", "^"))]
        line = keep[-1] if keep else fallback
    line = _PATH_RE.sub(lambda m: m.group(0).rsplit("/", 1)[-1] or "?", line)
    return line[:300] or fallback


def _check_config(project_dir):
    """A project `.sqlfluff` that is not valid ini is named up front, in one plain line.

    sqlfluff reports it as a traceback from deep inside its config loader, which says nothing
    about which file is wrong."""
    path = os.path.join(project_dir, ".sqlfluff")
    if not os.path.isfile(path) or os.path.islink(path):
        return
    why = None
    try:
        with open(path, "rb") as f:
            raw = f.read(MAX_BYTES + 1)
        if len(raw) > MAX_BYTES:
            why = "the file is too large"
        else:
            # Exactly how sqlfluff 4.6.0 loads it (core/config/ini.py): `=` is the only
            # delimiter, keys keep their case, no interpolation. A UTF-8 BOM is accepted.
            cp = configparser.ConfigParser(delimiters="=", interpolation=None)
            cp.optionxform = lambda option: option
            cp.read_string(raw.decode("utf-8-sig"))
    except UnicodeDecodeError:
        why = "the file is not UTF-8 text"
    except configparser.MissingSectionHeaderError as e:
        why = f"no section header (line {e.lineno})"
    except configparser.ParsingError as e:
        why = f"syntax error at line {e.errors[0][0]}" if e.errors else "syntax error"
    except configparser.DuplicateSectionError as e:
        why = f"duplicate section [{e.section}]" + (f" (line {e.lineno})" if e.lineno else "")
    except configparser.DuplicateOptionError as e:
        why = f"duplicate option {e.option} in [{e.section}]" + (
            f" (line {e.lineno})" if e.lineno else "")
    except configparser.Error:
        why = "cannot be read"
    except OSError:
        return
    if why:
        raise ApiError(400, "lint_failed", f"invalid .sqlfluff: {why}")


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
        "HOME": LINT_HOME,
        # sqlfmt keeps a cache under ~/.cache; HOME is read-only in the image, so send it to /tmp.
        "XDG_CACHE_HOME": tempfile.gettempdir(),
        "LANG": "C.UTF-8",
        "PYTHONDONTWRITEBYTECODE": "1",
        "PYTHONNOUSERSITE": "1",
    }
    if not _slots.acquire(timeout=SLOT_WAIT_S):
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
    _check_config(project_dir)
    common = ["--templater", "jinja", "--stdin-filename", full]
    code, out, err = _run(
        SQLFLUFF + ["lint", "--format", "json", *common, "-"], project_dir, sql)
    found = _violations(out) if code in (0, 1) else None
    if found is None:
        text = err or out
        why = _reason(text, "sqlfluff failed")
        if "Unknown dialect" in text:
            why = "invalid .sqlfluff: unknown dialect"
        elif ".sqlfluff" in text or "Error loading config" in text:
            why = f"invalid .sqlfluff: {why}"
        raise ApiError(400, "lint_failed", why)
    res = {"diagnostics": found, "fixed_sql": None}
    if fix:
        code, out, err = _run(SQLFLUFF + ["fix", *common, "-"], project_dir, sql)
        # `fix` exits 1 when something could not be fixed; the text on stdout is still the best
        # effort. Anything else is a failure of the tool itself.
        if code not in (0, 1) or (not out and sql.strip()):
            raise ApiError(400, "lint_failed", _reason(err, "sqlfluff fix failed"))
        res["fixed_sql"] = out
    return res


def format_sql(root, project_dir, body):
    _, sql = _text(root, body, "formatted")
    code, out, err = _run(SQLFMT + ["-"], project_dir, sql)
    if code != 0:
        raise ApiError(400, "format_failed", _reason(err, "sqlfmt failed"))
    return {"formatted": out, "unchanged": out == sql}
