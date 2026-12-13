"""Allowlist, profile, invocations (subprocess), preview/compile (fake dbtRunner), manifest."""
import json
import os
import sys
import tempfile
import threading
import time
import types
import unittest

HERE = os.path.dirname(__file__)
os.environ["EGRET_DBT_COMMAND"] = json.dumps([sys.executable, os.path.join(HERE, "fake_dbt.py")])

from egret_dbt_server import manifest, profile  # noqa: E402
from egret_dbt_server.argv import build_argv  # noqa: E402
from egret_dbt_server.errors import ApiError  # noqa: E402
from tests.test_server import Base, TOKEN  # noqa: E402

ENGINE = {"host": "trino.example.test", "port": 8443, "http_scheme": "https", "user": "ann",
          "catalog": "dev", "schema": "dbt_ann_abc123", "token": "jwt-" + "z" * 40,
          "verify": True, "tls_cert": None}
ID1 = "11111111-1111-1111-1111-111111111111"
ID2 = "22222222-2222-2222-2222-222222222222"


class Allowlist(unittest.TestCase):
    def test_shared_cases(self):
        cases = json.load(open(os.path.join(HERE, "argv_cases.json")))
        for c in cases:
            with self.subTest(c=c):
                if c.get("error"):
                    with self.assertRaises(ApiError) as e:
                        build_argv(c["command"], c.get("select"), c.get("flags"))
                    self.assertEqual(e.exception.status, 400)
                else:
                    self.assertEqual(build_argv(c["command"], c.get("select"), c.get("flags")),
                                     c["argv"])

    def test_a_trailing_newline_is_not_allowed(self):
        # `$` matches before a final "\n"; the Rust mirror refuses it, so Python must too.
        for sel in ["model\n", "a\n", "\n"]:
            with self.assertRaises(ApiError, msg=repr(sel)):
                build_argv("build", sel)
        with self.assertRaises(ApiError):
            build_argv("build", None, {"exclude": "b\n"})

    def test_no_option_can_be_smuggled(self):
        for sel in ["a -x", "a --target prod", "a;b", "a|b", "a`b`", "a&&b", "a\tb", "a\x00b"]:
            with self.assertRaises(ApiError, msg=sel):
                build_argv("build", sel)


class Engine(unittest.TestCase):
    def test_jinja_and_yaml_injection_in_profile_values_is_refused(self):
        for key, val in [("host", "x{{ 1 }}"), ("host", "a b"), ("user", "{% set %}"),
                         ("catalog", "c\nd"), ("schema", "s: t"), ("user", "a'b")]:
            e = dict(ENGINE, **{key: val})
            with self.assertRaises(ApiError, msg=(key, val)):
                profile.parse_engine(e)

    def test_profile_has_no_token_and_is_private(self):
        tmp = tempfile.mkdtemp()
        with profile.ProfileDir(tmp, profile.parse_engine(ENGINE)) as pd:
            text = open(os.path.join(pd.path, "profiles.yml")).read()
            self.assertNotIn(ENGINE["token"], text)
            self.assertIn("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN", text)
            # only the secret-prefixed name: dbt refuses it in models, macros and inline SQL
            self.assertEqual(list(pd.env), ["DBT_ENV_SECRET_EGRET_ENGINE_TOKEN"])
            self.assertNotIn("'EGRET_ENGINE_TOKEN'", text)
            self.assertEqual(os.stat(pd.path).st_mode & 0o777, 0o700)
            p = pd.path
        self.assertFalse(os.path.exists(p))


