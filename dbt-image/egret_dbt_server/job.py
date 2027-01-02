"""One job run in an ephemeral pod (#1034): `python -m egret_dbt_server.job <mode>`.

egret runs these with `kubectl exec`-style calls into a pod that only sleeps; the request is JSON on
stdin, never argv (argv is visible to every process of the pod), and the engine token only ever
exists on that stdin and in the environment of the one dbt process (as `DBT_ENV_SECRET_*`, which
dbt allows in profiles.yml only and scrubs from its logs). It is never written to a file, a pod
spec or a Secret, and every output line is redacted.

Modes (stdin -> stdout):
  checkout   {grant, git_ref, default_branch, subdirectory, env}
             (subdirectory and env are kept in WORK/env.json, 0600, for the later steps)  -> `SHA <40 hex>`
  step       {command, engine, timeout_s}  -> JSON log lines `{"level","message"}`; exit = dbt's
  artifact   <name> in argv[2]  -> the file's bytes (exit 3: absent or refused)
  put-state  the manifest bytes -> the directory to pass as `--state`
  interrupt  SIGINT to the dbt of the running step, so that it cancels its warehouse queries; TERM
             and KILL to its group after INTERRUPT_GRACE. Returns once it is gone. egret calls it
             before it deletes the pod of a cancelled run, and when the server stops.

A step that reaches its time limit is stopped the same way.

The checkout and the staged deferral state live under WORK (an emptyDir), side by side: a project
cannot ship its own state over the staged one.
"""
import json
import os
import re
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time

from . import gitd_client, gitops, invocations, profile

WORK = os.environ.get("EGRET_JOB_WORK", "/work")
GIT_TIMEOUT = 600  # the local clone from the gate's mirror
MAX_ARTIFACT_BYTES = 50 * 1024 * 1024
MAX_STATE_BYTES = 200 * 1024 * 1024
# How long an interrupted (SIGINT) dbt may take to cancel its queries (`INTERRUPT_GRACE` in
# egret-dbt). The environment override is for the tests; a project's env never reaches this process.
INTERRUPT_GRACE = float(os.environ.get("EGRET_JOB_INTERRUPT_GRACE", "10"))
# dbt-starrocks cancels nothing on SIGINT and dbt waits for its query to finish; StarRocks ends the
# query when the process (its connection) is gone. So waiting only lets the query run on.
STARROCKS_INTERRUPT_GRACE = 1.0


def interrupt_grace(adapter):
    return min(INTERRUPT_GRACE, STARROCKS_INTERRUPT_GRACE) if adapter == "starrocks" else INTERRUPT_GRACE
ARTIFACT_NAMES = ("manifest.json", "run_results.json", "catalog.json", "sources.json", "index.html")
# The docs step egret adds for a job with `generate_docs` (a step a person writes is refused by the
# API and never reaches the pod). It takes no argument; `--static` makes one self-contained page.
DOCS_STEP = "docs generate"
# What egret sends for a manifest (pull request checks, a release, write-audit-publish). Bare only:
# it is not part of the step vocabulary a person writes.
PARSE_STEP = "parse"
# `index.html` is read from dbt's `static_index.html`.
ARTIFACT_FILES = {"index.html": "static_index.html"}
# The step vocabulary of `deploy_validate::step`; checked again here, the pod is the last line.
COMMANDS = ("build", "run", "test", "seed", "snapshot", "compile")
SELECTABLE = COMMANDS
FLAGS_NO_VALUE = ("--full-refresh", "--fail-fast", "--store-failures", "--defer")
FLAGS_VALUE = ("--select", "--exclude", "--threads", "--state")
# One list for the API (`deploy_validate::env_name_allowed`) and for the pod: env_rules.json is read
# here and compared with the Rust constants by a test in egret-dbt.
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "env_rules.json")) as _f:
    _RULES = json.load(_f)
