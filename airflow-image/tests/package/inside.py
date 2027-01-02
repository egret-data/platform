"""Checks of Egret's package that run inside the image: inside.py GROUP

Each prints PASS or FAIL lines. A refusal is checked three ways: refused; the same request with
the right token accepted; and accepted with the one line that refuses it removed from the source.
"""
import asyncio
import base64
import hashlib
import hmac
import importlib.util
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import jwt
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from jwt.algorithms import ECAlgorithm

SOURCE = Path("/opt/egret/egret_airflow")
INSTANCE = os.environ["EGRET_AIRFLOW_INSTANCE_ID"]
WORKSPACE = os.environ["EGRET_AIRFLOW_WORKSPACE_ID"]
failures = []


def check(name, ok, detail=""):
    print(f"{'PASS' if ok else 'FAIL'} {name}{'' if ok else ': ' + str(detail)[:600]}", flush=True)
    if not ok:
        failures.append(name)


def private(name):
    return serialization.load_pem_private_key(Path(f"/keys/{name}.pem").read_bytes(), None)


def claims(**changes):
    now = int(time.time())
    result = {
        "iss": "egret", "aud": INSTANCE, "sub": "user-1", "workspace": WORKSPACE,
        "op": "operate", "jti": str(uuid.uuid4()), "iat": now, "nbf": now, "exp": now + 60,
    }
    result.update(changes)
    return {k: v for k, v in result.items() if v is not None}


def token(key="k1", kid=None, **changes):
    return jwt.encode(claims(**changes), private(key), "ES256", headers={"kid": kid or key})


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def unsigned(alg, secret=None):
    head = b64(json.dumps({"alg": alg, "typ": "JWT", "kid": "k1"}).encode())
    body = f"{head}.{b64(json.dumps(claims()).encode())}"
    mac = b64(hmac.new(secret, body.encode(), hashlib.sha256).digest()) if secret else ""
    return f"{body}.{mac}"


def public_pem():
    return private("k1").public_key().public_bytes(
        serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
    )


def bad_tokens():
    now = int(time.time())
    return {
        "expired": token(iat=now - 200, nbf=now - 200, exp=now - 80),
        "without exp": token(exp=None),
        "another audience": token(aud=str(uuid.uuid4())),
        "audience in a list": token(aud=[INSTANCE, str(uuid.uuid4())]),
        "another issuer": token(iss="someone"),
        "another workspace": token(workspace=str(uuid.uuid4())),
        "unknown op": token(op="admin"),
        "another key under a known kid": token("other", kid="k1"),
        "unknown kid": token(kid="nope"),
        "empty sub": token(sub=""),
        "unknown read_extra": token(read_extra=["all"]),
        "alg none": unsigned("none"),
        "HS256 with the public key": unsigned("HS256", public_pem()),
        "lives too long": token(exp=now + 600),
        "issued in the future": token(iat=now + 90, exp=now + 150),
        "not valid yet": token(nbf=now + 90, exp=now + 100),
        "very long": token(jti="x" * 8000),
        "iat is not a finite number": token(iat=float("nan"), exp=now + 86400),
    }


def load(module, old=None, new=None):
    """A fresh copy of a package module, with one piece of its source replaced."""
    text = (SOURCE / f"{module}.py").read_text()
    if old is not None:
        assert text.count(old) == 1, f"{module}: {old!r} is there {text.count(old)} times"
        text = text.replace(old, new)
    name = f"copy_{uuid.uuid4().hex}"
    spec = importlib.util.spec_from_loader(name, loader=None)
    copy = importlib.util.module_from_spec(spec)
    sys.modules[name] = copy
    exec(compile(text, f"{module}.py", "exec"), copy.__dict__)
    return copy


def accepted(module, value):
    try:
        asyncio.run(module.EgretAuthManager().get_user_from_token(value))
        return True
    except jwt.InvalidTokenError:
        return False


