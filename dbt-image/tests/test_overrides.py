"""HIGH1: the trino__list_relations_without_caching override must be one dbt really resolves.

dbt only looks at the root project's macros (plus the adapter's) for `adapter.dispatch(..., 'dbt')`
unless the root dbt_project.yml has a `dispatch:` entry, so a copy under dbt_packages/ is never used.
These tests pin where the file lands; `RealDbt` (skipped without dbt) proves dbt resolves it.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(__file__)
SRC = os.path.abspath(os.path.join(HERE, "..", "packages", "egret_overrides"))
os.environ["EGRET_DBT_OVERRIDES"] = SRC

from egret_dbt_server import runner  # noqa: E402

runner.OVERRIDES_SRC = SRC
MACRO = "macro trino__list_relations_without_caching"
GIT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x", "GIT_COMMITTER_NAME": "t",
       "GIT_COMMITTER_EMAIL": "t@x", "PATH": os.environ["PATH"], "HOME": tempfile.gettempdir()}


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


class Overrides(unittest.TestCase):
    def setUp(self):
        self.repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.repo, True)
        self.proj = os.path.join(self.repo, "proj")
        write(os.path.join(self.proj, "dbt_project.yml"), "name: p\n")
        write(os.path.join(self.proj, "models", "a.sql"), "select 1\n")
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=self.repo, env=GIT, check=True)
        subprocess.run(["git", "add", "-A"], cwd=self.repo, env=GIT, check=True)
        subprocess.run(["git", "commit", "-qm", "i"], cwd=self.repo, env=GIT, check=True)

    def installed(self, rel="macros"):
        return os.path.join(self.proj, rel, runner.OVERRIDE_FILE)

    def status(self):
        return subprocess.run(["git", "status", "--porcelain"], cwd=self.repo, env=GIT,
                              capture_output=True, text=True).stdout.strip()

    def test_lands_in_the_root_projects_macro_path_not_in_dbt_packages(self):
        self.assertTrue(runner.ensure_overrides(self.proj, self.repo))
        with open(self.installed()) as f:
            self.assertIn(MACRO, f.read())
        self.assertFalse(os.path.exists(os.path.join(self.proj, "dbt_packages", "egret_overrides")))

    def test_the_users_repo_stays_clean_and_a_second_call_is_a_noop(self):
        runner.ensure_overrides(self.proj, self.repo)
        runner.ensure_overrides(self.proj, self.repo)
        self.assertEqual(self.status(), "")
        with open(os.path.join(self.repo, ".git", "info", "exclude")) as f:
            self.assertEqual(f.read().split("\n").count("proj/macros/" + runner.OVERRIDE_FILE), 1)

    def test_the_users_dbt_project_yml_is_not_touched(self):
        runner.ensure_overrides(self.proj, self.repo)
        with open(os.path.join(self.proj, "dbt_project.yml")) as f:
            self.assertEqual(f.read(), "name: p\n")

    def test_follows_a_custom_macro_path_in_flow_and_block_style(self):
        for yml in ('name: p\nmacro-paths: ["lib/macros", "other"]\n',
                    "name: p\nmacro-paths:\n  - 'lib/macros'\n  - other\n"):
            shutil.rmtree(os.path.join(self.proj, "lib"), ignore_errors=True)
            write(os.path.join(self.proj, "dbt_project.yml"), yml)
            runner.ensure_overrides(self.proj, self.repo)
            self.assertTrue(os.path.isfile(self.installed("lib/macros")), yml)

    def test_an_escaping_macro_path_is_ignored(self):
        write(os.path.join(self.proj, "dbt_project.yml"), 'name: p\nmacro-paths: ["../x", "/etc"]\n')
        runner.ensure_overrides(self.proj, self.repo)
        self.assertTrue(os.path.isfile(self.installed()))
        self.assertFalse(os.path.exists(os.path.join(self.repo, "x")))

    def test_a_users_own_override_wins(self):
        write(os.path.join(self.proj, "macros", "mine.sql"),
              "{% " + MACRO + "(relation) %}select 1{% endmacro %}\n")
        self.assertFalse(runner.ensure_overrides(self.proj, self.repo))
        self.assertFalse(os.path.exists(self.installed()))

    def test_a_stale_copy_from_a_changed_override_is_replaced(self):
        write(self.installed(), "stale")
        runner.ensure_overrides(self.proj, self.repo)
        with open(self.installed()) as f:
            self.assertIn(MACRO, f.read())

    def test_a_macros_link_cannot_redirect_the_write(self):
        outside = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, outside, True)
        os.symlink(outside, os.path.join(self.proj, "macros"))
        self.assertFalse(runner.ensure_overrides(self.proj, self.repo))
        self.assertEqual(os.listdir(outside), [])

    def test_the_old_dbt_packages_copy_is_removed(self):
        write(os.path.join(self.proj, "dbt_packages", "egret_overrides", "dbt_project.yml"), "x")
        runner.ensure_overrides(self.proj, self.repo)
        self.assertFalse(os.path.exists(os.path.join(self.proj, "dbt_packages", "egret_overrides")))


def _fake_trino(statements):
    """A Trino that records every statement and answers `[["s"]]` (one schema, no relations)."""
    import json
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer

    cols = [{"name": n, "type": "varchar", "typeSignature": {"rawType": "varchar", "arguments": []}}
            for n in ("database", "name", "schema", "table_type")]

    class H(BaseHTTPRequestHandler):
        def do_POST(self):
            stmt = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
            statements.append(stmt)
            listing = "information_schema.tables" in stmt.lower()
            body = json.dumps({"id": "q", "infoUri": "http://x", "columns": cols if listing else cols[:1],
                               "data": [] if listing else [["s"]],
                               "stats": {"state": "FINISHED"}}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):
            pass

    srv = HTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


@unittest.skipUnless(shutil.which("dbt") or os.environ.get("EGRET_REAL_DBT"), "dbt is not installed")
class RealDbt(unittest.TestCase):
    """With dbt-trino installed: the SQL dbt sends to Trino to list relations is the egret one."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.proj = os.path.join(self.tmp, "proj")
        write(os.path.join(self.proj, "dbt_project.yml"),
              "name: p\nprofile: p\nversion: '1.0.0'\nconfig-version: 2\n")
        write(os.path.join(self.proj, "models", "a.sql"), "select 1\n")
        self.statements = []
        self.srv = _fake_trino(self.statements)
        self.addCleanup(self.srv.shutdown)
        write(os.path.join(self.tmp, "prof", "profiles.yml"),
              "p:\n  target: t\n  outputs:\n    t: {type: trino, method: none, user: u, host: 127.0.0.1, "
              "port: %d, database: d, schema: s, threads: 1}\n" % self.srv.server_address[1])

    def listing_sql(self):
        subprocess.run([sys.executable, "-m", "dbt.cli.main", "compile", "--select", "a",
                        "--project-dir", self.proj, "--profiles-dir", os.path.join(self.tmp, "prof"),
                        "--no-use-colors"], capture_output=True, text=True)
        found = [s for s in self.statements if "information_schema.tables" in s.lower()]
        self.assertEqual(len(found), 1, self.statements)
        return found[0]

    def test_control_the_stock_macro_reads_the_system_catalog(self):
        self.assertIn("system.metadata.materialized_views", self.listing_sql())

    def test_with_the_override_installed_dbt_never_touches_the_system_catalog(self):
        runner.ensure_overrides(self.proj, self.tmp)
        sql = self.listing_sql()
        self.assertNotIn("system", sql.lower().replace("information_schema", ""))
        self.assertNotIn("materialized_views", sql)


if __name__ == "__main__":
    unittest.main()
