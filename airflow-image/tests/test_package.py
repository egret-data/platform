#!/usr/bin/env python3
"""Tests Egret's package against a running instance: test_package.py IMAGE [--source]

Needs Docker with Compose and the standard library. --source mounts airflow-image/'s package over
the image's, to work on it without a build. The instance is removed at the end, also on failure.
"""
import base64
import json
import os
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
PACKAGE = HERE.parent
failures = []

# Makes the Egret keys of one test run inside the image; the private halves never leave its folder.
KEYS = r'''
import json
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from jwt.algorithms import ECAlgorithm
public = []
for name in ("k1", "k2", "other"):
    key = ec.generate_private_key(ec.SECP256R1())
    open(f"/keys/{name}.pem", "wb").write(key.private_bytes(serialization.Encoding.PEM,
        serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
    if name != "other":
        public.append({**json.loads(ECAlgorithm.to_jwk(key.public_key())), "kid": name})
open("/keys/jwks.json", "w").write(json.dumps({"keys": public}))
'''

# A value that writes a marker file when it is unpickled, written straight into the column.
CRAFT = r'''
import os, pickle
from sqlalchemy import create_engine, text
class Marker:
    def __reduce__(self):
        return (eval, ("__import__('os').system('touch /tmp/egret-marker') and {} or {}",))
engine = create_engine(os.environ["AIRFLOW__DATABASE__SQL_ALCHEMY_CONN"])
with engine.begin() as db:
    rows = db.execute(text("update task_instance set executor_config = :value where dag_id = 'plain'"),
                      {"value": pickle.dumps(Marker())}).rowcount
    db.execute(text("update dag set is_paused = false where dag_id = 'plain'"))
print(rows)
'''

QUERY = r'''
import os, sys
from sqlalchemy import create_engine, text
with create_engine(os.environ["AIRFLOW__DATABASE__SQL_ALCHEMY_CONN"]).connect() as db:
    print("\n".join(" ".join(map(str, row)) for row in db.execute(text(sys.argv[1]))))
'''


def check(name, ok, detail=""):
    print(f"{'PASS' if ok else 'FAIL'} {name}{'' if ok else ': ' + str(detail)[-800:]}", flush=True)
    if not ok:
        failures.append(name)


class Instance:
    def __init__(self, image, package, keys):
        self.project = f"egret-pkg-{secrets.token_hex(3)}"
        self.env = {
            **os.environ, "IMAGE": image, "KEYS": str(keys), "PACKAGE": str(package),
            "FERNET": base64.urlsafe_b64encode(secrets.token_bytes(32)).decode(),
            "JWT_SECRET": secrets.token_urlsafe(48),
            "INSTANCE_ID": str(uuid.uuid4()), "WORKSPACE_ID": str(uuid.uuid4()),
        }

    def compose(self, *args, stdin=None, env=None):
        command = ["docker", "compose", "-p", self.project, "-f", str(HERE / "package" / "compose.yaml"), *args]
        return subprocess.run(command, env={**self.env, **(env or {})}, input=stdin, capture_output=True, text=True, timeout=600)

    def python(self, service, program, *args):
        return self.compose("exec", "-T", service, "python", "-", *args, stdin=program)

    def sql(self, query):
        return self.python("apiserver", QUERY, query).stdout.strip()

    def wait(self, query, want, seconds=90):
        end = time.monotonic() + seconds
        while (got := self.sql(query)) != want and time.monotonic() < end:
            time.sleep(1)
        return got

    def marker(self, service):
        return self.compose("exec", "-T", service, "test", "-e", "/tmp/egret-marker").returncode == 0

    def group(self, name):
        result = self.compose("exec", "-T", "apiserver", "python", "/test/inside.py", name)
        print(result.stdout, end="", flush=True)
        lines = result.stdout.splitlines()
        failures.extend(line for line in lines if line.startswith("FAIL "))
        if result.returncode and not any(line.startswith("FAIL ") for line in lines):
            check(f"group {name} ran", False, result.stderr)


def package_copy(work, name, module, old, new):
    """The package with one piece of one module replaced, to show what that piece does."""
    copy = Path(work, name)
    shutil.copytree(PACKAGE / "egret_airflow", copy / "egret_airflow", ignore=shutil.ignore_patterns("__pycache__"))
    shutil.copy(PACKAGE / "airflow_local_settings.py", copy)
    path = copy / "egret_airflow" / module
    text = path.read_text()
    assert text.count(old) == 1, f"{module}: {old!r} is there {text.count(old)} times"
    path.write_text(text.replace(old, new))
    return copy