# One entry per refusal: (token name, source that refuses it, what replaces it).
SIGNATURE = ('"verify_signature": True', '"verify_signature": False')
REMOVALS = [
    ("expired", '"verify_exp": True', '"verify_exp": False'),
    ("without exp", '"nbf", "exp")', '"nbf")'),
    ("another audience", 'claims["aud"] != audience', "False"),
    ("audience in a list", 'claims["aud"] != audience', "False"),
    ("another issuer", '"verify_iss": True', '"verify_iss": False'),
    ("another workspace", 'claims["workspace"] != workspace', "False"),
    ("unknown op", 'claims["op"] not in OPERATIONS', "False"),
    ("empty sub", 'not isinstance(claims["sub"], str) or not claims["sub"]', "False"),
    ("unknown read_extra", 'not isinstance(extra, list) or not all(isinstance(e, str) and e in EXTRAS for e in extra)', "False"),
    ("unknown kid", "keys.get(kid) if", 'keys.get(kid, keys["k1"]) if'),
    ("another key under a known kid", *SIGNATURE),
    ("alg none", *SIGNATURE),
    ("HS256 with the public key", *SIGNATURE),
    ("lives too long", "exp - iat > MAX_LIFETIME", "False"),
    ("issued in the future", "iat > now + LEEWAY", "False"),
    ("not valid yet", '"verify_nbf": True', '"verify_nbf": False'),
    ("very long", "len(token) > MAX_LENGTH", "False"),
    ("iat is not a finite number", "0 <= value < LATEST", "True"),
]


def group_tokens():
    real = load("auth_manager")
    good = token()
    check("a good token is accepted", accepted(real, good))
    for name, value in bad_tokens().items():
        check(f"refused: {name}", not accepted(real, value))
    import egret_airflow
    from egret_airflow import tokens as installed

    check("every refusal has its removal", set(bad_tokens()) == {name for name, _, _ in REMOVALS})
    for name, old, new in REMOVALS:
        egret_airflow.tokens = load("tokens", old, new)
        try:
            check(f"removed, then accepted: {name}", accepted(load("auth_manager"), bad_tokens()[name]))
        finally:
            egret_airflow.tokens = installed
    now = int(time.time())
    for label, changes in (("iat is text", {"iat": str(now)}), ("nbf is NaN", {"nbf": float("nan")}),
                           ("exp is NaN", {"exp": float("nan")}), ("exp is infinite", {"exp": float("inf")}),
                           ("iat is too large for a float", {"iat": 10**400, "exp": 10**400 + 60})):
        try:
            check(f"refused: {label}", not accepted(real, token(**changes)))
        except Exception as error:
            check(f"refused: {label}", False, repr(error))
    check("30 s of clock skew: expired 20 s ago is accepted", accepted(real, token(iat=now - 100, nbf=now - 100, exp=now - 20)))
    check("30 s of clock skew: issued 20 s ahead is accepted", accepted(real, token(iat=now + 20, nbf=now + 20, exp=now + 80)))
    check("30 s of clock skew: expired 40 s ago is refused", not accepted(real, token(iat=now - 100, nbf=now - 100, exp=now - 40)))
    check("the second key of the file is accepted", accepted(real, token("k2")))
    try:
        real.EgretAuthManager().generate_jwt(None)
        check("no token is issued", False, "generate_jwt returned")
    except Exception as error:
        check("no token is issued", getattr(error, "status_code", None) == 403, error)


def starts(**env):
    changed = {k: v for k, v in {**os.environ, **env}.items() if v is not None}
    result = subprocess.run([sys.executable, "-c", "import airflow.settings"], env=changed, capture_output=True, text=True)
    return result.returncode == 0, (result.stderr or "")[-300:]


def keys_file(name, keys):
    path = Path(f"/tmp/{name}.json")
    path.write_text(keys if isinstance(keys, str) else json.dumps({"keys": keys}))
    return str(path)


def private_jwk():
    return {**json.loads(ECAlgorithm.to_jwk(private("k1"))), "kid": "k1"}


def p384_jwk():
    return {**json.loads(ECAlgorithm.to_jwk(ec.generate_private_key(ec.SECP384R1()).public_key())), "kid": "p384"}


def loads(module, path):
    try:
        module.load_keys(path)
        return True
    except Exception:
        return False