class Redaction(unittest.TestCase):
    def test_read_results_never_returns_the_token(self):
        from egret_dbt_server.invocations import read_results
        tmp = tempfile.mkdtemp()
        os.makedirs(os.path.join(tmp, "target"))
        tok = ENGINE["token"]
        with open(os.path.join(tmp, "target", "run_results.json"), "w") as f:
            json.dump({"results": [{
                "unique_id": "model.p.m", "status": "success", "execution_time": 1,
                "message": f"error near {tok}", "adapter_response": {},
                "compiled_code": f"select '{tok}' as t"}]}, f)
        out = read_results(tmp, 0, tok)
        self.assertNotIn(tok, json.dumps(out))
        self.assertEqual(out[0]["compiled_sql"], "select '***' as t")
        self.assertEqual(out[0]["message"], "error near ***")
        # without a secret nothing changes (and a missing message stays None)
        self.assertEqual(read_results(tmp, 0)[0]["compiled_sql"], f"select '{tok}' as t")

    def test_redact_deep_covers_nested_values(self):
        got = profile.redact_deep({"a": ["x-T-y", ("T", 3)], "b": {"c": "T"}, "d": 1}, "T")
        self.assertEqual(got, {"a": ["x-***-y", ("***", 3)], "b": {"c": "***"}, "d": 1})

    @unittest.skipUnless(__import__("importlib").util.find_spec("dbt"), "dbt is not installed")
    def test_real_dbt_refuses_the_token_in_user_sql(self):
        """The point of the DBT_ENV_SECRET_ name, against the real dbt (skipped without it)."""
        import subprocess
        ws = tempfile.mkdtemp()
        proj = os.path.join(ws, "proj")
        os.makedirs(proj)
        with open(os.path.join(proj, "dbt_project.yml"), "w") as f:
            f.write("name: t\nversion: '1.0'\nprofile: egret\n")
        with profile.ProfileDir(ws, profile.parse_engine(ENGINE)) as pd:
            env = dict(os.environ, **pd.env)
            for name in ("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN", "EGRET_ENGINE_TOKEN"):
                p = subprocess.run(
                    [sys.executable, "-m", "dbt.cli.main", "compile", "--inline",
                     "select '{{ env_var(\"" + name + "\") }}'", "--project-dir", proj,
                     "--profiles-dir", pd.path, "--profile", profile.PROFILE_NAME,
                     "--target", profile.TARGET, "--no-use-colors"],
                    env=env, capture_output=True, text=True, timeout=120)
                out = p.stdout + p.stderr
                self.assertNotIn(ENGINE["token"], out)
                self.assertNotEqual(p.returncode, 0, name)
                if name.startswith("DBT_ENV_SECRET"):
                    self.assertIn("Secret env vars are allowed only in profiles.yml", out)