_ENV_NAME = re.compile(r"^[A-Z][A-Z0-9_]*$")
_SELECTOR = re.compile(r"^[A-Za-z0-9_.:+@*/,\-]{1,500}$")
_REF = re.compile(r"^[A-Za-z0-9_./\-]{1,255}$")


class Refused(Exception):
    pass


def repo_dir():
    return os.path.join(WORK, "repo")


def state_dir():
    return os.path.join(WORK, "state")


def env_file():
    return os.path.join(WORK, "env.json")


def env_ok(name, value):
    return (isinstance(name, str) and isinstance(value, str)
            and len(name) <= _RULES["max_name"] and bool(_ENV_NAME.match(name))
            and name not in _RULES["exact"]
            and not name.startswith(tuple(_RULES["prefix"]) + (_RULES["secret_prefix"],))
            and not name.endswith(tuple(_RULES["suffix"]))
            and len(value) <= _RULES["max_value"]
            and "\n" not in value and "\r" not in value and "\0" not in value)


def project_dir(subdirectory):
    sub = (subdirectory or "").strip("/")
    if sub and (".." in sub.split("/") or not re.match(r"^[A-Za-z0-9_./\-]+$", sub)):
        raise Refused("bad subdirectory")
    return os.path.join(repo_dir(), sub) if sub else repo_dir()


MAX_VARS = 16 * 1024
_VAR_NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]{0,63}$")


def vars_value(v):
    """The one `--vars` argument a pipeline run may carry (`deploy_validate::vars_arg`): a compact
    JSON object of strings, integers and booleans under plain names. It is one argv element given
    to dbt, never a shell; it has no whitespace of any kind (the API writes it as \\uXXXX), so the
    split of the step on whitespace cannot cut it."""
    if not v.startswith("{") or len(v) > MAX_VARS or v != "".join(v.split()):
        raise Refused("invalid value for --vars")
    try:
        obj = json.loads(v, parse_float=_no_float, parse_constant=_no_float)
    except (ValueError, RecursionError):
        raise Refused("invalid value for --vars")
    if not isinstance(obj, dict):
        raise Refused("invalid value for --vars")
    for k, x in obj.items():
        if not _VAR_NAME.match(k) or not (isinstance(x, (str, bool)) or type(x) is int):
            raise Refused("invalid value for --vars")
    return v


def _no_float(_):
    raise ValueError("not an integer")


_MACRO = re.compile(r"^[a-z_][a-z0-9_]{0,63}$")
_ARG_NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]{0,63}$")
MAX_OP_ARGS = 16384  # bytes of the one --args argument (`run_operation::MAX_ARGS_BYTES`)
_I64 = 1 << 63


def _pairs(pairs):
    keys = [k for k, _ in pairs]
    if len(set(keys)) != len(keys):
        raise ValueError("duplicate key")
    return dict(pairs)


def _op_scalar(x, in_list):
    if isinstance(x, bool):
        return True
    if type(x) is int:
        return -_I64 <= x < _I64
    if isinstance(x, str):
        return (len(x) <= 1024 and "{" not in x and "}" not in x
                and not any(ord(c) < 32 or ord(c) == 127 for c in x))
    return False


def args_value(v):
    """The one `--args` argument of a run-operation (`run_operation::command`): a compact JSON
    object of at most 32 plain names to strings, integers, booleans or lists (at most 100) of
    those. One argv element for dbt, never a shell; whitespace is written \\uXXXX by the API."""
    if not v.startswith("{") or len(v) > MAX_OP_ARGS or v != "".join(v.split()):
        raise Refused("invalid value for --args")
    try:
        obj = json.loads(v, parse_float=_no_float, parse_constant=_no_float, object_pairs_hook=_pairs)
    except (ValueError, RecursionError):
        raise Refused("invalid value for --args")
    if not isinstance(obj, dict) or len(obj) > 32:
        raise Refused("invalid value for --args")
    for k, x in obj.items():
        if not _ARG_NAME.match(k):
            raise Refused("invalid value for --args")
        ok = (len(x) <= 100 and all(_op_scalar(i, True) for i in x)) if isinstance(x, list) \
            else _op_scalar(x, False)
        if not ok:
            raise Refused("invalid value for --args")
    return v


