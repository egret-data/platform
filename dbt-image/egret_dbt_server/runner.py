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
import logging
import os
import re
import shutil
import threading
import time

from . import manifest, profile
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


OVERRIDE_FILE = "egret_overrides.sql"
# First line of the file egret installs. A file of that name without it belongs to the user.
MARKER = "{# egret-managed: runtime override, regenerated before each dbt run; do not edit #}"
_USER_OVERRIDES = re.compile(r"macro\s+trino__list_relations_without_caching\s*\(")
log = logging.getLogger("egret_dbt")


def _macro_paths(project_dir):
    """The project's `macro-paths` and why some were dropped: `(paths, notes)`.

    Supported: absent (-> `macros`), a YAML list (block or flow, quotes and comments fine) of
    relative in-project paths, or a single string. Anything else (a Jinja `{{ ... }}` entry, an
    absolute or `..` path, a non-string, an unparsable file) is dropped with a note; if nothing
    usable is left the default `macros` is used."""
    notes = []
    try:
        with open(os.path.join(project_dir, "dbt_project.yml"), encoding="utf-8") as f:
            text = f.read()
    except (OSError, UnicodeDecodeError):
        return ["macros"], ["dbt_project.yml is unreadable"]
    try:
        import yaml  # a dependency of dbt-core

        doc = yaml.safe_load(text)
    except Exception:  # YAML error (e.g. an unquoted `{{ env_var() }}`), or PyYAML missing
        return ["macros"], ["dbt_project.yml is not plain YAML (Jinja?); assuming macro-paths: [macros]"]
    raw = doc.get("macro-paths") if isinstance(doc, dict) else None
    if raw is None:
        return ["macros"], notes
    if isinstance(raw, str):
        raw = [raw]
    if not isinstance(raw, list):
        return ["macros"], ["macro-paths is neither a list nor a string"]
    paths = []
    for p in raw:
        if not isinstance(p, str) or not p.strip():
            notes.append("ignored a non-string macro-paths entry")
        elif "{{" in p or "{%" in p:
            notes.append("ignored macro-paths entry %r: it uses Jinja" % p)
        elif os.path.isabs(p) or ".." in p.replace("\\", "/").split("/") or re.search(r"[\x00-\x1f]", p):
            notes.append("ignored macro-paths entry %r: not a relative path inside the project" % p)
        else:
            paths.append(os.path.normpath(p))
    if not paths:
        notes.append("no usable macro-paths entry; assuming macros")
    return paths or ["macros"], notes


def managed_path(project_dir):
    """Where egret installs its override for this project (the first macro path)."""
    return os.path.join(project_dir, _macro_paths(project_dir)[0][0], OVERRIDE_FILE)


def is_managed(path):
    """True when `path` is a file egret installed (it starts with MARKER)."""
    try:
        with open(path, encoding="utf-8") as f:
            return f.readline().strip() == MARKER
    except (OSError, UnicodeDecodeError):
        return False


def ensure_overrides(project_dir, repo_dir):
    """Make the egret override of `trino__list_relations_without_caching` take effect.

    dbt resolves an adapter macro through `adapter.dispatch`, and only the root project's macros
    (and the adapter's own) are searched unless the root `dbt_project.yml` carries a `dispatch:`
    entry. The user's project has none and we must not edit it, so the macro is copied into the
    first `macro-paths` directory of the root project at run time and kept out of `git status`
    (`.git/info/exclude`). Nothing is copied (and the reason is logged) when the user already
    defines that macro, when a file of the same name is not ours (no MARKER) or when the target
    directory is unsafe. Idempotent; call before each dbt run. Returns whether it is installed."""
    if not os.path.isdir(OVERRIDES_SRC):
        return False
    src = os.path.join(OVERRIDES_SRC, "macros", "trino_list_relations.sql")
    if not os.path.isfile(src):
        return False
    _drop_legacy_package(project_dir)
    paths, notes = _macro_paths(project_dir)
    for n in notes:
        log.warning("dbt overrides: %s", n)
    real_proj = os.path.realpath(project_dir)
    mdir = os.path.join(project_dir, paths[0])
    dest = os.path.join(mdir, OVERRIDE_FILE)
    for rel in paths:  # a user's own override of this macro takes precedence
        for dirpath, _dirs, files in os.walk(os.path.join(project_dir, rel)):
            for fn in files:
                full = os.path.join(dirpath, fn)
                if not fn.endswith(".sql") or (full == dest and is_managed(full)):
                    continue
                try:
                    with open(full, encoding="utf-8") as f:
                        if _USER_OVERRIDES.search(f.read()):
                            log.warning("dbt overrides: %s defines the macro itself; egret's is not installed",
                                        os.path.relpath(full, project_dir))
                            return False
                except (OSError, UnicodeDecodeError):
                    pass
    if os.path.islink(mdir) or not os.path.realpath(mdir).startswith(real_proj + os.sep):
        log.warning("dbt overrides: %s is a link or leaves the project; override not installed", paths[0])
        return False  # a committed link must not redirect the write outside the project
    os.makedirs(mdir, exist_ok=True)
    if os.path.islink(dest) or os.path.isdir(dest):
        log.warning("dbt overrides: %s is a link or directory; override not installed",
                    os.path.relpath(dest, project_dir))
        return False
    if os.path.exists(dest) and not is_managed(dest):
        log.warning("dbt overrides: %s is your own file (no egret marker); override not installed, "
                    "rename it to get the egret list-relations fix", os.path.relpath(dest, project_dir))
        return False
    with open(src, encoding="utf-8") as f:
        body = f.read()
    with open(dest, "w", encoding="utf-8") as f:
        f.write(MARKER + "\n" + body)
    _exclude(repo_dir, os.path.relpath(dest, repo_dir))
    return True


