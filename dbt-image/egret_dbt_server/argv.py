"""The dbt command allowlist (spec section 6): argv is built here and never taken from the caller.

Egret validates the same way (crates/egret-dbt/src/argv.rs) so a bad request fails before it
reaches the pod; both are tested against tests/argv_cases.json so they cannot drift. Nothing the
caller sends can become an option: `select`/`exclude` are one argv element that may not start
with `-`, flag keys come from a fixed table, and the server alone adds `--project-dir`,
`--profiles-dir`, `--profile`, `--target` and the log flags.
"""
import re

from .errors import ApiError

# command -> argv words
COMMANDS = {
    "build": ["build"],
    "run": ["run"],
    "test": ["test"],
    "seed": ["seed"],
    "snapshot": ["snapshot"],
    "compile": ["compile"],
    "parse": ["parse"],
    "deps": ["deps"],
    "ls": ["ls", "--output", "json"],
    "docs_generate": ["docs", "generate"],
    "clean": ["clean"],
    "debug": ["debug"],
}
SELECTABLE = {"build", "run", "test", "seed", "snapshot", "compile", "ls", "docs_generate"}
_SELECT_RE = re.compile(r"^[A-Za-z0-9_.:+@*/,\- ]{1,500}$")

_MODEL_CMDS = {"build", "run", "test", "seed", "snapshot", "compile", "docs_generate"}
# key -> (kind, commands it applies to, emitted flag)
FLAGS = {
    "full_refresh": ("bool", {"build", "run", "seed"}, "--full-refresh"),
    "fail_fast": ("bool", {"build", "run", "test", "seed", "snapshot"}, "--fail-fast"),
    "store_failures": ("bool", {"build", "test"}, "--store-failures"),
    "threads": ("threads", {"build", "run", "test", "seed", "snapshot", "compile"}, "--threads"),
    "exclude": ("select", SELECTABLE, "--exclude"),
    "resource_type": ("resource_type", {"ls"}, "--resource-type"),
}
ORDER = ["exclude", "resource_type", "full_refresh", "fail_fast", "store_failures", "threads"]
RESOURCE_TYPES = {"model", "test", "source", "seed", "snapshot", "analysis", "exposure", "metric"}
MAX_THREADS = 16
UNSUPPORTED = {
    "defer": "defer needs a production manifest and arrives with the production phase (P3)",
}


def _bad(msg):
    return ApiError(400, "invalid_input", msg)


def check_select(value, what="select"):
    if not isinstance(value, str) or not _SELECT_RE.fullmatch(value):
        raise _bad(f"invalid {what}: only letters, digits and _ . : + @ * / , - and spaces")
    if value.startswith("-") or any(t.startswith("-") for t in value.split()):
        raise _bad(f"invalid {what}: a selector cannot start with '-'")
    return value


def build_argv(command, select=None, flags=None):
    """The display argv (no server-owned options). Raises ApiError(400) on anything off-list."""
    if not isinstance(command, str) or command not in COMMANDS:
        raise _bad("unknown command")
    argv = list(COMMANDS[command])
    if select is not None:
        if command not in SELECTABLE:
            raise _bad(f"{command} does not take a selection")
        argv += ["--select", check_select(select)]
    flags = flags or {}
    if not isinstance(flags, dict):
        raise _bad("flags must be an object")
    for key in flags:
        if key in UNSUPPORTED:
            raise _bad(f"flag {key} is not supported yet: {UNSUPPORTED[key]}")
        if key not in FLAGS:
            raise _bad(f"unknown flag {key}")
        if command not in FLAGS[key][1]:
            raise _bad(f"flag {key} does not apply to {command}")
    for key in ORDER:
        if key not in flags:
            continue
        kind, _, opt = FLAGS[key]
        v = flags[key]
        if kind == "bool":
            if not isinstance(v, bool):
                raise _bad(f"flag {key} must be true or false")
            if v:
                argv.append(opt)
        elif kind == "threads":
            if isinstance(v, bool) or not isinstance(v, int) or not 1 <= v <= MAX_THREADS:
                raise _bad(f"flag threads must be an integer from 1 to {MAX_THREADS}")
            argv += [opt, str(v)]
        elif kind == "select":
            argv += [opt, check_select(v, key)]
        elif kind == "resource_type":
            if v not in RESOURCE_TYPES:
                raise _bad("flag resource_type is not one of " + ", ".join(sorted(RESOURCE_TYPES)))
            argv += [opt, v]
    return argv
