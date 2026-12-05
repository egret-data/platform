"""POST /lint and /format on the session server, with fake tools (and the real ones when the
image has them)."""
import json
import os
import shutil
import sys
import threading
import time
import unittest

from egret_dbt_server import lint

from .test_server import Base

FAKE = [sys.executable, os.path.join(os.path.dirname(__file__), "fake_lint_tool.py")]


class Lint(Base):
    def setUp(self):
        super().setUp()
        self.init()
        self._saved = (lint.SQLFLUFF, lint.SQLFMT, lint.TIMEOUT_S, lint.MAX_BYTES, lint.SLOT_WAIT_S)
        lint.SQLFLUFF = FAKE
        lint.SQLFMT = FAKE
        os.environ["EGRET_DBT_TOKEN"] = "must-not-reach-the-child"

    def tearDown(self):
        lint.SQLFLUFF, lint.SQLFMT, lint.TIMEOUT_S, lint.MAX_BYTES, lint.SLOT_WAIT_S = self._saved
        os.environ.pop("EGRET_DBT_TOKEN", None)
        super().tearDown()

    def proj(self, *p):
        return os.path.join(self.ws, "repo", self.sub, *p)

    def test_lint_maps_violations_and_reads_unsaved_text(self):
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "bad\n"})
        self.assertEqual(s, 200, b)
        first = b["diagnostics"][0]
        self.assertEqual(first, {"rule": "LT01", "message": "spacing", "line": 2, "column": 3,
                                 "end_line": 2, "end_column": 5})
        self.assertIsNone(b["fixed_sql"])
        by_rule = {d["rule"]: d for d in b["diagnostics"]}
        self.assertEqual(by_rule["ENV"]["message"], "clean")
        # jinja always, text on stdin, file name only for config discovery.
        args = by_rule["ARGS"]["message"]
        self.assertIn("--templater jinja", args)
        self.assertIn(self.proj("models", "a.sql"), args)

    def test_lint_without_sql_reads_the_saved_file(self):
        with open(self.proj("models", "a.sql"), "w") as f:
            f.write("select bad\n")
        s, b = self.call("POST", "/lint", {"path": "models/a.sql"})
        self.assertEqual(s, 200, b)
        self.assertIn("LT01", [d["rule"] for d in b["diagnostics"]])
        s, b = self.call("POST", "/lint", {"path": "models/none.sql"})
        self.assertEqual((s, b["code"]), (404, "not_found"))

    def test_fix_returns_the_fixed_text(self):
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "bad", "fix": True})
        self.assertEqual((s, b["fixed_sql"]), (200, "good"))

    def test_format_and_unchanged(self):
        s, b = self.call("POST", "/format", {"path": "models/a.sql", "sql": "select 1  \n\n"})
        self.assertEqual((s, b), (200, {"formatted": "select 1\n", "unchanged": False}))
        s, b = self.call("POST", "/format", {"path": "models/a.sql", "sql": "select 1\n"})
        self.assertEqual((s, b), (200, {"formatted": "select 1\n", "unchanged": True}))

    def test_paths_cannot_leave_the_project(self):
        outside = os.path.join(self.tmp, "secret.sql")
        with open(outside, "w") as f:
            f.write("select 'secret'\n")
        os.symlink(outside, self.proj("models", "link.sql"))
        for path in ["../x.sql", "/etc/x.sql", "models/../../x.sql", ".git/x.sql",
                     "models\\a.sql", "models/link.sql", "models/a.txt", ""]:
            for route in ("/lint", "/format"):
                s, b = self.call("POST", route, {"path": path})
                self.assertIn(s, (400, 404), (route, path, b))
                self.assertNotIn("secret", json.dumps(b))
        # The check holds with unsaved text too: the path is validated whatever `sql` says.
        s, _ = self.call("POST", "/lint", {"path": "../x.sql", "sql": "select 1"})
        self.assertEqual(s, 400)

    def test_input_over_the_limit_is_413(self):
        big = "x" * (lint.MAX_BYTES + 1)
        for route in ("/lint", "/format"):
            s, b = self.call("POST", route, {"path": "models/a.sql", "sql": big})
            self.assertEqual((s, b["code"]), (413, "file_too_large"))
        with open(self.proj("models", "big.sql"), "w") as f:
            f.write(big)
        s, b = self.call("POST", "/lint", {"path": "models/big.sql"})
        self.assertEqual((s, b["code"]), (413, "file_too_large"))

    def test_a_tool_that_hangs_is_killed_at_the_deadline(self):
        lint.TIMEOUT_S = 0.5
        for route in ("/lint", "/format"):
            pidfile = os.path.join(self.tmp, "pid")
            s, b = self.call("POST", route, {"path": "models/a.sql", "sql": f"SLEEP:{pidfile}"})
            self.assertEqual(s, 400, b)
            self.assertIn("timed out", b["error"])
            with open(pidfile) as f:
                pid = int(f.read())
            with self.assertRaises(ProcessLookupError):  # killed, not left running
                os.kill(pid, 0)

    def test_a_crashing_tool_is_400_with_its_message_and_leaves_no_file(self):
        before = sorted(os.listdir(self.proj("models")))
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "CRASH"})
        self.assertEqual((s, b["code"]), (400, "lint_failed"))
        self.assertIn("boom", b["error"])
        s, b = self.call("POST", "/format", {"path": "models/a.sql", "sql": "CRASH"})
        self.assertEqual((s, b["code"]), (400, "format_failed"))
        self.assertEqual(sorted(os.listdir(self.proj("models"))), before)

    def test_a_failing_tool_never_leaks_a_traceback_or_a_path(self):
        for route, code in (("/lint", "lint_failed"), ("/format", "format_failed")):
            s, b = self.call("POST", route, {"path": "models/a.sql", "sql": "TRACE"})
            self.assertEqual((s, b["code"]), (400, code), b)
            msg = b["error"]
            self.assertIn("Jinja parse error", msg)  # the real reason survives...
            self.assertIn("TemplateSyntaxError", msg)
            self.assertTrue(msg.endswith("(line 1)"), msg)
            for bad in ("Traceback", "site-packages", "/usr/", "/workspace", "File \""):
                self.assertNotIn(bad, msg)  # ...the frames and the image paths do not
            self.assertNotIn("\n", msg)

    def test_reason_keeps_the_last_meaningful_line_and_strips_paths(self):
        self.assertEqual(lint._reason("", "fallback"), "fallback")
        self.assertEqual(lint._reason("a\n\nreal problem in /x/y/z.sql:3\n", "f"),
                         "real problem in z.sql:3")
        self.assertEqual(lint._reason("Traceback (most recent call last):\n", "f"), "f")
        self.assertEqual(lint._reason("x\nValueError: bad /a/b.py\n  line 4\n", "f"),
                         "ValueError: bad b.py (line 4)")
        self.assertLessEqual(len(lint._reason("x" * 1000, "f")), 300)

    def test_a_broken_sqlfluff_is_one_plain_line(self):
        for text, want in [
            ("select this is not ini\n", "no section header"),
            ("[sqlfluff]\ndialect trino\n", "line 2"),
            ("[sqlfluff]\ndialect = a\n[sqlfluff]\n", "duplicate"),
        ]:
            with open(self.proj(".sqlfluff"), "w") as f:
                f.write(text)
            s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "select 1\n"})
            self.assertEqual((s, b["code"]), (400, "lint_failed"), b)
            self.assertTrue(b["error"].startswith("invalid .sqlfluff: "), b)
            self.assertIn(want, b["error"])
            for bad in ("\n", "Traceback", "/", "Error"):
                self.assertNotIn(bad, b["error"])

    def test_what_sqlfluff_accepts_is_not_refused(self):
        # Checked against sqlfluff 4.6.0: a BOM and keys that differ only in case are fine.
        for raw in (
            b"\xef\xbb\xbf[sqlfluff]\ndialect = trino\n",
            b"[sqlfluff]\nDialect = trino\ndialect = trino\n",
            b"[sqlfluff]\ndialect = trino\nrules =\n    LT01\n",
        ):
            with open(self.proj(".sqlfluff"), "wb") as f:
                f.write(raw)
            s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "select 1\n"})
            self.assertEqual(s, 200, (raw, b))

    def test_what_sqlfluff_refuses_is_named(self):
        # `key: value` is not a delimiter for sqlfluff; a key without a value is a syntax error.
        for raw in (b"[sqlfluff]\ndialect: trino\n", b"[sqlfluff]\ndialect = trino\nfoo\n"):
            with open(self.proj(".sqlfluff"), "wb") as f:
                f.write(raw)
            s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "select 1\n"})
            self.assertEqual((s, b["code"]), (400, "lint_failed"), b)
            self.assertTrue(b["error"].startswith("invalid .sqlfluff: "), b)
            self.assertIn("line", b["error"])

    def test_an_unknown_dialect_is_named_with_the_prefix(self):
        with open(self.proj(".sqlfluff"), "w") as f:
            f.write("[sqlfluff]\ndialect = nonsense\n")
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "KEYERR\n"})
        self.assertEqual((s, b["code"]), (400, "lint_failed"), b)
        self.assertEqual(b["error"], "invalid .sqlfluff: unknown dialect")

    def test_a_valid_sqlfluff_still_lints(self):
        with open(self.proj(".sqlfluff"), "w") as f:
            f.write("[sqlfluff]\ndialect = trino\n")
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "select 1\n"})
        self.assertEqual(s, 200, b)

    def test_a_tool_that_rejects_the_config_is_named_the_same_way(self):
        with open(self.proj(".sqlfluff"), "w") as f:
            f.write("[sqlfluff]\ndialect = foo\n")
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "BADCFG\n"})
        self.assertEqual((s, b["code"]), (400, "lint_failed"), b)
        self.assertEqual(b["error"], "invalid .sqlfluff: ValueError: unknown dialect 'foo' in .sqlfluff")

    def test_the_child_gets_the_egret_home_not_the_launchers(self):
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "x"})
        home = {d["rule"]: d for d in b["diagnostics"]}["HOME"]["message"]
        self.assertEqual(home, lint.LINT_HOME)
        with open(os.path.join(home, ".sqlfluff")) as f:
            self.assertIn("dialect = trino", f.read())

    def _nap(self, out, i):
        out[i] = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "NAP"})

    def test_a_third_concurrent_run_is_refused_with_session_busy(self):
        lint.SLOT_WAIT_S = 0.2
        out = {}
        ts = [threading.Thread(target=self._nap, args=(out, i)) for i in (0, 1)]
        for t in ts:
            t.start()
        time.sleep(0.5)  # both are inside the tool and hold the two slots
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "x"})
        self.assertEqual((s, b["code"]), (409, "session_busy"), b)
        s, b = self.call("POST", "/format", {"path": "models/a.sql", "sql": "x"})
        self.assertEqual((s, b["code"]), (409, "session_busy"), b)  # formats share the slots
        for t in ts:
            t.join()
        self.assertEqual([out[0][0], out[1][0]], [200, 200])  # the two in flight finished
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "x"})
        self.assertEqual(s, 200, b)  # and the slots were released

    def test_a_third_run_waits_for_a_slot_when_one_frees_in_time(self):
        lint.SLOT_WAIT_S = 10
        out = {}
        ts = [threading.Thread(target=self._nap, args=(out, i)) for i in (0, 1)]
        for t in ts:
            t.start()
        time.sleep(0.5)
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "x"})
        self.assertEqual(s, 200, b)
        for t in ts:
            t.join()

    def test_bad_bodies(self):
        for body in [{}, {"path": 3}, {"path": "models/a.sql", "sql": 5},
                     {"path": "models/a.sql", "sql": "x", "fix": "yes"}]:
            s, b = self.call("POST", "/lint", body)
            self.assertEqual(s, 400, body)
        s, _ = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "x"}, token=None)
        self.assertEqual(s, 401)