def group_config():
    good = json.loads(Path("/keys/jwks.json").read_text())["keys"]
    check("starts with its configuration", *starts())
    cases = {
        "no instance id": {"EGRET_AIRFLOW_INSTANCE_ID": None},
        "instance id not a uuid": {"EGRET_AIRFLOW_INSTANCE_ID": "one"},
        "no workspace id": {"EGRET_AIRFLOW_WORKSPACE_ID": None},
        "no key path": {"EGRET_AIRFLOW_PUBLIC_KEYS": None},
        "no key file": {"EGRET_AIRFLOW_PUBLIC_KEYS": "/tmp/none.json"},
        "empty key set": {"EGRET_AIRFLOW_PUBLIC_KEYS": keys_file("empty", [])},
        "not json": {"EGRET_AIRFLOW_PUBLIC_KEYS": keys_file("text", "x")},
        "two keys with one kid": {"EGRET_AIRFLOW_PUBLIC_KEYS": keys_file("twice", [good[0], {**good[1], "kid": "k1"}])},
        "a key without kid": {"EGRET_AIRFLOW_PUBLIC_KEYS": keys_file("nokid", [{k: v for k, v in good[0].items() if k != "kid"}])},
        "a private key": {"EGRET_AIRFLOW_PUBLIC_KEYS": keys_file("private", [private_jwk()])},
        "a key on another curve": {"EGRET_AIRFLOW_PUBLIC_KEYS": keys_file("p384", [p384_jwk()])},
        "a symmetric key": {"EGRET_AIRFLOW_PUBLIC_KEYS": keys_file("oct", [{"kty": "oct", "kid": "s", "k": "AAAA"}])},
        "unknown guard value": {"EGRET_AIRFLOW_INTERRUPT_GUARD": "yes"},
        "another auth manager": {"AIRFLOW__CORE__AUTH_MANAGER": "airflow.api_fastapi.auth.managers.simple.simple_auth_manager.SimpleAuthManager"},
    }
    weak = Path("/tmp/unchecked")
    weak.mkdir(exist_ok=True)
    text = Path("/opt/egret/airflow_local_settings.py").read_text()
    assert text.count("config.check()\n") == 1
    (weak / "airflow_local_settings.py").write_text(text.replace("config.check()\n", ""))
    runs = [(name, env, {**env, "PYTHONPATH": f"{weak}:/opt/egret"}) for name, env in cases.items()]
    with ThreadPoolExecutor(max_workers=4) as pool:
        for (name, _, _), (closed, opened) in zip(runs, pool.map(lambda r: (starts(**r[1]), starts(**r[2])), runs)):
            check(f"does not start: {name}", not closed[0], "it started")
            check(f"removed, then starts: {name}", opened[0], opened[1])
    for label, keys, old in (("a private key", [private_jwk()], '"d" in entry'),
                             ("a key on another curve", [p384_jwk()], 'entry.get("crv") != "P-256"')):
        path = keys_file("weak", keys)
        check(f"not loaded: {label}", not loads(load("tokens"), path))
        check(f"removed, then loaded: {label}", loads(load("tokens", old, "False"), path))
    broken = Path("/tmp/broken/egret_airflow")
    broken.mkdir(parents=True, exist_ok=True)
    (broken / "__init__.py").write_text("import a_module_that_is_not_there\n")
    ok, _ = starts(PYTHONPATH="/tmp/broken:/opt/egret")
    check("does not start: the package cannot be imported", not ok, "it started")
    empty = Path("/tmp/no-settings")
    empty.mkdir(exist_ok=True)
    (empty / "airflow_local_settings.py").write_text("")
    ok, detail = starts(PYTHONPATH=f"{empty}:/tmp/broken:/opt/egret")
    check("removed, then starts: the package cannot be imported", ok, detail)


