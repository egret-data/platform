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

try:
    import yaml  # noqa: F401  (a dbt-core dependency; always there in the image)
    HAVE_YAML = True
except ImportError:
    HAVE_YAML = False
needs_yaml = unittest.skipUnless(HAVE_YAML, "PyYAML is not installed")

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
            text = f.read()
        self.assertIn(MACRO, text)
        self.assertEqual(text.split("\n")[0], runner.MARKER)
        self.assertFalse(os.path.exists(os.path.join(self.proj, "dbt_packages", "egret_overrides")))

    def test_the_users_repo_stays_clean_and_a_second_call_is_a_noop(self):
        runner.ensure_overrides(self.proj, self.repo)
        runner.ensure_overrides(self.proj, self.repo)
        self.assertEqual(self.status(), "")
        with open(os.path.join(self.repo, ".git", "info", "exclude")) as f:
            self.assertEqual(f.read().split("\n").count("/proj/macros/" + runner.OVERRIDE_FILE), 1)

    def test_the_users_dbt_project_yml_is_not_touched(self):
        runner.ensure_overrides(self.proj, self.repo)
        with open(os.path.join(self.proj, "dbt_project.yml")) as f:
            self.assertEqual(f.read(), "name: p\n")

    @needs_yaml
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
        write(self.installed(), runner.MARKER + "\nstale")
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


class UserFileWithOurName(unittest.TestCase):
    """A: `egret_overrides.sql` written by the user is never overwritten or skipped silently."""

    def setUp(self):
        self.repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.repo, True)
        self.proj = os.path.join(self.repo, "proj")
        write(os.path.join(self.proj, "dbt_project.yml"), "name: p\n")
        self.f = os.path.join(self.proj, "macros", runner.OVERRIDE_FILE)

    def test_an_unmarked_file_is_kept_and_the_skip_is_logged(self):
        write(self.f, "{% macro mine() %}1{% endmacro %}\n")
        with self.assertLogs("egret_dbt", "WARNING") as cm:
            self.assertFalse(runner.ensure_overrides(self.proj, self.repo))
        with open(self.f) as f:
            self.assertEqual(f.read(), "{% macro mine() %}1{% endmacro %}\n")
        self.assertIn("your own file", "\n".join(cm.output))

    def test_an_unmarked_file_that_defines_the_macro_counts_as_the_users_override(self):
        write(self.f, "{% " + MACRO + "(relation) %}select 1{% endmacro %}\n")
        with self.assertLogs("egret_dbt", "WARNING") as cm:
            self.assertFalse(runner.ensure_overrides(self.proj, self.repo))
        self.assertIn("defines the macro itself", "\n".join(cm.output))

    def test_the_same_name_in_another_directory_is_scanned_like_any_user_file(self):
        write(os.path.join(self.proj, "macros", "sub", runner.OVERRIDE_FILE),
              "{% " + MACRO + "(relation) %}select 1{% endmacro %}\n")
        with self.assertLogs("egret_dbt", "WARNING"):
            self.assertFalse(runner.ensure_overrides(self.proj, self.repo))

    def test_our_own_marked_file_is_replaced_without_a_warning(self):
        write(self.f, runner.MARKER + "\nold")
        self.assertTrue(runner.ensure_overrides(self.proj, self.repo))
        with open(self.f) as f:
            self.assertIn(MACRO, f.read())

    def test_a_directory_in_the_way_is_left_alone(self):
        os.makedirs(os.path.join(self.f, "x"))
        with self.assertLogs("egret_dbt", "WARNING"):
            self.assertFalse(runner.ensure_overrides(self.proj, self.repo))
        self.assertTrue(os.path.isdir(os.path.join(self.f, "x")))


@needs_yaml
class MacroPaths(unittest.TestCase):
    """B and C: which `macro-paths` forms are understood, parsed with a real YAML parser."""

    def parse(self, yml):
        d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, d, True)
        write(os.path.join(d, "dbt_project.yml"), yml)
        return runner._macro_paths(d)

    def test_supported_forms(self):
        cases = {
            "name: p\n": ["macros"],
            "name: p\nmacro-paths: [a, b/c]\n": ["a", "b/c"],
            'name: p\nmacro-paths: ["a", \'b\']\n': ["a", "b"],
            "name: p\nmacro-paths:\n  - a   # first\n  # - hidden\n  - 'b'\n": ["a", "b"],
            "name: p\nmacro-paths:\n- a\n- b\n": ["a", "b"],
            "name: p\nmacro-paths: lib\n": ["lib"],
            "name: p\nmacro-paths: ./lib/\n": ["lib"],
            "# macro-paths: [no]\nname: p\n": ["macros"],
            "name: p\nvars:\n  macro-paths: [no]\n": ["macros"],
            "name: p\nmacro-paths: []\n": ["macros"],
        }
        for yml, want in cases.items():
            self.assertEqual(self.parse(yml)[0], want, yml)

    def test_unusable_entries_are_dropped_with_a_reason(self):
        cases = {
            'macro-paths: ["../x", "ok"]\n': (["ok"], "not a relative path"),
            'macro-paths: ["/etc"]\n': (["macros"], "not a relative path"),
            'macro-paths: ["{{ env_var(\'M\') }}", "ok"]\n': (["ok"], "Jinja"),
            "macro-paths: [1, ok]\n": (["ok"], "non-string"),
            "macro-paths: {a: b}\n": (["macros"], "neither a list nor a string"),
        }
        for yml, (paths, why) in cases.items():
            got, notes = self.parse("name: p\n" + yml)
            self.assertEqual(got, paths, yml)
            self.assertIn(why, " ".join(notes), yml)

    def test_a_jinja_project_file_falls_back_to_macros(self):
        got, notes = self.parse("name: p\nmacro-paths: [{{ env_var('M') }}]\nvars: {{ x }}\n")
        self.assertEqual(got, ["macros"])
        self.assertIn("not plain YAML", " ".join(notes))

    def test_a_missing_or_binary_file_falls_back_to_macros(self):
        d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, d, True)
        self.assertEqual(runner._macro_paths(d)[0], ["macros"])

    def test_a_unusable_path_is_reported_when_installing(self):
        repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, repo, True)
        write(os.path.join(repo, "dbt_project.yml"), 'name: p\nmacro-paths: ["../x"]\n')
        with self.assertLogs("egret_dbt", "WARNING") as cm:
            runner.ensure_overrides(repo, repo)
        self.assertIn("../x", "\n".join(cm.output))
        self.assertTrue(os.path.isfile(os.path.join(repo, "macros", runner.OVERRIDE_FILE)))