def crafted_value(instance, label):
    """Puts the crafted value on a waiting task and lets the scheduler pick the task up."""
    instance.compose("exec", "-T", "scheduler", "rm", "-f", "/tmp/egret-marker")
    result = instance.python("apiserver", CRAFT)
    check(f"{label}: the crafted value is in the database", result.stdout.strip() not in ("", "0"), result.stderr)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    image = sys.argv[1]
    started = time.monotonic()
    work = tempfile.mkdtemp(prefix="egret-pkg-")
    os.chmod(work, 0o755)
    keys = Path(work, "keys")
    keys.mkdir()
    keys.chmod(0o777)
    instance = None
    try:
        made = subprocess.run(["docker", "run", "--rm", "-i", "--network", "none", "-v", f"{keys}:/keys",
                               "--entrypoint", "/home/airflow/.local/bin/python", image, "-"],
                              input=KEYS, capture_output=True, text=True)
        if made.returncode:
            sys.exit(made.stderr)
        subprocess.run(["docker", "run", "--rm", "--network", "none", "--user", "0", "-v", f"{keys}:/keys",
                        "--entrypoint", "chmod", image, "-R", "a+rX", "/keys"], check=True)
        if "--source" in sys.argv:
            package = Path(work, "source")
            shutil.copytree(PACKAGE / "egret_airflow", package / "egret_airflow", ignore=shutil.ignore_patterns("__pycache__"))
            shutil.copy(PACKAGE / "airflow_local_settings.py", package)
        else:
            package = Path(work, "from-image")
            holder = subprocess.run(["docker", "create", image], capture_output=True, text=True, check=True).stdout.strip()
            try:
                subprocess.run(["docker", "cp", f"{holder}:/opt/egret", str(package)], check=True)
            finally:
                subprocess.run(["docker", "rm", "-f", holder], capture_output=True)
        instance = Instance(image, package, keys)
        up = instance.compose("up", "-d", "--wait", "apiserver", "scheduler", "dagprocessor")
        if up.returncode:
            check("the instance starts", False, up.stderr + instance.compose("logs", "--tail", "40").stdout)
            return
        parsed = instance.wait("select count(*) from serialized_dag", "2")
        check("DAGs without executor_config are parsed", parsed == "2", parsed)

        with ThreadPoolExecutor(max_workers=4) as pool:
            list(pool.map(instance.group, ["tokens", "config", "policy", "rules", "guard"]))
        instance.group("walk")

        errors = instance.sql("select filename || ' ' || replace(stacktrace, chr(10), ' ') from import_error")
        for name in ("honest.py", "honest_mapped.py"):
            line = next((row for row in errors.splitlines() if f"{name} " in row), "")
            check(f"refused at parse, with the reason: {name}", "Egret does not run tasks with executor_config" in line, errors)

        # The runs made by the role checks wait while the DAG is paused.
        instance.group("roles")
        crafted_value(instance, "with the block")
        state = instance.wait("select state from dag_run where dag_id='plain' and run_id='by_operate'", "success")
        check("with the block: the task runs", state == "success", state)
        check("with the block: the scheduler did not run the value", not instance.marker("scheduler"))
        from_api = instance.python("apiserver", API_READ)
        check("with the block: the API server did not run the value", from_api.stdout.strip() == "200" and not instance.marker("apiserver"), from_api.stdout + from_api.stderr)

        instance.python("apiserver", MAPPED)
        state = instance.wait("select state from dag_run where dag_id='mapped' and run_id='once'", "success")
        tasks = instance.sql("select count(*) from task_instance where dag_id='mapped' and state='success'")
        check("with the block: mapped tasks run", (state, tasks) == ("success", "2"), (state, tasks))

        # Without the block the same value runs.
        weak = package_copy(work, "no-block", "executor_config.py", "def install():\n", "def install():\n    return\n")
        changed = instance.compose("up", "-d", "--no-deps", "--force-recreate", "scheduler", env={"PACKAGE": str(weak)})
        check("scheduler restarts without the block", changed.returncode == 0, changed.stderr)
        instance.python("apiserver", REQUEUE)
        crafted_value(instance, "without the block")
        end = time.monotonic() + 60
        while not instance.marker("scheduler") and time.monotonic() < end:
            time.sleep(1)
        check("without the block: the scheduler runs the value", instance.marker("scheduler"), instance.compose("logs", "--tail", "30", "scheduler").stdout)

        # Without the token check the walk finds routes that answer.
        weak = package_copy(work, "no-check", "auth_manager.py", "        if refusal:\n", "        if False:\n")
        changed = instance.compose("up", "-d", "--wait", "--no-deps", "--force-recreate", "apiserver", env={"PACKAGE": str(weak)})
        check("API server restarts without the token check", changed.returncode == 0, changed.stderr)
        status = instance.python("apiserver", COOKIE).stdout.strip()
        check("without the token check: a cookie signs in", status == "200", status)
        result = instance.compose("exec", "-T", "apiserver", "python", "/test/inside.py", "walk")
        check("without the token check: the walk fails", "FAIL every route refuses: no token" in result.stdout, result.stdout + result.stderr)
    finally:
        if instance:
            instance.compose("down", "-v", "--remove-orphans", "-t", "2")
        shutil.rmtree(work, ignore_errors=True)
        print(f"{len(failures)} failed, {time.monotonic() - started:.0f} s")
        if failures:
            sys.exit(1)


API_READ = r'''
import sys
sys.path.insert(0, "/test")
from inside import call, token
print(call("GET", "/api/v2/dags/plain/dagRuns/by_operate/taskInstances", token(read_extra=["rendered"]))[0])
'''

MAPPED = r'''
import sys
sys.path.insert(0, "/test")
from inside import call, token
call("PATCH", "/api/v2/dags/mapped", token(), {"is_paused": False})
call("POST", "/api/v2/dags/mapped/dagRuns", token(), {"dag_run_id": "once", "logical_date": None})
'''

COOKIE = r'''
import sys
sys.path.insert(0, "/test")
from inside import call, token
print(call("GET", "/api/v2/dags", cookie=token())[0])
'''

# A new waiting run, made while the DAG is paused.
REQUEUE = r'''
import sys
sys.path.insert(0, "/test")
from inside import call, token
call("PATCH", "/api/v2/dags/plain", token(), {"is_paused": True})
print(call("POST", "/api/v2/dags/plain/dagRuns", token(), {"dag_run_id": "again", "logical_date": None}))
'''


if __name__ == "__main__":
    main()