def _drop_legacy_package(project_dir):
    """Earlier sessions copied the macros to dbt_packages/egret_overrides, which dbt never used."""
    dest = os.path.join(project_dir, "dbt_packages", "egret_overrides")
    if os.path.isdir(dest) and not os.path.islink(dest):
        shutil.rmtree(dest, ignore_errors=True)


def _ignore_pattern(rel):
    """A `.git/info/exclude` line matching exactly the repo-relative path `rel`: anchored with `/`,
    gitignore specials escaped, trailing spaces kept. None if the name cannot be expressed."""
    if re.search(r"[\x00-\x1f]", rel):
        return None
    esc = re.sub(r"([\\*?\[#!])", r"\\\1", rel.replace(os.sep, "/"))
    stripped = esc.rstrip(" ")
    esc = stripped + "\\ " * (len(esc) - len(stripped))  # a trailing space needs its own escape
    return "/" + esc


def _exclude(repo_dir, rel):
    pat = _ignore_pattern(rel)
    if pat is None:
        log.warning("dbt overrides: %r cannot be written to .git/info/exclude", rel)
        return
    exclude = os.path.join(repo_dir, ".git", "info", "exclude")
    try:
        cur = ""
        if os.path.exists(exclude):
            with open(exclude) as f:
                cur = f.read()
        if pat not in cur.split("\n"):
            os.makedirs(os.path.dirname(exclude), exist_ok=True)
            with open(exclude, "a") as f:
                f.write(("" if cur.endswith("\n") or not cur else "\n") + pat + "\n")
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


_MISSING_REL = re.compile(r"(?:table|view|relation)\s+'([^']+)'\s+does not exist", re.I)
_MISSING_SCHEMA = re.compile(r"schema\s+'([^']+)'\s+does not exist", re.I)


def _missing_upstream(msg, project_dir, body):
    """The models to build first when the engine says a relation or schema is missing."""
    rel = _MISSING_REL.search(msg)
    sch = _MISSING_SCHEMA.search(msg)
    if not (rel or sch):
        return []
    return manifest.upstream_models(
        project_dir, path=body.get("path") and _clean_path(body["path"]), sql=body.get("sql"),
        relation=rel and rel.group(1), schema=sch and sch.group(1))


def _hint(msg):
    low = msg.lower()
    if "does not exist" in low or "not found" in low or "cannot be resolved" in low:
        return (msg + "\nHint: upstream models must be built in your personal schema "
                "(run `dbt build` on them first); or defer the session to an environment.")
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
            # `path:` of a model file also selects the tests that schema.yml declares for it, and
            # `dbt show` would run them against the model's own (unbuilt) table.
            show += ["--select", "path:" + _clean_path(path),
                     "--exclude", "resource_type:test", "resource_type:unit_test"]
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
            msg = profile.redact(str(res.exception) if res.exception else "", eng["token"])
            missing = _missing_upstream(msg, project_dir, body)
            if missing:
                raise ApiError(
                    409, "upstream_not_built",
                    "upstream models are not built in your personal schema: " + ", ".join(missing),
                    {"missing": missing})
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