def group_policy():
    from airflow.exceptions import AirflowClusterPolicyViolation
    from airflow.providers.standard.operators.bash import BashOperator

    from egret_airflow import guard, policy

    plain = BashOperator(task_id="a", bash_command="true")
    own = BashOperator(task_id="b", bash_command="true", executor_config={"k": 1})
    mapped = BashOperator.partial(task_id="c", executor_config={"k": 1}).expand(bash_command=["true"])
    for name, task, refused in (("plain", plain, False), ("executor_config", own, True), ("mapped executor_config", mapped, True)):
        try:
            policy.task_policy(task)
            check(f"parse: {name}", not refused, "not refused")
        except AirflowClusterPolicyViolation as error:
            check(f"parse: {name}", refused and "executor_config" in str(error), error)

    weak = load("policy", "    if task.executor_config:", "    if False:")
    try:
        weak.task_policy(own)
        check("removed, then accepted: executor_config at parse", True)
    except AirflowClusterPolicyViolation as error:
        check("removed, then accepted: executor_config at parse", False, error)

    try:
        BashOperator.partial(task_id="e", bash_command="true").expand(executor_config=[{"k": 1}])
        check("Airflow does not let expand() name executor_config", False, "it was accepted")
    except TypeError as error:
        check("Airflow does not let expand() name executor_config", "executor_config" in str(error), error)

    from airflow.sdk import DAG
    from airflow.serialization.serialized_objects import DagSerialization, OperatorSerialization

    from egret_airflow import executor_config

    with DAG("carried", schedule=None) as dag:
        BashOperator(task_id="b", bash_command="true", executor_config={"k": 1})
        BashOperator.partial(task_id="c", executor_config={"k": 1}).expand(bash_command=["true"])
    data = DagSerialization.to_dict(dag)
    for label, want in (("left out of a serialized Dag", [{}, {}]), ("is there without the block", [{"k": 1}, {"k": 1}])):
        loaded = DagSerialization.from_dict(data)
        got = [loaded.task_dict[t].executor_config for t in ("b", "c")]
        check(f"executor_config {label}", got == want, got)
        OperatorSerialization.populate_operator = executor_config.original
    executor_config.install()

    from cosmos.operators.local import AbstractDbtLocalBase, DbtRunLocalOperator

    original = AbstractDbtLocalBase.run_subprocess
    fake = object.__new__(DbtRunLocalOperator)
    os.environ.pop("EGRET_AIRFLOW_INTERRUPT_GUARD", None)
    guard.on_task(fake)
    check("guard off by default", AbstractDbtLocalBase.run_subprocess is original)

    os.environ["EGRET_AIRFLOW_INTERRUPT_GUARD"] = "on"
    guard.on_task(fake)
    wrapped = AbstractDbtLocalBase.run_subprocess
    guard.on_task(fake)
    check("guard on: the class is wrapped once", wrapped is not original and AbstractDbtLocalBase.run_subprocess is wrapped)

    class Hook:
        sub_process = None

    def interrupted(self, command, env, cwd, **kwargs):
        self.subprocess_hook.sub_process = subprocess.Popen(["sleep", "60"], start_new_session=True)
        self.started = self.subprocess_hook.sub_process
        raise TimeoutError("cut short")

    for name, run in (("guard", guard.wrap(interrupted)), ("without the guard", interrupted)):
        task = type("T", (), {"subprocess_hook": Hook()})()
        try:
            run(task, [], {}, "/tmp", context={})
        except TimeoutError:
            pass
        alive = task.started.poll() is None
        if name == "guard":
            check("guard: dbt is stopped and forgotten", not alive and task.subprocess_hook.sub_process is None)
        else:
            check("without the guard dbt keeps running", alive)
            task.started.kill()


# A dbt that ignores the interrupt, and has a child that does too.
STUBBORN = """
import signal, subprocess, sys, time
signal.signal(signal.SIGINT, signal.SIG_IGN)
child = subprocess.Popen(["sleep", "60"])
open(sys.argv[1], "w").write(str(child.pid))
time.sleep(60)
"""


def running(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1][0] != "Z"
    except FileNotFoundError:
        return False


def group_guard():
    import airflow  # noqa: F401 -- loads the package in the order a process does

    from egret_airflow import guard

    note = Path("/tmp/child.pid")
    note.unlink(missing_ok=True)
    process = subprocess.Popen([sys.executable, "-c", STUBBORN, str(note)], start_new_session=True)
    end = time.monotonic() + 20
    while not (note.exists() and note.read_text()) and time.monotonic() < end:
        time.sleep(0.05)
    child = int(note.read_text())
    guard._stop(process, wait=1)
    time.sleep(0.5)
    check("guard: a dbt that ignores the interrupt is killed, with its children",
          process.poll() is not None and not running(child), (process.poll(), running(child)))
    if running(child):
        os.kill(child, 9)