class Invocations(Base):
    def setUp(self):
        super().setUp()
        self.init()

    def start(self, id_, command="build", select=None, flags=None, deadline=60):
        body = {"id": id_, "command": command, "engine": ENGINE, "deadline_s": deadline}
        if select is not None:
            body["select"] = select
        if flags is not None:
            body["flags"] = flags
        return self.call("POST", "/invocations", body)

    def wait(self, id_, after=0, timeout=20):
        end = time.time() + timeout
        while time.time() < end:
            s, b = self.call("GET", f"/invocations/{id_}?after={after}")
            self.assertEqual(s, 200, b)
            if b["status"] != "running":
                return b
            time.sleep(0.1)
        self.fail("invocation did not finish")

    def until_line(self, id_, text, timeout=15):
        end = time.time() + timeout
        while time.time() < end:
            s, b = self.call("GET", f"/invocations/{id_}")
            if text in [l["message"] for l in b["lines"]]:
                return
            time.sleep(0.1)
        self.fail(f"no log line {text!r}")

    def test_known_banners_are_dropped_and_real_warnings_kept(self):
        self.start(ID1, "run", "noise")
        d = self.wait(ID1)
        msgs = [l["message"] for l in d["lines"]]
        self.assertFalse([m for m in msgs if "deprecated" in m and "version" in m], msgs)
        self.assertFalse([m for m in msgs if "keyring" in m], msgs)
        self.assertIn("[WARNING]: project deprecation", msgs)
        self.assertIn("WARNING:trino.auth:something real", msgs)
        self.assertEqual([l["level"] for l in d["lines"] if "project deprecation" in l["message"]],
                         ["warn"])

    def test_success_runs_with_server_owned_options_and_returns_results(self):
        s, b = self.start(ID1, "run", "+orders", {"full_refresh": True, "threads": 2})
        self.assertEqual((s, b["status"]), (200, "running"))
        self.assertEqual(b["argv"], ["run", "--select", "+orders", "--full-refresh", "--threads", "2"])
        d = self.wait(ID1)
        self.assertEqual(d["status"], "success")
        self.assertEqual(d["summary"], {"success": 1, "error": 0, "skipped": 1, "warn": 0,
                                        "pass": 0, "fail": 1})
        self.assertEqual([r["resource_type"] for r in d["results"]], ["model", "test", "model"])
        self.assertEqual(d["results"][0]["rows_affected"], 3)
        self.assertEqual(d["results"][1]["name"], "not_null_orders_id")
        self.assertRegex(d["git_sha"], "^[0-9a-f]{40}$")
        msgs = {l["message"].split(" ", 1)[0]: l["message"] for l in d["lines"]}
        argv = json.loads(msgs["ARGV"][5:])
        for opt in ("--project-dir", "--profiles-dir", "--profile", "--target"):
            self.assertEqual(argv.count(opt), 1, opt)
        self.assertEqual(argv[argv.index("--profile") + 1], "egret")
        self.assertEqual(argv[argv.index("--target") + 1], "dev")
        # the engine token reaches dbt, the session bearer never does, and the token is not logged
        self.assertEqual(msgs["TOKEN_SEEN"], "TOKEN_SEEN True")
        self.assertEqual(msgs["SESSION_TOKEN_SEEN"], "SESSION_TOKEN_SEEN False")
        self.assertEqual(msgs["PLAIN_TOKEN_SEEN"], "PLAIN_TOKEN_SEEN False")
        self.assertNotIn(ENGINE["token"], json.dumps(d))

    def test_defer_needs_a_staged_state_and_then_adds_defer_and_state_to_argv(self):
        def argv_of(d):
            msgs = {l["message"].split(" ", 1)[0]: l["message"] for l in d["lines"]}
            return json.loads(msgs["ARGV"][5:])

        body = {"id": ID1, "command": "build", "engine": ENGINE, "deadline_s": 60, "defer": True}
        s, b = self.call("POST", "/invocations", body)
        self.assertEqual((s, b["code"]), (409, "no_deferral_state"))
        self.assertEqual(self.call("GET", f"/invocations/{ID1}")[0], 404)

        s, b = self.call("PUT", "/defer-state", {"manifest": {"nodes": {}}, "run_id": ID2})
        self.assertEqual((s, b["staged"]), (200, True))
        s, b = self.call("PUT", "/defer-state", {"manifest": "nope"})
        self.assertEqual(s, 400)

        self.call("POST", "/invocations", body)
        argv = argv_of(self.wait(ID1))
        i = argv.index("--defer")
        self.assertEqual(argv[i + 1], "--state")
        self.assertTrue(argv[i + 2].endswith("defer-state"), argv)
        # seed is not a deferrable command
        self.call("POST", "/invocations", dict(body, id=ID2, command="seed"))
        self.assertNotIn("--defer", argv_of(self.wait(ID2)))

        self.assertIn(self.call("DELETE", "/defer-state")[0], (200, 204))
        s, b = self.call("POST", "/invocations", dict(body, id="33333333-3333-3333-3333-333333333333"))
        self.assertEqual((s, b["code"]), (409, "no_deferral_state"))

    def test_injection_attempts_never_start_a_process(self):
        for body in [{"command": "run", "select": "a --profiles-dir /etc"},
                     {"command": "run", "flags": {"profiles_dir": "/etc"}},
                     {"command": "run", "flags": {"target": "prod"}},
                     {"command": "bash -c id"}]:
            body = dict(body, id=ID1, engine=ENGINE, deadline_s=60)
            s, b = self.call("POST", "/invocations", body)
            self.assertEqual(s, 400, body)
        self.assertEqual(self.call("GET", f"/invocations/{ID1}")[0], 404)

    def test_failure_is_an_error_status_with_logs(self):
        self.start(ID1, "build", "fail")
        d = self.wait(ID1)
        self.assertEqual((d["status"], d["exit_code"]), ("error", 2))
        self.assertIn("boom", [l["message"] for l in d["lines"]])
        self.assertEqual([l["level"] for l in d["lines"] if l["message"] == "boom"], ["error"])

    def test_logs_resume_after_seq(self):
        self.start(ID1)
        d = self.wait(ID1)
        seqs = [l["seq"] for l in d["lines"]]
        self.assertEqual(seqs, list(range(1, len(seqs) + 1)))
        mid = seqs[2]
        s, tail = self.call("GET", f"/invocations/{ID1}?after={mid}")
        self.assertEqual([l["seq"] for l in tail["lines"]], [x for x in seqs if x > mid])
        self.assertEqual(tail["last_seq"], seqs[-1])

    def test_one_at_a_time_and_cancel_stops_the_process(self):
        self.start(ID1, "build", "sleep")
        self.until_line(ID1, "sleeping")
        s, b = self.start(ID2)
        self.assertEqual((s, b["code"]), (409, "session_busy"))
        s, b = self.call("POST", "/preview", {"sql": "select 1", "engine": ENGINE})
        self.assertEqual((s, b["code"]), (409, "session_busy"))
        s, c = self.call("POST", f"/invocations/{ID1}/cancel", {})
        self.assertEqual((s, c["status"]), (200, "cancelled"))
        self.assertIn("interrupted", [l["message"] for l in c["lines"]])
        # the gate is free again
        self.assertEqual(self.start(ID2)[0], 200)
        self.assertEqual(self.wait(ID2)["status"], "success")

    def test_cancel_escalates_when_dbt_ignores_sigint(self):
        self.start(ID1, "build", "ignore_int")
        self.until_line(ID1, "sleeping")
        t0 = time.time()
        s, c = self.call("POST", f"/invocations/{ID1}/cancel", {})
        self.assertEqual(c["status"], "cancelled")
        self.assertLess(time.time() - t0, 20)

    def test_deadline_stops_the_run_as_an_error(self):
        self.start(ID1, "build", "sleep", deadline=1)
        d = self.wait(ID1, timeout=15)
        self.assertEqual(d["status"], "error")
        self.assertIn("engine_token_ttl_s", d["error"])

    def messages(self, id_):
        return [l["message"] for l in self.call("GET", f"/invocations/{id_}")[1]["lines"]]

    def test_deadline_stop_hides_the_keyboard_interrupt_traceback(self):
        self.start(ID1, "build", "tb_int", deadline=1)
        d = self.wait(ID1, timeout=15)
        self.assertEqual(d["status"], "error")
        self.assertIn("engine_token_ttl_s", d["error"])
        log = "\n".join(self.messages(ID1))
        self.assertNotIn("Traceback", log)
        self.assertNotIn("KeyboardInterrupt", log)
        self.assertEqual(self.messages(ID1)[-1], d["error"])

    def test_deadline_stop_keeps_a_traceback_of_a_real_error(self):
        self.start(ID1, "build", "tb_other", deadline=1)
        self.wait(ID1, timeout=15)
        self.assertIn("ValueError: bad model", "\n".join(self.messages(ID1)))

    def test_keyboard_interrupt_traceback_is_kept_when_the_user_cancels(self):
        self.start(ID1, "build", "tb_int")
        self.until_line(ID1, "sleeping")
        self.call("POST", f"/invocations/{ID1}/cancel", {})
        self.assertIn("KeyboardInterrupt", "\n".join(self.messages(ID1)))

    def test_cancel_of_a_finished_run_is_a_no_op(self):
        self.start(ID1)
        self.wait(ID1)
        s, c = self.call("POST", f"/invocations/{ID1}/cancel", {})
        self.assertEqual((s, c["status"]), (200, "success"))

    def test_unknown_and_malformed_ids_are_404(self):
        self.assertEqual(self.call("GET", f"/invocations/{ID2}")[0], 404)
        self.assertEqual(self.call("GET", "/invocations/not-a-uuid")[0], 404)
        self.assertEqual(self.call("POST", f"/invocations/{ID2}/cancel", {})[0], 404)

    def test_needs_the_bearer(self):
        self.assertEqual(self.call("POST", "/invocations", {}, token=None)[0], 401)