class ExcludeLine(unittest.TestCase):
    """D: the line written to .git/info/exclude matches exactly one path."""

    def test_pattern_escapes_and_anchors(self):
        self.assertEqual(runner._ignore_pattern("proj/macros/egret_overrides.sql"),
                         "/proj/macros/egret_overrides.sql")
        self.assertEqual(runner._ignore_pattern("#a/!b/*c/?d/[e]/f g/x.sql"),
                         "/\\#a/\\!b/\\*c/\\?d/\\[e]/f g/x.sql")
        self.assertEqual(runner._ignore_pattern("a\\b"), "/a\\\\b")
        self.assertEqual(runner._ignore_pattern("a /x ".rstrip()), "/a /x")
        self.assertIsNone(runner._ignore_pattern("a\nb"))

    @needs_yaml
    def test_git_ignores_exactly_the_installed_file(self):
        repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, repo, True)
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, env=GIT, check=True)
        odd = "my #macros !* [x]?"
        write(os.path.join(repo, "dbt_project.yml"), 'name: p\nmacro-paths: ["%s"]\n' % odd)
        write(os.path.join(repo, "other", odd, runner.OVERRIDE_FILE), "user\n")
        write(os.path.join(repo, "mine.sql"), "x")
        self.assertTrue(runner.ensure_overrides(repo, repo))
        out = subprocess.run(["git", "status", "--porcelain", "-uall"], cwd=repo, env=GIT,
                             capture_output=True, text=True).stdout
        self.assertNotIn(runner.OVERRIDE_FILE + "\n", out.replace("other/", "\x00"))
        self.assertIn("other/", out)  # a same-named user file elsewhere is not swallowed
        self.assertIn("mine.sql", out)
        chk = subprocess.run(["git", "check-ignore", "-q", os.path.join(odd, runner.OVERRIDE_FILE)],
                             cwd=repo, env=GIT)
        self.assertEqual(chk.returncode, 0)
        chk = subprocess.run(["git", "check-ignore", "-q", os.path.join("other", odd, runner.OVERRIDE_FILE)],
                             cwd=repo, env=GIT)
        self.assertEqual(chk.returncode, 1)


class HiddenOnlyWhenOurs(unittest.TestCase):
    """D: the file tree hides the installed file, not every file of that name."""

    def setUp(self):
        from egret_dbt_server import fsops

        self.fsops = fsops
        self.repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.repo, True)
        write(os.path.join(self.repo, "dbt_project.yml"), "name: p\n")
        runner.ensure_overrides(self.repo, self.repo)
        write(os.path.join(self.repo, "models", runner.OVERRIDE_FILE), "select 1\n")
        write(os.path.join(self.repo, "macros", "sub", runner.OVERRIDE_FILE), runner.MARKER + "\n")
        self.root = fsops.Root(self.repo)

    def names(self):
        return {e["path"] for e in self.fsops.list_dir(self.root, "", True, {})["entries"]}

    def test_listing(self):
        got = self.names()
        self.assertNotIn("macros/" + runner.OVERRIDE_FILE, got)
        self.assertIn("models/" + runner.OVERRIDE_FILE, got)
        self.assertIn("macros/sub/" + runner.OVERRIDE_FILE, got)

    def test_resolve(self):
        self.assertEqual(self.root.resolve("models/" + runner.OVERRIDE_FILE)[0], "models/" + runner.OVERRIDE_FILE)
        self.root.resolve("macros/sub/" + runner.OVERRIDE_FILE)
        for follow in (True, False):
            with self.assertRaises(self.fsops.ApiError):
                self.root.resolve("macros/" + runner.OVERRIDE_FILE, follow=follow)

    def test_an_unmarked_file_at_the_install_path_is_visible(self):
        write(os.path.join(self.repo, "macros", runner.OVERRIDE_FILE), "mine\n")
        self.assertIn("macros/" + runner.OVERRIDE_FILE, self.names())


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
