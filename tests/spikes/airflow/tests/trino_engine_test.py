#!/usr/bin/env python3
"""K-4: what the A0 Trino refuses, against a real Trino on this machine (no cluster).

    trino_engine_test.py                 the checks
    trino_engine_test.py --mutations     also: take out each refusal and see its check go red

Tokens come from the broker's own code (broker/identity.py). Every refusal has a positive
control beside it. Uses one Trino container at a time (4 GB, 127.0.0.1:18443 and :18080).
"""
from __future__ import annotations

import json
import shutil
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "broker"), str(ROOT / "lib")]

import jwt  # noqa: E402

import identity  # noqa: E402
from trino_query import ask, rest, verdict  # noqa: E402

NAME, HTTPS, HTTP = "egret-a0-trino-test", "https://127.0.0.1:18443", "http://127.0.0.1:18080"
PROD, STAGING = "svc_dbt_shop_prod", "svc_dbt_shop_staging"
ETC = ROOT / "manifests" / "trino" / "etc"


def sh(script: str, *args: str) -> None:
    subprocess.run(["bash", "-euc", f'. "{ROOT}/lib/trino.sh"; {script}', "bash", *args], check=True)


class Keys:
    def __init__(self, folder: Path):
        for name in ("engine", "other"):
            subprocess.run(["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048",
                            "-out", folder / f"{name}.pem"], check=True, capture_output=True)
        self.engine, self.other = ((folder / f"{n}.pem").read_text() for n in ("engine", "other"))

    def token(self, environment: str = "shop-prod", lifetime: int = 300) -> str:
        gate = identity.Gate(jwks={"keys": []}, issuer="", audience="", running=None, audit=None,
                             namespaces={"ns": environment}, engine_key=self.engine, engine_lifetime=lifetime)
        return gate.engine_token("ns", identity.WORKER, environment)["token"]

    def forged(self, key: str | None = None, **changes) -> str:
        now = int(time.time())
        claims = {"sub": PROD, "aud": "trino", "iss": "egret-broker", "iat": now, "exp": now + 300, **changes}
        return jwt.encode(claims, key or self.engine, algorithm="RS256")


def checks(keys: Keys, ca: str) -> dict[str, tuple[str, str]]:
    """name -> (wanted, got)."""
    admin = keys.forged(sub="admin")
    prod, staging = keys.token("shop-prod"), keys.token("shop-staging")
    out: dict[str, tuple[str, str]] = {}

    def run(token, sql, user=None, base=HTTPS):
        return ask(base, token, sql, ca, user)

    def check(name, wanted, token, sql="SELECT 1", **kw):
        out[name] = (wanted, verdict(run(token, sql, **kw)))

    for schema in ("shop_prod", "shop_staging"):
        check(f"seed_{schema}", "ok", admin, f"CREATE SCHEMA IF NOT EXISTS memory.{schema}")
        check(f"seed_table_{schema}", "ok", admin, f"CREATE TABLE IF NOT EXISTS memory.{schema}.seed AS SELECT 1 x")

    check("good_token_control", "ok", prod)
    check("no_token", "401", None)
    check("key_of_someone_else", "401", keys.forged(keys.other))
    check("expired_token", "401", keys.forged(exp=int(time.time()) - 5))
    check("wrong_issuer", "401", keys.forged(iss="someone-else"))
    check("wrong_audience", "401", keys.forged(aud="starrocks"))
    out["plain_http_with_a_user_name"] = ("refused", "refused" if verdict(run(None, "SELECT 1", user=PROD, base=HTTP))
                                          in ("401", "403") else "accepted")
    out["current_user"] = (PROD, str((run(prod, "SELECT current_user").get("rows") or [[None]])[0][0]))

    for mine, token, own, other in (("prod", prod, "shop_prod", "shop_staging"),
                                    ("staging", staging, "shop_staging", "shop_prod")):
        check(f"{mine}_reads_own", "ok", token, f"SELECT * FROM memory.{own}.seed")
        check(f"{mine}_writes_own", "ok", token, f"INSERT INTO memory.{own}.seed VALUES 2")
        check(f"{mine}_cannot_make_a_schema", "PERMISSION_DENIED", token, f"CREATE SCHEMA memory.planted_{mine}")
        check(f"{mine}_cannot_read_other", "PERMISSION_DENIED", token, f"SELECT * FROM memory.{other}.seed")
        check(f"{mine}_cannot_write_other", "PERMISSION_DENIED", token, f"INSERT INTO memory.{other}.seed VALUES 3")
        check(f"{mine}_cannot_create_in_other", "PERMISSION_DENIED", token,
              f"CREATE TABLE memory.{other}.planted_{mine} AS SELECT 1 x")

    acting = run(staging, "SELECT current_user", user=PROD)
    out["cannot_act_as_the_other_user"] = ("refused", "refused" if "impersonate" in str(acting.get("message"))
                                           else verdict(acting))
    check("unknown_user_runs_nothing", "PERMISSION_DENIED", keys.forged(sub="svc_dbt_shop_dev"))
    check("unknown_user_reads_nothing", "PERMISSION_DENIED", keys.forged(sub="svc_dbt_shop_dev"),
          "SELECT * FROM memory.shop_prod.seed")
    check("query_history_table_is_closed", "PERMISSION_DENIED", staging, "SELECT * FROM system.runtime.queries")
    run(prod, "SELECT 4242")
    _, listed = rest(HTTPS, admin, ca, "GET", "/v1/query")
    theirs = [q["queryId"] for q in listed or [] if q["session"]["user"] == PROD]
    _, seen = rest(HTTPS, staging, ca, "GET", "/v1/query")
    out["control_admin_sees_queries_of_prod"] = ("yes", "yes" if theirs else "no")
    out["sees_no_queries_of_others"] = ("0", str(sum(q["session"]["user"] != STAGING for q in seen or [])))
    code, _ = rest(HTTPS, staging, ca, "DELETE", f"/v1/query/{(theirs or ['none'])[-1]}")
    out["cannot_kill_a_query_of_the_other"] = ("403", str(code))
    out.update(outlives(keys, ca))
    return out