class LogBudget(unittest.TestCase):
    def test_the_log_is_bounded_by_bytes_and_says_so_once(self):
        from egret_dbt_server import invocations as inv_mod
        inv = inv_mod.Invocation(ID1, "run", ["run"], None)
        big = "x" * inv_mod.MAX_LINE
        for _ in range(3000):  # ~24 MB of lines, far fewer than MAX_LINES
            inv.add("info", big)
        self.assertLessEqual(inv.log_bytes, inv_mod.MAX_LOG_BYTES)
        self.assertEqual(inv.log_bytes, sum(len(l["message"].encode("utf-8")) + inv_mod.LINE_OVERHEAD
                                            for l in inv.lines))
        notes = [l for l in inv.lines if "log truncated" in l["message"]]
        self.assertLessEqual(len(notes), 1)
        self.assertGreater(inv.dropped, 0)
        # the newest output is kept
        self.assertEqual(inv.lines[-1]["seq"], inv.seq)
        # seq keeps rising across the eviction, so a poller resuming with ?after= misses nothing
        seqs = [l["seq"] for l in inv.lines]
        self.assertEqual(seqs, sorted(seqs))

    def test_multibyte_text_counts_utf8_bytes_not_characters(self):
        from egret_dbt_server import invocations as inv_mod
        inv = inv_mod.Invocation(ID1, "run", ["run"], None)
        wide = "\u20ac" * inv_mod.MAX_LINE  # 3 bytes per character
        for _ in range(2000):  # ~48 MB of UTF-8; ~16M characters would pass a character count
            inv.add("info", wide)
        real = sum(len(l["message"].encode("utf-8")) + inv_mod.LINE_OVERHEAD for l in inv.lines)
        self.assertEqual(inv.log_bytes, real)
        self.assertLessEqual(real, inv_mod.MAX_LOG_BYTES)

    def test_debug_lines_are_dropped_first_once_full(self):
        from egret_dbt_server import invocations as inv_mod
        inv = inv_mod.Invocation(ID1, "run", ["run"], None)
        for _ in range(inv_mod.MAX_LINES):
            inv.add("info", "a")
        n = len(inv.lines)
        inv.add("debug", "noise")
        self.assertEqual(len(inv.lines), n)
        inv.add("info", "kept")
        self.assertEqual(inv.lines[-1]["message"], "kept")
        self.assertLessEqual(len(inv.lines), inv_mod.MAX_LINES)