def call(method, path, value=None, body=None, base="http://localhost:8080", cookie=None):
    headers = {"Content-Type": "application/json"}
    if value:
        headers["Authorization"] = f"Bearer {value}"
    if cookie:
        headers["Cookie"] = f"_token={cookie}"
    data = json.dumps(body).encode() if body is not None else (b"{}" if method in ("POST", "PUT", "PATCH") else None)
    request = urllib.request.Request(base + path, data, headers, method=method)

    class Stay(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args):
            return None

    try:
        with urllib.request.build_opener(Stay).open(request, timeout=30) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def routes():
    """Every (method, path) the application serves, mounted applications included."""
    from starlette.routing import Mount, WebSocketRoute

    from airflow.api_fastapi.app import create_app

    found = set()

    def walk(items, prefix):
        for route in items:
            if isinstance(route, Mount):
                inner = getattr(route.app, "routes", None)
                found.add(("GET", prefix + route.path + "/x"))
                if inner:
                    walk(inner, prefix + route.path)
            elif isinstance(route, WebSocketRoute):
                found.add(("WEBSOCKET", prefix + route.path))
            else:
                inner = getattr(getattr(route, "original_router", None), "routes", None)
                if inner is not None:
                    context = getattr(route, "include_context", None)
                    walk(inner, prefix + (getattr(context, "prefix", "") or ""))
                    continue
                for method in (getattr(route, "methods", None) or {"GET"}) - {"HEAD", "OPTIONS"}:
                    found.add((method, prefix + route.path))

    walk(create_app().routes, "")
    return sorted(found)


def fill(path):
    return re.sub(r"\{[^}]+\}", "x", path) or "/"


# What answers without a token. A new open route makes the walk fail.
OPEN = {("GET", "/api/v2/monitor/health"), ("GET", "/api/v2/version"), ("GET", "/execution/health"), ("GET", "/execution/health/ping")}


def group_walk():
    every = routes()
    check("the walk sees the API", len(every) > 150 and any(p == "/api/v2/dags" for _, p in every), len(every))
    print(f"routes walked: {len(every)}")
    for action, _, methods, pattern, _ in load("auth_manager").ROLE_TABLE:
        hit = [path for method, path in every if method in methods and re.fullmatch(pattern, fill(path))]
        check(f"role table row has its routes: {action}", bool(hit))
    now = int(time.time())
    names = ["expired", "another audience", "another key under a known kid", "alg none", "HS256 with the public key"]
    bad = bad_tokens()
    open_routes = {}
    for name in [None, *names]:
        for method, path in every:
            if method == "WEBSOCKET":
                continue
            status, _ = call(method, fill(path), bad.get(name) if name else None)
            unrouted = status == 404 and path == "/execution/x"
            if status not in (401, 403) and (method, path) not in OPEN and not unrouted:
                # Execution API routes answer 422 or 404 only after their own token check.
                open_routes.setdefault(name or "no token", []).append(f"{method} {path} {status}")
    for name in ["no token", *names]:
        check(f"every route refuses: {name}", name not in open_routes, open_routes.get(name))
    for method, path in sorted(OPEN):
        status, _ = call(method, path)
        check(f"open as listed: {path}", status == 200, status)
    good = token(op="read")
    status, _ = call("GET", "/api/v2/dags", good)
    check("the same route with the right token answers", status == 200, status)
    status, _ = call("GET", "/api/v2/dags", cookie=good)
    check("a cookie does not sign in", status == 401, status)
    for path in ("/execution/docs", "/execution/redoc", "/execution/openapi.json", "/api/v2/auth/login", "/auth/token", "/auth/token/login", "/ui/auth/token", "/ui/config", "/docs", "/openapi.json", "/", "/static/x"):
        status, _ = call("GET", path, token())
        check(f"refused with a good token: {path}", status == 403, status)


def answers_with_task_instances(without_claim):
    """From the API's own description: every route whose answer can carry a task's rendered
    fields refuses a token without the claim, unless the role table refuses it to all."""
    from airflow.api_fastapi.app import create_app

    described = create_app().openapi()
    schemas = described["components"]["schemas"]

    def carries(node, seen):
        if isinstance(node, list):
            return any(carries(item, seen) for item in node)
        if not isinstance(node, dict):
            return False
        name = node.get("$ref", "").rsplit("/", 1)[-1]
        if name and name not in seen:
            seen.add(name)
            if carries(schemas[name], seen):
                return True
        return "rendered_fields" in node.get("properties", {}) or any(carries(v, seen) for v in node.values())

    found = []
    for path, operations in described["paths"].items():
        for method, operation in operations.items():
            if path.startswith("/api/v2/") and carries(operation.get("responses", {}), set()):
                found.append((method.upper(), path))
    check("the description names routes that answer with rendered fields", len(found) > 8
          and ("POST", "/api/v2/dags/{dag_id}/clearTaskInstances") in found, found)
    open_to = []
    for method, path in found:
        url = path.replace("{dag_id}", "plain").replace("{dag_run_id}", "by_operate").replace("{task_id}", "one")
        url = re.sub(r"\{[^}]+\}", "0", url)
        status, _ = call(method, url, without_claim, {"dry_run": True} if method != "GET" else None)
        # 422: Airflow reads the request before it asks who may; such an answer carries nothing.
        if status not in (403, 422):
            open_to.append(f"{method} {path} {status}")
    check("without the claim, none of them answers", not open_to, open_to)