def run_operation_args(toks):
    """`run-operation <macro> [--args <json>]` and nothing else."""
    if len(toks) < 2 or not _MACRO.match(toks[1]):
        raise Refused("run-operation needs a plain macro name")
    if len(toks) == 2:
        return ["run-operation", toks[1]]
    if len(toks) != 4 or toks[2] != "--args":
        raise Refused("run-operation takes only --args <json>")
    return ["run-operation", toks[1], "--args", args_value(toks[3])]


def build_args(command, state):
    """The dbt arguments of a step, or Refused. Only what `deploy_validate::step` allows, plus the
    `--defer --state <state>` egret itself appends (and only with the staged directory) and the
    bare `parse` egret sends for a manifest."""
    toks = command.split()
    if command.strip() == DOCS_STEP:
        return ["docs", "generate", "--static"]
    if command == PARSE_STEP:
        return ["parse"]
    if toks[:1] == ["run-operation"]:
        return run_operation_args(toks)
    if toks[:2] == ["source", "freshness"]:
        cmd, rest = ["source", "freshness"], toks[2:]
    elif toks and toks[0] in COMMANDS:
        cmd, rest = [toks[0]], toks[1:]
    else:
        raise Refused("a step must start with build, run, test, seed, snapshot, compile or "
                      "source freshness")
    out = list(cmd)
    i = 0
    while i < len(rest):
        t = rest[i]
        if t in FLAGS_NO_VALUE:
            out.append(t)
            i += 1
        elif t in ("--select", "--exclude"):
            v = rest[i + 1] if i + 1 < len(rest) else ""
            if not _SELECTOR.match(v):
                raise Refused(f"invalid value for {t}")
            out += [t, v]
            i += 2
        elif t == "--vars":
            if out[:2] == ["source", "freshness"]:
                raise Refused("source freshness does not take --vars")
            out += [t, vars_value(rest[i + 1] if i + 1 < len(rest) else "")]
            i += 2
        elif t == "--threads":
            v = rest[i + 1] if i + 1 < len(rest) else ""
            if not v.isdigit() or not 1 <= int(v) <= 16:
                raise Refused("--threads must be from 1 to 16")
            out += [t, v]
            i += 2
        elif t == "--state":
            v = rest[i + 1] if i + 1 < len(rest) else ""
            if v != state:  # only the directory egret staged
                raise Refused("--state must be the staged deferral state")
            out += [t, v]
            i += 2
        else:
            raise Refused(f"flag or argument {t!r} is not allowed in a job step")
    return out


def _scrub(text):
    """git's stderr for the step log: no credential in a url, bounded."""
    text = re.sub(r"(://)[^/@\s]+@", r"\1***@", text.decode("utf-8", "replace")).strip()
    return text[-1000:]


def _git(args, cwd=None, local=False, safe_dir=None):
    """git as this uid with no credential and no network: `local` allows the file transport for the
    one clone from the gate's read-only mirror (a `file:` url in a project can never reach it).

    The mirror belongs to the gate's uid and this process is another one, so git refuses it as
    "dubious ownership". `safe_dir` (the mirror, exactly) is trusted through a one-line global
    config for that one command. (`directory = *` would work too, with git 2.47; the exact path is
    deliberate, it trusts nothing but the mirror. `-c safe.directory` and GIT_CONFIG_COUNT have no
    effect: git reads safe.directory from the global config only, and that is /dev/null here.)"""
    env = {k: os.environ[k] for k in ("PATH", "HOME", "LANG", "TMPDIR") if k in os.environ}
    env.update({"GIT_TERMINAL_PROMPT": "0", "GIT_ALLOW_PROTOCOL": "file" if local else "https",
                "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"})
    cfg = None
    try:
        if local and safe_dir:
            fd, cfg = tempfile.mkstemp(prefix="gitcfg-")
            with os.fdopen(fd, "w") as f:
                f.write("[safe]\n\tdirectory = " + safe_dir + "\n")
            env["GIT_CONFIG_GLOBAL"] = cfg
        r = subprocess.run(["git", "-c", "core.hooksPath=/dev/null",
                            "-c", "protocol.file.allow=" + ("always" if local else "never"),
                            *args], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=GIT_TIMEOUT)
    except subprocess.TimeoutExpired:
        raise Refused(f"the repository could not be checked out: git timed out after {GIT_TIMEOUT}s")
    finally:
        if cfg:
            os.unlink(cfg)
    if r.returncode != 0:
        why = _scrub(r.stderr)
        raise Refused("the repository could not be checked out" + (": " + why if why else ""))
    return r.stdout.decode("utf-8", "replace").strip()