class FakeTable:
    def __init__(self, names, types_, rows):
        self.column_names, self.column_types, self.rows = names, types_, rows


class Text: pass
class Number: pass
class Boolean: pass


class Preview(Base):
    def setUp(self):
        super().setUp()
        self.init()
        self.calls = []
        outer = self
        import decimal
        import datetime

        class Res:
            def __init__(s, ok, result=None, exc=None):
                s.success, s.result, s.exception = ok, result, exc

        class Runner:
            def invoke(s, args):
                outer.calls.append(args)
                if outer.fail:
                    return Res(False, exc=Exception(outer.fail))
                node = types.SimpleNamespace(compiled_code=outer.code, raw_code="r")
                n = outer.nrows
                table = FakeTable(["id", "name", "ok", "amt", "d"],
                                  [Number(), Text(), Boolean(), Number(), Text()],
                                  [[i, f"{outer.prefix}{i}", True, decimal.Decimal("1.5"),
                                    datetime.date(2026, 1, 2)] for i in range(n)])
                if args[0] == "compile":
                    r = types.SimpleNamespace(node=node)
                else:
                    r = types.SimpleNamespace(node=node, agate_table=table)
                return Res(True, types.SimpleNamespace(results=[r]))

        pkg = types.ModuleType("dbt")
        cli = types.ModuleType("dbt.cli")
        main = types.ModuleType("dbt.cli.main")
        main.dbtRunner = Runner
        self._saved = {k: sys.modules.get(k) for k in ("dbt", "dbt.cli", "dbt.cli.main")}
        sys.modules.update({"dbt": pkg, "dbt.cli": cli, "dbt.cli.main": main})
        self.fail, self.nrows = None, 3
        self.code, self.prefix = "select 1 as x /*compiled*/", "n"

    def tearDown(self):
        for k, v in self._saved.items():
            if v is None:
                sys.modules.pop(k, None)
            else:
                sys.modules[k] = v
        super().tearDown()

    def pv(self, **kw):
        return self.call("POST", "/preview", dict(engine=ENGINE, **kw))

    def test_preview_returns_columns_rows_and_compiled_sql(self):
        s, b = self.pv(sql="select 1 as x;")
        self.assertEqual(s, 200, b)
        self.assertEqual(b["columns"][0], {"name": "id", "type": "number"})
        self.assertEqual(b["columns"][1]["type"], "varchar")
        self.assertEqual(b["rows"][0], [0, "n0", True, 1.5, "2026-01-02"])
        self.assertEqual((b["row_count"], b["truncated"]), (3, False))
        self.assertIn("compiled", b["compiled_sql"])
        self.assertIsInstance(b["elapsed_ms"], int)
        args = self.calls[-1]
        self.assertEqual(args[:3], ["show", "--limit", "501"])
        self.assertEqual(args[3:5], ["--inline", "\nselect 1 as x"])  # unsaved text, `;` trimmed
        self.assertEqual(args[args.index("--profile") + 1], "egret")

    def test_the_token_is_redacted_from_preview_and_compile_results(self):
        tok = ENGINE["token"]
        self.code, self.prefix = f"select '{tok}' as t", f"leak-{tok}-"
        s, b = self.pv(sql="select 1")
        self.assertEqual(s, 200, b)
        self.assertNotIn(tok, json.dumps(b))
        self.assertIn("***", b["compiled_sql"])
        self.assertEqual(b["rows"][0][1], "leak-***-0")
        s, b = self.call("POST", "/compile", {"engine": ENGINE, "sql": "select 1"})
        self.assertEqual(s, 200, b)
        self.assertNotIn(tok, json.dumps(b))

    def test_limit_truncates_and_is_bounded(self):
        self.nrows = 11
        s, b = self.pv(sql="select 1", limit=10)
        self.assertEqual((b["row_count"], b["truncated"], len(b["rows"])), (10, True, 10))
        self.assertEqual(self.calls[-1][2], "11")
        for bad in (0, 10001, -1, "5", True):
            self.assertEqual(self.pv(sql="select 1", limit=bad)[0], 400, bad)
        self.assertEqual(self.pv(sql="select 1", limit=10000)[0], 200)

    def test_path_and_selection(self):
        s, b = self.pv(path="models/a.sql")
        self.assertEqual(s, 200, b)
        self.assertEqual(self.calls[-1][3:5], ["--select", "path:models/a.sql"])
        self.calls.clear()
        s, b = self.pv(sql="select 1 as a, 2 as b", selection="select 1 as a")
        self.assertEqual(s, 200, b)
        self.assertEqual([c[0] for c in self.calls], ["compile", "show"])  # full text compiles
        self.assertEqual(self.calls[1][4], "\nselect 1 as a")

    def test_bad_input(self):
        for body in ({}, {"sql": "x", "path": "models/a.sql"}, {"sql": "  "},
                     {"path": "../etc/passwd"}, {"path": "-x"}, {"path": "a b"},
                     {"path": "/abs"}, {"path": "models/a.sql", "selection": "x"}):
            self.assertEqual(self.pv(**body)[0], 400, body)
        self.assertEqual(self.call("POST", "/preview", {"sql": "select 1"})[0], 400)  # no engine

    def test_missing_upstream_relation_gets_a_hint_and_no_token(self):
        self.fail = f"Table 'dev.dbt_ann.stg' does not exist {ENGINE['token']}"
        s, b = self.pv(sql="select * from x")
        self.assertEqual((s, b["code"]), (400, "preview_failed"))
        self.assertIn("build", b["error"])
        self.assertNotIn(ENGINE["token"], b["error"])

    def test_compile(self):
        s, b = self.call("POST", "/compile", {"sql": "select 1", "engine": ENGINE})
        self.assertEqual((s, b), (200, {"compiled_sql": "select 1 as x /*compiled*/"}))
        s, b = self.call("POST", "/compile", {"path": "models/a.sql", "engine": ENGINE})
        self.assertEqual(s, 200)
        self.assertEqual(self.call("POST", "/compile", {"engine": ENGINE})[0], 400)
        self.fail = "Compilation Error"
        self.assertEqual(self.call("POST", "/compile", {"sql": "x", "engine": ENGINE})[1]["code"],
                         "compile_failed")

    def test_gate_is_released_after_a_failure(self):
        self.fail = "x"
        self.pv(sql="select 1")
        self.fail = None
        self.assertEqual(self.pv(sql="select 1")[0], 200)