def group_roles():
    read, operate = token(op="read"), token(op="operate")
    rendered = token(read_extra=["rendered"])
    for path in ("/api/v2/connections", "/api/v2/connections/x", "/api/v2/variables", "/api/v2/variables/x", "/api/v2/config"):
        for name, value in (("read", read), ("operate", operate)):
            status, _ = call("GET", path, value)
            check(f"{name} is refused: GET {path}", status == 403, status)
    for method, path in (("POST", "/api/v2/connections"), ("POST", "/api/v2/variables"), ("PATCH", "/api/v2/variables/x"),
                         ("DELETE", "/api/v2/dags/plain"), ("POST", "/api/v2/pools"), ("POST", "/api/v2/backfills"),
                         ("PATCH", "/api/v2/dags/plain/dagRuns/x"), ("PATCH", "/api/v2/dags/plain/dagRuns/x/taskInstances/one"),
                         ("PUT", "/api/v2/parseDagFile/x"), ("PATCH", "/api/v2/dags")):
        status, body = call(method, path, operate)
        check(f"operate is refused: {method} {path}", status == 403 and b"Not an allowed operation" in body, (status, body[:100]))
    base = "/api/v2/dags/plain/dagRuns"
    clears = (("clear run", "POST", f"{base}/by_operate/clear"), ("clear tasks", "POST", "/api/v2/dags/plain/clearTaskInstances"))
    for name, run in (("read", read), ("operate", operate)):
        want = name == "operate"
        for what, method, path, body in (
            ("pause", "PATCH", "/api/v2/dags/plain", {"is_paused": True}),
            ("trigger", "POST", base, {"dag_run_id": f"by_{name}", "logical_date": None}),
        ):
            status, answer = call(method, path, run, body)
            check(f"{name} {what}: {'done' if want else 'refused'}", (status == 200) == want and (want or status == 403), (status, answer[:200]))
    for what, method, path in clears:
        status, answer = call(method, path, token(op="read", read_extra=["rendered"]), {"dry_run": True})
        check(f"read {what}: refused", status == 403, (status, answer[:200]))
        status, answer = call(method, path, operate, {"dry_run": True})
        check(f"operate {what} without the claim: refused", status == 403 and b"rendered_fields" not in answer, (status, answer[:200]))
        status, answer = call(method, path, rendered, {"dry_run": True, "only_failed": False})
        check(f"operate {what} with the claim: done", status == 200 and b"rendered_fields" in answer, (status, answer[:200]))
    answers_with_task_instances(operate)
    for extra, path in (("xcom", f"{base}/by_operate/taskInstances/one/xcomEntries"), ("source", "/api/v2/dagSources/plain"),
                        ("rendered", f"{base}/by_operate/taskInstances"), ("logs", f"{base}/by_operate/taskInstances/one/logs/1")):
        status, _ = call("GET", path, operate)
        check(f"without the claim: {extra} refused", status == 403, status)
        status, _ = call("GET", path, token(read_extra=[extra]))
        check(f"with the claim: {extra} passes", status not in (401, 403), status)


def gate(module, method, path, value=None, cookie=None):
    headers = [(b"authorization", f"Bearer {value}".encode())] if value else []
    if cookie:
        headers.append((b"cookie", f"_token={cookie}".encode()))
    return module.Gate(None)._refusal({"type": "http", "method": method, "path": path, "headers": headers})


def websocket(module):
    sent, passed = [], []

    async def app(scope, receive, send):
        passed.append(1)

    async def send(message):
        sent.append(message["type"])

    asyncio.run(module.Gate(app)({"type": "websocket", "path": "/x", "headers": []}, None, send))
    return bool(passed)


