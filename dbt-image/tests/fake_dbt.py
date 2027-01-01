"""A stand-in for `python -m dbt.cli.main` (EGRET_DBT_COMMAND): behaviour comes from the argv."""
import json
import os
import signal
import sys
import time

argv = sys.argv[1:]


def log(msg, level="info"):
    print(json.dumps({"info": {"msg": msg, "level": level, "ts": "2026-12-04T00:00:00Z"}}),
          flush=True)


def opt(name):
    return argv[argv.index(name) + 1] if name in argv else None


log("ARGV " + json.dumps(argv))
log("TOKEN_SEEN " + str("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN" in os.environ))
log("PLAIN_TOKEN_SEEN " + str("EGRET_ENGINE_TOKEN" in os.environ))
log("SESSION_TOKEN_SEEN " + str("EGRET_DBT_TOKEN" in os.environ))
log("ENV " + json.dumps({k: os.environ.get(k) for k in ("PATH", "LD_PRELOAD", "PYTHONPATH", "MY_VAR")}))
log("TOKEN_IS_FORGED " + str(os.environ.get("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN") == "forged"))
if "leak" in (argv[argv.index("--select") + 1] if "--select" in argv else ""):
    log("LEAK " + os.environ.get("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN", ""))
prof = os.path.join(opt("--profiles-dir"), "profiles.yml")
log("PROFILE " + open(prof).read())
if "srleak" in (argv[argv.index("--select") + 1] if "--select" in argv else ""):
    # what a macro could do: read the token file the profile points at, print it and keep it in target/
    import re
    tf = re.search(r'"openid_token_file": "([^"]+)"', open(prof).read()).group(1)
    tok = open(tf).read()
    log("SR_TOKEN " + tok)
    log("SR_TOKEN_FILE_MODE " + oct(os.stat(tf).st_mode & 0o777))
    os.makedirs(os.path.join(opt("--project-dir"), "target"), exist_ok=True)
    with open(os.path.join(opt("--project-dir"), "target", "run_results.json"), "w") as f:
        f.write(json.dumps({"results": [], "leak": tok}))
    sys.exit(0)
log("a plain text line that is not json") if False else None
select = opt("--select") or ""
if "noise" in select:
    # what a real run prints: dbt's deprecated-version note (code Z050), trino's keyring INFO line,
    # and lines that must survive (a project deprecation warning, a trino warning).
    print(json.dumps({"info": {"msg": "This version of dbt is deprecated", "level": "info",
                               "code": "Z050"}}), flush=True)
    print("INFO:trino.auth:keyring module not found. OAuth2 token will not be stored in keyring.",
          flush=True)
    print(json.dumps({"info": {"msg": "[WARNING]: project deprecation", "level": "warn",
                               "code": "D000"}}), flush=True)
    print("WARNING:trino.auth:something real", flush=True)
if "sleep" in select:
    signal.signal(signal.SIGINT, lambda *a: (log("interrupted", "warn"), sys.exit(130)))
    log("sleeping")
    time.sleep(60)
if "tb_int" in select or "tb_other" in select:
    # what real dbt does on SIGINT: one MainStackTrace (Z003) event with the whole traceback
    last = "KeyboardInterrupt" if "tb_int" in select else "ValueError: bad model"

    def on_int(*a):
        tb = ("Traceback (most recent call last):\n  File \"dbt/task/runnable.py\", line 343, "
              "in run_queue\n    self.job_queue.join()\n" + last + "\n")
        print(json.dumps({"info": {"msg": tb, "level": "error", "code": "Z003",
                                   "name": "MainStackTrace"}}), flush=True)
        sys.exit(2)
    signal.signal(signal.SIGINT, on_int)
    log("sleeping")
    time.sleep(60)
if "slow_int" in select:
    # like dbt while it cancels its queries: another SIGINT lands in the middle of that
    def cancelling(*a):
        log("interrupted", "warn")
        time.sleep(1.5)
        sys.exit(130)
    signal.signal(signal.SIGINT, cancelling)
    log("sleeping")
    time.sleep(60)
if "ignore_int" in select:
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    log("sleeping")
    time.sleep(60)
if "fail" in select:
    log("boom", "error")
    sys.exit(2)
target = os.path.join(opt("--project-dir"), "target")
os.makedirs(target, exist_ok=True)
with open(os.path.join(target, "run_results.json"), "w") as f:
    json.dump({"results": [
        {"unique_id": "model.shop.orders", "status": "success", "execution_time": 1.5,
         "message": "CREATE TABLE (3 rows)", "adapter_response": {"rows_affected": 3},
         "compiled_code": "select 1"},
        {"unique_id": "test.shop.not_null_orders_id.abc123", "status": "fail",
         "execution_time": 0.2, "message": "Got 1 result", "adapter_response": {}},
        {"unique_id": "model.shop.late", "status": "skipped", "execution_time": 0,
         "message": None, "adapter_response": {}},
    ]}, f)
log("done")