MANIFEST = {
    "nodes": {
        "model.shop.stg": {"resource_type": "model", "name": "stg", "path": "staging/stg.sql",
                           "original_file_path": "models/staging/stg.sql", "tags": ["daily"],
                           "fqn": ["shop", "staging", "stg"], "config": {"materialized": "view"},
                           "schema": "dbt_ann", "columns": {"id": {"name": "id", "data_type": "bigint",
                                                                   "description": "pk"}}},
        "model.shop.mid": {"resource_type": "model", "name": "mid", "path": "mid.sql",
                           "original_file_path": "models/mid.sql", "tags": [],
                           "fqn": ["shop", "mid"], "config": {"materialized": "table"}},
        "model.shop.orders": {"resource_type": "model", "name": "orders", "path": "orders.sql",
                              "original_file_path": "models/orders.sql", "tags": [],
                              "fqn": ["shop", "orders"], "config": {"materialized": "table"}},
        "model.shop.far": {"resource_type": "model", "name": "far", "path": "far.sql",
                           "original_file_path": "models/far.sql", "tags": [],
                           "fqn": ["shop", "far"], "config": {}},
        "test.shop.t1": {"resource_type": "test", "name": "t1", "original_file_path": "models/s.yml",
                         "tags": [], "fqn": ["shop", "t1"], "config": {}},
    },
    "sources": {"source.shop.raw.o": {"resource_type": "source", "name": "o", "source_name": "raw",
                                      "original_file_path": "models/sources.yml", "tags": [],
                                      "fqn": ["shop", "raw", "o"], "schema": "raw", "config": {}}},
    "macros": {"macro.shop.m": {"name": "m", "package_name": "shop",
                                "original_file_path": "macros/m.sql", "arguments": [{"name": "x"}]}},
    "parent_map": {
        "model.shop.stg": ["source.shop.raw.o"], "model.shop.mid": ["model.shop.stg"],
        "model.shop.orders": ["model.shop.mid"], "model.shop.far": ["model.shop.orders"],
        "test.shop.t1": ["model.shop.orders"], "source.shop.raw.o": [],
    },
}