def outlives(keys: Keys, ca: str) -> dict[str, tuple[str, str]]:
    """What the long runs rest on: a statement already accepted is polled by its own address,
    which carries a secret of its own, so only a new statement meets the token's expiry."""
    token = keys.forged(exp=int(time.time()) + 4)
    context = ssl.create_default_context(cafile=ca)

    def fetch(url, bearer=None, body=None):
        headers = {"Authorization": f"Bearer {bearer}"} if bearer else {}
        try:
            with urllib.request.urlopen(urllib.request.Request(url, data=body, headers=headers),
                                        context=context, timeout=60) as response:
                return response.status, json.load(response)
        except urllib.error.HTTPError as exc:
            return exc.code, {}

    sql = ("WITH FUNCTION nap(s double) RETURNS bigint LANGUAGE PYTHON NOT DETERMINISTIC WITH (handler = 'f') "
           "AS $$\nimport time\ndef f(s):\n    time.sleep(s)\n    return 1\n$$ "
           "SELECT sum(nap(3)) FROM UNNEST(sequence(1, 4)) t(i)")
    _, answer = fetch(HTTPS + "/v1/statement", token, sql.encode())
    first, rows, statuses = answer.get("nextUri"), [], set()
    url = first
    while url:
        # No token at all on the polls.
        status, answer = fetch(url)
        statuses.add(status)
        rows += answer.get("data", [])
        url = answer.get("nextUri")
    expired_again, _ = fetch(HTTPS + "/v1/statement", token, b"SELECT 1")
    guessed = fetch(first.rsplit("/", 2)[0] + "/wrong-slug/0")[0] if first else None
    return {
        "a_running_statement_is_polled_without_a_token": ("[200] [[4]]", f"{sorted(statuses)} {rows}"),
        "control_a_new_statement_meets_the_expiry": ("401", str(expired_again)),
        "a_wrong_address_of_a_statement_is_refused": ("404", str(guessed)),
    }


def start(files: Path, etc: Path, ca: str, keys: Keys) -> None:
    subprocess.run(["docker", "rm", "-f", "-v", NAME], capture_output=True)
    sh('trino_start "$1" "$2" "$3" -p 127.0.0.1:18443:8443 -p 127.0.0.1:18080:8080; trino_wait "$1"',
       NAME, str(files), str(etc))
    for _ in range(30):
        try:
            if verdict(ask(HTTPS, keys.forged(sub="admin"), "SELECT 1", ca)) in ("ok", "401"):
                return
        except OSError:
            pass
        time.sleep(2)
    raise SystemExit("Trino did not answer")


