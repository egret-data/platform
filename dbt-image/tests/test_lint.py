"""POST /lint and /format on the session server, with fake tools (and the real ones when the
image has them)."""
import json
import os
import shutil
import sys
import unittest

from egret_dbt_server import lint

from .test_server import Base

FAKE = [sys.executable, os.path.join(os.path.dirname(__file__), "fake_lint_tool.py")]


class Lint(Base):
    def setUp(self):
        super().setUp()
        self.init()
        self._saved = (lint.SQLFLUFF, lint.SQLFMT, lint.TIMEOUT_S, lint.MAX_BYTES)
        lint.SQLFLUFF = FAKE
        lint.SQLFMT = FAKE
        os.environ["EGRET_DBT_TOKEN"] = "must-not-reach-the-child"

    def tearDown(self):
        lint.SQLFLUFF, lint.SQLFMT, lint.TIMEOUT_S, lint.MAX_BYTES = self._saved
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