class Manifest(Base):
    def setUp(self):
        super().setUp()
        self.init()
        pdir = os.path.join(self.ws, "repo", "proj", "target")
        os.makedirs(pdir)
        self.mpath = os.path.join(pdir, "manifest.json")
        with open(self.mpath, "w") as f:
            json.dump(MANIFEST, f)

    def lin(self, sel=None):
        q = "" if sel is None else "?select=" + sel.replace(" ", "%20").replace("+", "%2B")
        return self.call("GET", "/manifest/lineage" + q)

    def ids(self, b):
        return sorted(n["unique_id"].split(".")[-1] for n in b["nodes"])

    def test_missing_manifest_is_404_with_a_hint(self):
        os.remove(self.mpath)
        s, b = self.lin()
        self.assertEqual((s, b["code"]), (404, "manifest_not_found"))

    def test_full_lineage_has_files_and_edges(self):
        s, b = self.lin()
        self.assertEqual(s, 200, b)
        stg = [n for n in b["nodes"] if n["name"] == "stg"][0]
        self.assertEqual(stg["original_file_path"], "models/staging/stg.sql")
        self.assertEqual(stg["materialized"], "view")
        self.assertIn({"from": "model.shop.mid", "to": "model.shop.orders"}, b["edges"])
        self.assertFalse(b["stale"])

    def test_graph_selectors(self):
        self.assertEqual(self.ids(self.lin("2+orders+1")[1]), ["far", "mid", "orders", "stg", "t1"])
        self.assertEqual(self.ids(self.lin("orders+")[1]), ["far", "orders", "t1"])
        self.assertEqual(self.ids(self.lin("+orders")[1]), ["mid", "o", "orders", "stg"])
        self.assertEqual(self.ids(self.lin("1+orders")[1]), ["mid", "orders"])
        self.assertEqual(self.ids(self.lin("tag:daily")[1]), ["stg"])
        self.assertEqual(self.ids(self.lin("path:models/staging")[1]), ["stg"])
        self.assertEqual(self.ids(self.lin("stg orders")[1]), ["orders", "stg"])
        self.assertEqual(self.ids(self.lin("+orders,tag:daily")[1]), ["stg"])
        self.assertEqual(self.ids(self.lin("nope")[1]), [])
        self.assertEqual(self.lin("zzz:x")[0], 400)
        b = self.lin("1+orders")[1]
        self.assertEqual(b["edges"], [{"from": "model.shop.mid", "to": "model.shop.orders"}])

    def test_selector_depth_and_length_are_bounded(self):
        # a long digit string would make int() raise (a 500); it is a 400 instead
        for sel in ["9" * 5000 + "+orders", "orders+" + "9" * 5000, "99999+orders", "@" + "1" * 5 + "+x"]:
            self.assertEqual(self.lin(sel)[0], 400, sel[:20])
        self.assertEqual(self.lin("orders " * 400)[0], 400)  # longer than MAX_SELECT
        self.assertEqual(self.lin("9999+orders")[0], 200)

    def test_stale_when_a_file_is_newer(self):
        old = time.time() - 100
        os.utime(self.mpath, (old, old))
        s, b = self.lin()
        self.assertTrue(b["stale"])

    def test_index(self):
        s, b = self.call("GET", "/manifest/index")
        self.assertEqual(s, 200, b)
        stg = [n for n in b["nodes"] if n["name"] == "stg"][0]
        self.assertEqual(stg["columns"], [{"name": "id", "data_type": "bigint", "description": "pk"}])
        self.assertEqual(b["macros"], [{"name": "m", "package": "shop", "path": "macros/m.sql",
                                        "arguments": ["x"]}])
        self.assertNotIn("test", {n["resource_type"] for n in b["nodes"]})