# (what is taken out, file, old, new, the checks of which at least one must go red)
MUTATIONS = [
    ("which key signs", "config.properties", "jwt.key-file=/etc/trino/auth/engine.pub.pem",
     "jwt.key-file=/etc/trino/auth/other.pub.pem", ["key_of_someone_else"]),
    ("required issuer", "config.properties", "http-server.authentication.jwt.required-issuer=egret-broker\n", "",
     ["wrong_issuer"]),
    ("required audience", "config.properties", "http-server.authentication.jwt.required-audience=trino\n", "",
     ["wrong_audience"]),
    ("HTTPS only", "config.properties", "http-server.http.port=8080\n",
     "http-server.http.port=8080\nhttp-server.authentication.allow-insecure-over-http=true\n",
     ["plain_http_with_a_user_name"]),
    ("own schema only", "rules.json", '{"privileges": []}',
     '{"privileges": ["SELECT", "INSERT", "OWNERSHIP"]}',
     ["prod_cannot_read_other", "staging_cannot_read_other"]),
    ("own schema to create in", "rules.json", '{"owner": false}', '{"owner": true}',
     ["prod_cannot_make_a_schema", "staging_cannot_make_a_schema"]),
    ("known users only", "rules.json", '{"user": "svc_dbt_shop_(prod|staging)", "allow": ["execute"]}',
     '{"allow": ["execute"]}', ["unknown_user_runs_nothing"]),
    ("system tables closed", "rules.json", "information_schema|jdbc|metadata",
     "information_schema|jdbc|metadata|runtime", ["query_history_table_is_closed"]),
    ("no impersonation", "rules.json", '"impersonation": []',
     '"impersonation": [{"original_user": ".*", "new_user": ".*"}]', ["cannot_act_as_the_other_user"]),
    ("other users' queries", "rules.json", '"allow": ["execute"]}', '"allow": ["execute", "view", "kill"]}',
     ["sees_no_queries_of_others", "cannot_kill_a_query_of_the_other"]),
]


def main() -> int:
    work = Path(tempfile.mkdtemp(prefix="a0-trino-"))
    failed = 0
    try:
        keys = Keys(work)
        sh('trino_files "$1" "$2"', str(work / "files"), str(work / "engine.pem"))
        subprocess.run(["openssl", "pkey", "-in", work / "other.pem", "-pubout", "-out",
                        work / "files/auth/other.pub.pem"], check=True)
        (work / "files/auth/other.pub.pem").chmod(0o644)
        ca = str(work / "files/ca.crt")
        start(work / "files", ETC, ca, keys)
        clean = checks(keys, ca)
        for name, (wanted, got) in clean.items():
            print(f"{'PASS' if wanted == got else 'FAIL'}  {name} (wanted {wanted}, got {got})")
            failed += wanted != got
        print(f"{len(clean) - failed}/{len(clean)} checks passed")
        if "--mutations" in sys.argv and not failed:
            survived = 0
            for what, file, old, new, expected in MUTATIONS:
                etc = work / "etc"
                shutil.rmtree(etc, ignore_errors=True)
                shutil.copytree(ETC, etc)
                text = (etc / file).read_text()
                if text.count(old) < 1:
                    print(f"BROKEN    {what}: text not found")
                    survived += 1
                    continue
                (etc / file).write_text(text.replace(old, new))
                start(work / "files", etc, ca, keys)
                got = checks(keys, ca)
                red = sorted(n for n, (w, g) in got.items() if w != g)
                caught = set(expected) <= set(red)
                print(f"{'RED ' if caught else 'SURVIVED'}  {what}: red = {', '.join(red) or 'none'}")
                survived += not caught
            print(f"{len(MUTATIONS) - survived}/{len(MUTATIONS)} mutations caught")
            failed += survived
    finally:
        subprocess.run(["docker", "rm", "-f", "-v", NAME], capture_output=True)
        shutil.rmtree(work, ignore_errors=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