def group_rules():
    from airflow.utils.sqlalchemy import ExecutorConfigType

    real = load("auth_manager")
    good = token()

    def rule(name, old, new, admits):
        check(f"refused: {name}", not admits(real))
        check(f"removed, then accepted: {name}", admits(load("auth_manager", old, new)))

    for label, method, path in (("a write that is not listed", "DELETE", "/api/v2/dags/plain"),
                                ("marking a task", "PATCH", "/api/v2/dags/plain/dagRuns/x/taskInstances/one")):
        rule(label, 'return 403, "Not an allowed operation"', "return None",
             lambda m, method=method, path=path: gate(m, method, path, good) is None)
    run = "/api/v2/dags/plain/dagRuns/x"
    refused = {
        "mark state": [("PATCH", "/api/v2/dags/plain/dagRuns"), ("PATCH", run), ("PATCH", f"{run}/taskInstances"),
                       ("PATCH", f"{run}/taskInstances/one"), ("PATCH", f"{run}/taskInstances/one/0/dry_run"),
                       ("PATCH", f"{run}/taskGroupInstances/g")],
        "backfill": [("POST", "/api/v2/backfills"), ("POST", "/api/v2/backfills/dry_run"), ("PUT", "/api/v2/backfills/1/cancel")],
    }
    named = {action for action, may, _, _, _ in real.ROLE_TABLE if not may}
    check("the refused rows of the role table are the tested ones", named == set(refused), named)
    for action, requests in refused.items():
        for method, path in requests:
            rule(f"{action}: {method} {path}", f'("{action}", REFUSED', f'("{action}", ALLOWED',
                 lambda m, method=method, path=path: gate(m, method, path, good) is None)
    for path in ("/api/v2/version/x", "/api/v2/monitor/healthz", "/api/v2/monitor/health/x"):
        rule(f"without a token: {path}", "(reading and path in PUBLIC)", "(reading and path.startswith(tuple(PUBLIC)))",
             lambda m, path=path: gate(m, "GET", path) is None)
    for path in ("/api/v2/dags/plain/clearTaskInstances", f"{run}/clear"):
        rule(f"a clear without the rendered claim: {path}", 'if claim and claim not in claims.get("read_extra", []):', "if False:",
             lambda m, path=path: gate(m, "POST", path, good) is None)
        check(f"a clear with the rendered claim: {path}", gate(real, "POST", path, token(read_extra=["rendered"])) is None)
    for path in ("/auth/token", "/ui/config", "/docs", "/api/v2/auth/login"):
        rule(f"not served: {path}", "if not path.startswith(API) or PAGES.fullmatch(path):", "if False:",
             lambda m, path=path: gate(m, "GET", path, good) is None)
    rule("execution documentation without a token", "and not PAGES.fullmatch(path)) or", ") or",
         lambda m: gate(m, "GET", "/execution/docs") is None)
    rule("a websocket", 'return await send({"type": "websocket.close", "code": 1008})',
         "return await self.app(scope, receive, send)", websocket)

    def user(module, op="operate", extra=()):
        return module.EgretUser("u", op, frozenset(extra))

    for kind in ("connection", "variable", "configuration"):
        head = f"def is_authorized_{kind}(self, *, method, user, details=None):\n        return "
        rule(f"{kind} to everyone", head + "False", head + "True",
             lambda m, kind=kind: getattr(m.EgretAuthManager(), f"is_authorized_{kind}")(method="GET", user=user(m)))
    rule("a write by a read token", 'return user.op == "operate" and (part, method) in OPERATE', "return True",
         lambda m: m.EgretAuthManager().is_authorized_dag(method="PUT", user=user(m, "read")))
    rule("a part of a Dag without its claim", "return CLAIMED[part] in user.read_extra", "return True",
         lambda m: m.EgretAuthManager().is_authorized_dag(method="GET", user=user(m), access_entity="XCOM"))
    rule("a part of a Dag that is not known", "return part in READABLE", "return True",
         lambda m: m.EgretAuthManager().is_authorized_dag(method="GET", user=user(m), access_entity="NEW"))

    def initialises(module):
        try:
            module.EgretAuthManager().init()
            return True
        except Exception:
            return False

    check("the auth manager starts with the block installed", initialises(real))
    block = ExecutorConfigType.result_processor
    ExecutorConfigType.result_processor = None
    rule("an API server without the executor_config block", "if not executor_config.installed():", "if False:", initialises)
    ExecutorConfigType.result_processor = block


if __name__ == "__main__":
    globals()[f"group_{sys.argv[1]}"]()
    sys.exit(1 if failures else 0)