if __name__ == "__main__":
    unittest.main()


class PreviewUpstream(Preview):
    """F-06: an engine that says a relation or schema is missing names the models to build."""

    def put_manifest(self):
        nodes = {
            "model.p.a": {"resource_type": "model", "name": "a", "schema": "dbt_ann",
                          "original_file_path": "models/a.sql", "config": {"materialized": "view"}},
            "model.p.stg": {"resource_type": "model", "name": "stg", "schema": "dbt_ann_staging",
                            "config": {"materialized": "table"}},
            "model.p.raw": {"resource_type": "model", "name": "raw", "schema": "dbt_ann",
                            "config": {"materialized": "table"}},
            "model.p.eph": {"resource_type": "model", "name": "eph", "schema": "dbt_ann",
                            "config": {"materialized": "ephemeral"}},
            "source.p.s.t": {"resource_type": "source", "name": "t"},
        }
        parents = {"model.p.a": ["model.p.stg", "model.p.eph"], "model.p.stg": ["model.p.raw"],
                   "model.p.eph": ["source.p.s.t"], "model.p.raw": []}
        d = os.path.join(self.ws, "repo", "proj", "target")
        os.makedirs(d, exist_ok=True)
        with open(os.path.join(d, "manifest.json"), "w") as f:
            json.dump({"nodes": nodes, "parent_map": parents}, f)

    def test_a_missing_schema_names_the_upstream_in_that_schema(self):
        self.put_manifest()
        self.fail = "Schema 'dbt_ann_staging' does not exist"
        s, b = self.pv(path="models/a.sql")
        self.assertEqual((s, b["code"]), (409, "upstream_not_built"), b)
        self.assertEqual(b["missing"], ["stg"])

    def test_a_missing_table_names_that_model_for_inline_sql(self):
        self.put_manifest()
        self.fail = "Table 'dev.dbt_ann.raw' does not exist"
        s, b = self.pv(sql="select * from {{ ref('stg') }}")
        self.assertEqual((s, b["code"]), (409, "upstream_not_built"), b)
        self.assertEqual(b["missing"], ["raw"])

    def test_ephemeral_models_are_never_listed_and_unknown_files_keep_the_old_error(self):
        self.put_manifest()
        self.fail = "Schema 'dbt_ann' does not exist"
        s, b = self.pv(path="models/a.sql")
        self.assertEqual(b["missing"], ["raw"])  # `eph` lives there too but is ephemeral
        s, b = self.pv(path="models/nope.sql")
        self.assertEqual((s, b["code"]), (400, "preview_failed"))

    def test_a_path_preview_never_selects_the_tests_of_the_file(self):
        self.put_manifest()
        s, b = self.pv(path="models/a.sql")
        self.assertEqual(s, 200, b)
        argv = self.calls[-1]
        self.assertEqual(argv[3:8], ["--select", "path:models/a.sql", "--exclude",
                                     "resource_type:test", "resource_type:unit_test"])

    def test_a_missing_table_that_is_no_ancestor_is_not_blamed_on_them(self):
        # The previewed model's own table (a test of it read it) is not an upstream to build.
        self.put_manifest()
        self.fail = "Table 'dev.dbt_ann.a' does not exist"
        s, b = self.pv(path="models/a.sql")
        self.assertEqual((s, b["code"]), (400, "preview_failed"), b)
        self.assertNotIn("missing", b)

    def test_no_manifest_keeps_the_old_error(self):
        self.fail = "Schema 'x' does not exist"
        s, b = self.pv(path="models/a.sql")
        self.assertEqual((s, b["code"]), (400, "preview_failed"))