@unittest.skipUnless(shutil.which("sqlfluff") and shutil.which("sqlfmt"), "needs the image tools")
class RealTools(Base):
    """Runs only inside the image, where sqlfluff and sqlfmt are installed."""

    def setUp(self):
        super().setUp()
        self.init()

    def test_lint_fix_and_format_with_the_real_tools(self):
        sql = "SELECT a,b FROM {{ ref('x') }}\n"
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": sql, "fix": True})
        self.assertEqual(s, 200, b)
        self.assertTrue(b["diagnostics"], "a jinja ref() must template and still lint")
        self.assertNotIn("TMP", [d["rule"] for d in b["diagnostics"]])
        self.assertIn("{{ ref('x') }}", b["fixed_sql"])
        self.assertNotEqual(b["fixed_sql"], sql)
        s, b = self.call("POST", "/format", {"path": "models/a.sql", "sql": sql})
        self.assertEqual(s, 200, b)
        self.assertFalse(b["unchanged"])

    def test_the_tools_write_nothing_next_to_the_server(self):
        self.call("POST", "/format", {"path": "models/a.sql", "sql": "select 1\n"})
        self.call("POST", "/lint", {"path": "models/a.sql", "sql": "select 1\n", "fix": True})
        self.assertEqual(sorted(os.listdir(lint.LINT_HOME)), [".sqlfluff"])  # no .cache, nothing new

    def test_broken_jinja_gives_the_reason_not_a_traceback(self):
        s, b = self.call("POST", "/format", {"path": "models/a.sql", "sql": "select 1 from {{ foo( }}"})
        self.assertEqual((s, b["code"]), (400, "format_failed"), b)
        self.assertIn("TemplateSyntaxError", b["error"])
        for bad in ("Traceback", "site-packages", "File \"", "\n"):
            self.assertNotIn(bad, b["error"])

    def test_the_default_dialect_does_not_depend_on_the_launchers_home(self):
        self.assertNotEqual(os.environ.get("HOME"), lint.LINT_HOME)
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "select 1\n"})
        self.assertEqual(s, 200, b)  # no "No dialect was specified"

    def test_the_config_precheck_agrees_with_the_real_sqlfluff(self):
        accepted = [
            b"\xef\xbb\xbf[sqlfluff]\ndialect = trino\n",
            b"[sqlfluff]\nDialect = trino\ndialect = trino\n",
            b"[sqlfluff]\ndialect = trino\n[sqlfluff]\nx = 1\n".replace(b"[sqlfluff]\nx", b"[sqlfluff:rules]\nx"),
            b"",
        ]
        refused = [
            b"[sqlfluff]\ndialect: trino\n",
            b"[sqlfluff]\ndialect = trino\nfoo\n",
            b"garbage\n",
            b"[sqlfluff]\ndialect = trino\n[sqlfluff]\n",
            b"[sqlfluff]\ndialect = nonsense\n",
        ]
        for raws, want in ((accepted, 200), (refused, 400)):
            for raw in raws:
                with open(os.path.join(self.ws, "repo", self.sub, ".sqlfluff"), "wb") as f:
                    f.write(raw)
                s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": "select 1\n"})
                self.assertEqual(s, want, (raw, b))
                if want == 400:
                    self.assertTrue(b["error"].startswith("invalid .sqlfluff: "), (raw, b))

    def test_a_project_sqlfluff_overrides_the_egret_defaults(self):
        sql = "select  a from t\n"  # two spaces: LT01
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": sql})
        self.assertEqual(s, 200, b)
        self.assertIn("LT01", [d["rule"] for d in b["diagnostics"]])
        with open(os.path.join(self.ws, "repo", self.sub, ".sqlfluff"), "w") as f:
            f.write("[sqlfluff]\ndialect = trino\nrules = CP01\n")
        s, b = self.call("POST", "/lint", {"path": "models/a.sql", "sql": sql})
        self.assertEqual(s, 200, b)
        self.assertNotIn("LT01", [d["rule"] for d in b["diagnostics"]])