def checkout(req):
    """Clone through the pod's gate: it holds the repository credential (if any), clones into its
    mirror, and this process clones from that mirror. The request carries only the opaque grant."""
    grant = req.get("grant")
    default = req.get("default_branch") or ""
    ref = req.get("git_ref") or default
    if not isinstance(grant, str) or not grant:
        raise Refused("the request carries no git grant")
    try:
        gitops.check_branch(default)
    except profile.ApiError:
        raise Refused("bad default branch")
    if not _REF.match(ref) or ref.startswith("-"):
        raise Refused("bad git ref")
    project_dir(req.get("subdirectory"))  # validates
    os.makedirs(WORK, exist_ok=True)
    try:
        resp = gitd_client.call(grant, "clone", {"branch": default, "tags": True})
        mirror = gitops.Git._mirror_path(resp)
    except profile.ApiError as e:
        msg = str(getattr(e, "message", e))
        if getattr(e, "code", "") == "git_timeout":
            msg = "the repository could not be checked out: " + msg
        raise Refused(msg)
    _git(["clone", "--quiet", "--no-checkout", "--no-hardlinks", "--no-recurse-submodules", "--",
          mirror, repo_dir()], local=True, safe_dir=os.path.realpath(mirror))
    # Every branch and tag of the remote is in the mirror. A branch wins over a tag of the same
    # name; otherwise a tag (annotated ones are peeled to the commit); otherwise a sha, which must
    # be reachable from one of them.
    target = ref
    for full in ("refs/remotes/origin/" + ref, "refs/tags/" + ref):
        try:
            _git(["rev-parse", "--verify", "--quiet", full + "^{commit}"], cwd=repo_dir())
            target = full
            break
        except Refused:
            pass
    _git(["checkout", "--quiet", "--detach", target, "--"], cwd=repo_dir())
    _git(["remote", "remove", "origin"], cwd=repo_dir())  # the mirror path is not the project's
    sha = _git(["rev-parse", "HEAD"], cwd=repo_dir())
    env = {k: v for k, v in (req.get("env") or {}).items() if env_ok(k, v)}
    fd = os.open(env_file(), os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump({"subdirectory": req.get("subdirectory") or "", "env": env}, f)
    print("SHA " + sha, flush=True)


def _meta():
    try:
        with open(env_file()) as f:
            d = json.load(f)
    except (OSError, ValueError):
        return {"subdirectory": "", "env": {}}
    env = {k: v for k, v in (d.get("env") or {}).items() if env_ok(k, v)}
    return {"subdirectory": d.get("subdirectory") or "", "env": env}


def pid_file():
    return os.path.join(WORK, "dbt.pid")


def interrupted_file():
    """Created by whoever sends the step's one SIGINT: a second one stops dbt's cancelling."""
    return os.path.join(WORK, "dbt.interrupted")


def _first_interrupt():
    try:
        os.close(os.open(interrupted_file(), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
    except FileExistsError:
        return False
    except OSError:
        pass  # better two signals than none
    return True


def _forget_step():
    for path in (pid_file(), interrupted_file()):
        try:
            os.unlink(path)
        except OSError:
            pass


def _running(pid):
    """Whether the process still runs (a zombie does not)."""
    try:
        with open(f"/proc/{pid}/stat", "rb") as f:
            return f.read().rsplit(b")", 1)[1].split()[0] != b"Z"
    except (OSError, IndexError):
        return False


def _killpg(pid, sig):
    try:
        os.killpg(pid, sig)
    except OSError:
        pass


def stop_dbt(pid, adapter):
    """SIGINT to dbt (dbt-trino cancels its open queries), then TERM and KILL to its group."""
    if _first_interrupt():
        try:
            os.kill(pid, signal.SIGINT)
        except OSError:
            pass
    end = time.monotonic() + interrupt_grace(adapter)
    while _running(pid) and time.monotonic() < end:
        time.sleep(0.05)
    _killpg(pid, signal.SIGTERM)
    if _running(pid):
        time.sleep(0.5)
    _killpg(pid, signal.SIGKILL)


def interrupt():
    try:
        fd = os.open(pid_file(), os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as f:
            pid, adapter = f.read(32).decode().split()
        pid = int(pid)
    except (OSError, ValueError):
        return 0  # no step is running
    if pid > 1:
        stop_dbt(pid, adapter)
    return 0


def _emit(level, message):
    sys.stdout.write(json.dumps({"level": level, "message": message[:8192]}) + "\n")
    sys.stdout.flush()


def step(req):
    # Trino: the token is never here, dbt talks to the pod's engine proxy which adds it.
    # StarRocks speaks the MySQL protocol, so its token is here (stdin, never argv) and goes only
    # to a private file the profile points at; every line dbt prints is redacted below.
    adapter = (req.get("engine") or {}).get("adapter") if isinstance(req.get("engine"), dict) else None
    engine = profile.parse_engine(req.get("engine"), need_token=adapter == "starrocks")
    token = engine["token"] if adapter == "starrocks" else None
    sdir = state_dir()
    args = build_args(req.get("command") or "", sdir)
    timeout = req.get("timeout_s")
    if isinstance(timeout, bool) or not isinstance(timeout, int) or not 1 <= timeout <= 86400:
        raise Refused("bad timeout")
    meta = _meta()
    proj = project_dir(meta["subdirectory"])
    if not os.path.isdir(proj):
        raise Refused("no checkout")
    try:
        from .runner import ensure_overrides
        ensure_overrides(proj, repo_dir())
    except Exception:
        pass
    with profile.ProfileDir(WORK, engine, threads=4) as pd:
        argv = invocations.dbt_command() + args + [
            "--profiles-dir", pd.path, "--project-dir", proj,
            # The profile egret writes is always `egret`, whatever `profile:` the project's
            # dbt_project.yml names (jaffle_shop, ...): without these dbt fails with "Could not
            # find profile named ...". Sessions do the same (runner.py).
            "--profile", profile.PROFILE_NAME, "--target", profile.TARGET,
            "--log-format", "json", "--no-use-colors"]
        env = invocations.child_env({**meta["env"], **pd.env})
        proc = subprocess.Popen(argv, cwd=proj, env=env, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                start_new_session=True)
        _forget_step()  # a step whose job process was killed leaves both
        fd = os.open(pid_file(), os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(f"{proc.pid} {engine['adapter']}")
        timed_out = threading.Event()

        def kill_group():
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except OSError:
                pass

        def watchdog():
            if not done.wait(timeout):
                timed_out.set()
                stop_dbt(proc.pid, engine["adapter"])

        done = threading.Event()
        threading.Thread(target=watchdog, daemon=True).start()
        signal.signal(signal.SIGTERM, lambda *a: (kill_group(), sys.exit(143)))
        for raw in iter(proc.stdout.readline, b""):
            line = raw.decode("utf-8", "replace")
            if invocations.is_noise(line):
                continue
            level, msg = invocations.parse_line(line)
            stopped = timed_out.is_set() or os.path.exists(interrupted_file())
            if stopped and invocations.is_stop_traceback(msg):
                continue
            _emit(level, profile.redact(msg, token))
        code = proc.wait()
        done.set()
        kill_group()  # anything dbt left running dies with the step
        _forget_step()
        if token:
            scrub_target(proj, token)
    if timed_out.is_set():
        _emit("error", "the step timed out")
        return 124
    return code


def scrub_target(proj, token):
    """Replace the engine token in every regular file under `target/` (run_results, compiled SQL,
    logs a user's macro wrote): the artifacts a later request downloads must not carry it. Links
    are not followed; the token itself only ever lives in the private profile directory."""
    needle = token.encode()
    for dp, dns, fns in os.walk(os.path.join(proj, "target"), followlinks=False):
        dns[:] = [d for d in dns if not os.path.islink(os.path.join(dp, d))]
        for fn in fns:
            path = os.path.join(dp, fn)
            try:
                fd = os.open(path, os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK)
            except OSError:
                continue
            try:
                if not stat.S_ISREG(os.fstat(fd).st_mode):
                    continue
                with os.fdopen(fd, "r+b", closefd=False) as f:
                    data = f.read()
                    if needle in data:
                        f.seek(0)
                        f.truncate()
                        f.write(data.replace(needle, b"***"))
            except OSError:
                pass
            finally:
                os.close(fd)


def _open_dir_nofollow(path_parts, flags):
    """The checkout, then each component of `subdirectory`, then `target`: every one opened with
    O_NOFOLLOW relative to the one before, so a link anywhere on the way is refused."""
    fd = os.open(repo_dir(), flags | os.O_DIRECTORY)
    try:
        for part in path_parts:
            nxt = os.open(part, flags | os.O_DIRECTORY, dir_fd=fd)
            os.close(fd)
            fd = nxt
        return fd
    except BaseException:
        os.close(fd)
        raise


def artifact(name):
    if name not in ARTIFACT_NAMES:
        return 3
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    try:
        sub = [p for p in (_meta()["subdirectory"] or "").strip("/").split("/") if p]
        project_dir(_meta()["subdirectory"])  # the shape check (no `..`, no odd characters)
        target = _open_dir_nofollow(sub + ["target"], flags)
        try:
            fd = os.open(ARTIFACT_FILES.get(name, name), flags, dir_fd=target)
        finally:
            os.close(target)
    except (OSError, Refused):
        return 3
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or st.st_nlink > 1 or st.st_size > MAX_ARTIFACT_BYTES:
            return 3
        data = b""
        with os.fdopen(fd, "rb", closefd=False) as f:
            data = f.read(MAX_ARTIFACT_BYTES + 1)
        if len(data) > MAX_ARTIFACT_BYTES:
            return 3
    finally:
        os.close(fd)
    sys.stdout.buffer.write(data)
    sys.stdout.buffer.flush()
    return 0


def put_state(data):
    if len(data) > MAX_STATE_BYTES:
        raise Refused("state too large")
    d = state_dir()
    os.makedirs(d, mode=0o755, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix=".manifest-", suffix=".tmp", dir=d)
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
        os.chmod(tmp, 0o444)
        os.replace(tmp, os.path.join(d, "manifest.json"))
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise
    print(d, flush=True)


def main(argv):
    mode = argv[1] if len(argv) > 1 else ""
    try:
        if mode == "put-state":
            put_state(sys.stdin.buffer.read(MAX_STATE_BYTES + 1))
            return 0
        if mode == "interrupt":
            return interrupt()
        if mode == "artifact":
            return artifact(argv[2] if len(argv) > 2 else "")
        req = json.loads(sys.stdin.buffer.read(16 * 1024 * 1024) or b"{}")
        if mode == "checkout":
            checkout(req)
            return 0
        if mode == "step":
            return step(req)
        raise Refused("unknown mode")
    except Refused as e:
        _emit("error", str(e))
        return 2
    except profile.ApiError as e:
        _emit("error", "invalid request: " + str(getattr(e, "message", e)))
        return 2
    except (ValueError, subprocess.TimeoutExpired):
        _emit("error", "invalid request")
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
