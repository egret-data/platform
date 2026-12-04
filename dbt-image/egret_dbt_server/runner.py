"""One persistent in-process dbtRunner per session (re-parse is 0.4-0.7 s vs ~3 s per CLI)."""
import os
import shutil
import threading

OVERRIDES_SRC = os.environ.get("EGRET_DBT_OVERRIDES", "/opt/egret-dbt/packages/egret_overrides")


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


class Runner:
    """Serialises dbt invocations; the dbt manifest and adapter are not re-entrant."""

    def __init__(self):
        self._lock = threading.Lock()
        self._runner = None

    def invoke(self, args, project_dir, env):
        from dbt.cli.main import dbtRunner

        logs = []
        with self._lock:
            if self._runner is None:
                self._runner = dbtRunner(callbacks=[lambda e: logs.append(e.info.msg)])
            old = {k: os.environ.get(k) for k in env}
            os.environ.update(env)
            try:
                res = self._runner.invoke(list(args) + ["--project-dir", project_dir])
            finally:
                for k, v in old.items():
                    if v is None:
                        os.environ.pop(k, None)
                    else:
                        os.environ[k] = v
        return {
            "success": bool(res.success),
            "exception": str(res.exception) if res.exception else None,
            "logs": logs[-500:],
        }
