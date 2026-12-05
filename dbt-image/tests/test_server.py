"""Session server tests: a real server on a loopback port over real git repos."""
import base64
import json
import os
import subprocess
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

os.environ["EGRET_DBT_GIT_PROTOCOLS"] = "file:https:ssh"  # tests clone local bare repos
os.environ["EGRET_DBT_OVERRIDES"] = os.path.join(
    os.path.dirname(__file__), "..", "packages", "egret_overrides"
)

from egret_dbt_server.server import serve  # noqa: E402

TOKEN = "t" * 32
PW = "hunter" + "2hunter2"  # split: not a real credential
GIT_ENV = {
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@x",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@x",
    "PATH": os.environ["PATH"],
    "HOME": tempfile.gettempdir(),
}


def sh(*args, cwd=None):
    subprocess.run(args, cwd=cwd, env=GIT_ENV, check=True, capture_output=True)


class Base(unittest.TestCase):
    sub = "proj"

    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        # origin: bare repo seeded with a dbt-ish project in `proj/`
        seed = os.path.join(self.tmp, "seed")
        os.makedirs(os.path.join(seed, "proj", "models"))
        for rel, txt in [("proj/dbt_project.yml", "name: p\n"),
                         ("proj/models/a.sql", "select 1\n"), ("README.md", "hi\n")]:
            with open(os.path.join(seed, rel), "w") as f:
                f.write(txt)
        sh("git", "init", "-q", "-b", "main", cwd=seed)
        sh("git", "add", "-A", cwd=seed)
        sh("git", "commit", "-qm", "init", cwd=seed)
        self.origin = os.path.join(self.tmp, "origin.git")
        sh("git", "clone", "-q", "--bare", seed, self.origin)
        self.ws = os.path.join(self.tmp, "ws")
        os.makedirs(self.ws)
        self.srv = serve("127.0.0.1", 0, self.ws, TOKEN)
        self.base = f"http://127.0.0.1:{self.srv.server_address[1]}"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.ctx = {"default_branch": "main", "subdirectory": self.sub,
                    "author": {"name": "Ann", "email": "ann@x.io"}}

    def tearDown(self):
        self.srv.shutdown()
        self.srv.server_close()

    def call(self, method, path, body=None, token=TOKEN, ctx=True):
        h = {"Content-Type": "application/json"}
        if token:
            h["Authorization"] = f"Bearer {token}"
        if ctx:
            h["X-Egret-Ctx"] = base64.b64encode(json.dumps(self.ctx).encode()).decode()
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(self.base + path, data=data, method=method, headers=h)
        try:
            with urllib.request.urlopen(req) as r:
                raw = r.read()
                return r.status, (json.loads(raw) if raw else None)
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read() or b"{}")

    def init(self):
        s, b = self.call("POST", "/init", {"repo_url": self.origin, "branch": "main",
                                            "subdirectory": self.sub}, ctx=False)
        self.assertEqual(s, 200, b)
        return b


class Auth(Base):
    def test_bearer_is_required_and_healthz_is_open(self):
        self.assertEqual(self.call("GET", "/healthz", token=None)[0], 200)
        self.assertEqual(self.call("GET", "/fs/list", token=None)[0], 401)
        self.assertEqual(self.call("GET", "/fs/list", token="x" * 32)[0], 401)

    def test_not_cloned_yet_is_409(self):
        s, b = self.call("GET", "/fs/list")
        self.assertEqual((s, b["code"]), (409, "not_initialised"))


class Files(Base):
    def setUp(self):
        super().setUp()
        self.init()

    def test_init_clones_once_and_hides_the_override_macro(self):
        self.assertFalse(self.init()["cloned"])
        s, b = self.call("GET", "/fs/list?recursive=true")
        names = [e["path"] for e in b["entries"]]
        self.assertIn("models/a.sql", names)
        self.assertFalse(any("egret_overrides" in n for n in names))  # not in the tree...
        on_disk = os.path.join(self.ws, "repo", "proj", "macros", "egret_overrides.sql")
        self.assertTrue(os.path.isfile(on_disk))  # ...but installed
        s, st = self.call("GET", "/git/status")
        self.assertEqual(st["changes"], [])  # and excluded from git
        s, b = self.call("GET", "/fs/file?path=macros/egret_overrides.sql")
        self.assertEqual(s, 400)  # nor readable through the file API

    def test_read_save_conflict_delete_move(self):
        s, f = self.call("GET", "/fs/file?path=models/a.sql")
        self.assertEqual((s, f["content"], f["encoding"]), (200, "select 1\n", "utf8"))
        s, r = self.call("PUT", "/fs/file?path=models/a.sql",
                         {"content": "select 2\n", "base_sha256": f["sha256"]})
        self.assertEqual(s, 200)
        s, r2 = self.call("PUT", "/fs/file?path=models/a.sql",
                          {"content": "select 3\n", "base_sha256": f["sha256"]})
        self.assertEqual((s, r2["code"]), (409, "file_changed"))
        s, _ = self.call("PUT", "/fs/file?path=models/new/b.sql", {"content": "x"})
        self.assertEqual(s, 200)
        s, e = self.call("POST", "/fs/move", {"from": "models/new/b.sql", "to": "models/c.sql"})
        self.assertEqual((s, e["path"]), (200, "models/c.sql"))
        s, e = self.call("POST", "/fs/move", {"from": "models/c.sql", "to": "models/a.sql"})
        self.assertEqual((s, e["code"]), (409, "path_exists"))
        self.assertEqual(self.call("DELETE", "/fs/file?path=models/c.sql")[0], 204)
        self.assertEqual(self.call("GET", "/fs/file?path=models/c.sql")[0], 404)

    def test_binary_roundtrips_as_base64(self):
        raw = bytes([0, 159, 146, 150])
        enc = base64.b64encode(raw).decode()
        s, _ = self.call("PUT", "/fs/file?path=seeds/x.bin", {"content": enc, "encoding": "base64"})
        self.assertEqual(s, 200)
        s, f = self.call("GET", "/fs/file?path=seeds/x.bin")
        self.assertEqual((f["encoding"], f["content"]), ("base64", enc))

    def test_paths_cannot_escape_or_touch_git(self):
        for p in ["../README.md", "/etc/passwd", "models/../../README.md", ".git/config", "a\\b"]:
            s, b = self.call("GET", "/fs/file?path=" + urllib.request.quote(p))
            self.assertEqual((s, b["code"]), (400, "invalid_path"), p)
            s, _ = self.call("PUT", "/fs/file?path=" + urllib.request.quote(p), {"content": "x"})
            self.assertEqual(s, 400, p)
        s, _ = self.call("POST", "/fs/move", {"from": "models/a.sql", "to": "../out.sql"})
        self.assertEqual(s, 400)

    def test_a_symlink_out_of_the_project_is_refused(self):
        proj = os.path.join(self.ws, "repo", "proj")
        os.symlink("/etc", os.path.join(proj, "leak"))
        s, b = self.call("GET", "/fs/file?path=leak/hosts")
        self.assertEqual((s, b["code"]), (400, "invalid_path"))
        s, _ = self.call("PUT", "/fs/file?path=leak/pwn", {"content": "x"})
        self.assertEqual(s, 400)
        self.assertFalse(os.path.exists("/etc/pwn"))

    def test_tree_carries_git_status(self):
        self.call("PUT", "/fs/file?path=models/a.sql", {"content": "select 9\n"})
        self.call("PUT", "/fs/file?path=models/n.sql", {"content": "select 1\n"})
        s, t = self.call("GET", "/fs/list?recursive=true")
        by = {e["path"]: e["git_status"] for e in t["entries"]}
        self.assertEqual((by["models/a.sql"], by["models/n.sql"], by["models"]), ("M", "?", "M"))


class GitOps(Base):
    def setUp(self):
        super().setUp()
        self.init()

    def test_status_diff_commit_is_refused_on_the_protected_branch(self):
        self.call("PUT", "/fs/file?path=models/a.sql", {"content": "select 2\n"})
        s, st = self.call("GET", "/git/status")
        self.assertEqual((st["branch"], st["protected_branch"]), ("main", True))
        self.assertEqual([(c["path"], c["status"]) for c in st["changes"]], [("models/a.sql", "M")])
        s, d = self.call("GET", "/git/diff?path=models/a.sql")
        self.assertEqual((d["old_text"], d["new_text"]), ("select 1\n", "select 2\n"))
        s, b = self.call("POST", "/git/commit", {"message": "m"})
        self.assertEqual((s, b["code"]), (422, "protected_branch"))
        s, b = self.call("POST", "/git/push", {})
        self.assertEqual((s, b["code"]), (422, "protected_branch"))

    def test_branch_commit_push_and_pull(self):
        self.call("POST", "/git/branch", {"name": "feat/x"})
        self.call("PUT", "/fs/file?path=models/n.sql", {"content": "select 1\n"})
        s, r = self.call("POST", "/git/commit", {"message": "add n", "paths": ["models/n.sql"]})
        self.assertEqual(s, 200, r)
        self.assertTrue(r["sha"])
        self.assertEqual(r["status"]["changes"], [])
        s, r = self.call("POST", "/git/push", {})
        self.assertEqual(s, 200, r)
        self.assertTrue(r["status"]["upstream"].endswith("feat/x"))
        out = subprocess.run(["git", "log", "--format=%an <%ae>", "-1", "feat/x"],
                             cwd=self.origin, capture_output=True, text=True, env=GIT_ENV)
        self.assertEqual(out.stdout.strip(), "Ann <ann@x.io>")
        # nothing left to commit
        s, b = self.call("POST", "/git/commit", {"message": "again"})
        self.assertEqual((s, b["code"]), (422, "nothing_to_commit"))
        s, r = self.call("POST", "/git/pull", {})
        self.assertEqual(s, 200, r)

    def test_checkout_branches_revert_prune(self):
        self.call("POST", "/git/branch", {"name": "feat/y"})
        s, bs = self.call("GET", "/git/branches")
        self.assertEqual(bs["current"], "feat/y")
        self.assertEqual(sorted(b["name"] for b in bs["branches"] if not b["remote"]),
                         ["feat/y", "main"])
        self.call("PUT", "/fs/file?path=models/a.sql", {"content": "junk"})
        self.call("PUT", "/fs/file?path=models/u.sql", {"content": "junk"})
        s, r = self.call("POST", "/git/revert", {})
        self.assertEqual(r["status"]["changes"], [])
        s, f = self.call("GET", "/fs/file?path=models/a.sql")
        self.assertEqual(f["content"], "select 1\n")
        self.assertEqual(self.call("GET", "/fs/file?path=models/u.sql")[0], 404)
        s, r = self.call("POST", "/git/checkout", {"branch": "main"})
        self.assertEqual(r["status"]["branch"], "main")
        # a branch deleted upstream is pruned locally
        self.call("POST", "/git/branch", {"name": "old"})
        self.call("PUT", "/fs/file?path=models/o.sql", {"content": "select 1\n"})
        self.call("POST", "/git/commit", {"message": "o"})
        self.assertEqual(self.call("POST", "/git/push", {})[0], 200)
        self.call("POST", "/git/checkout", {"branch": "main"})
        sh("git", "branch", "-D", "old", cwd=self.origin)
        s, r = self.call("POST", "/git/prune", {})
        self.assertEqual(s, 200, r)
        self.assertIn("old", r["message"])
        s, b = self.call("GET", "/git/branches")
        self.assertNotIn("old", [x["name"] for x in b["branches"]])

    def test_branch_names_cannot_inject_options(self):
        for bad in ["--orphan", "-f", "a..b", "x y", "a;b", "", "x.lock"]:
            s, _ = self.call("POST", "/git/branch", {"name": bad})
            self.assertEqual(s, 400, bad)
            s, _ = self.call("POST", "/git/checkout", {"branch": bad})
            self.assertEqual(s, 400, bad)

    def test_git_errors_never_echo_the_credential(self):
        s, b = self.call("POST", "/git/pull", {
            "remote": {"credential": {"kind": "basic", "username": "u", "password": PW}}})
        # the local origin ignores the header; force a failure on a bad remote url instead
        sh("git", "-C", os.path.join(self.ws, "repo"), "remote", "set-url", "origin", "/nonexistent")
        s, b = self.call("POST", "/git/pull", {
            "remote": {"credential": {"kind": "basic", "username": "u", "password": PW}}})
        self.assertEqual((s, b["code"]), (422, "git_failed"))
        self.assertNotIn(PW[:7], json.dumps(b))

    def test_ssh_remotes_need_a_known_hosts_file(self):
        s, b = self.call("POST", "/git/pull", {"remote": {"credential": {"kind": "ssh", "key": "k"}}})
        self.assertEqual((s, b["code"]), (422, "ssh_host_unverified"))


class Hardening(Base):
    def setUp(self):
        super().setUp()
        self.init()
        self.repo = os.path.join(self.ws, "repo")

    def test_ssh_pin_values_are_shell_quoted(self):
        import shlex
        from egret_dbt_server.gitops import Git, Remote

        g = Git(self.repo, self.repo, "main")
        for bad in ["a;touch /tmp/pwn", "$(id)", "`id`", "a${IFS}b", "a b", "a'b"]:
            r = Remote({"pin": {"ssh": True, "ip": "10.0.0.1", "host": bad, "port": 22},
                        "credential": {"kind": "ssh", "key": "k"}})
            d = tempfile.mkdtemp()
            env = g._env(r, d)
            toks = shlex.split(env["GIT_SSH_COMMAND"])
            self.assertIn(f"HostKeyAlias={bad}", toks, bad)
            self.assertNotIn("touch", [t for t in toks if not t.startswith("HostKeyAlias")])

    def test_dotgit_is_refused_in_any_case_and_through_symlinks(self):
        for p in [".GIT/config", ".Git/HEAD", "models/.gIt/x"]:
            s, b = self.call("GET", "/fs/file?path=" + urllib.request.quote(p))
            self.assertEqual((s, b["code"]), (400, "invalid_path"), p)
        # project at the repo root: a link to .git must not expose it
        self.ctx["subdirectory"] = ""
        os.symlink(".git", os.path.join(self.repo, "g"))
        s, b = self.call("GET", "/fs/file?path=g/config")
        self.assertEqual((s, b["code"]), (400, "invalid_path"))
        s, _ = self.call("PUT", "/fs/file?path=g/hooks/pre-commit", {"content": "x"})
        self.assertEqual(s, 400)
        self.assertFalse(os.path.exists(os.path.join(self.repo, ".git", "hooks", "pre-commit")))
        s, _ = self.call("DELETE", "/fs/file?path=g/config")
        self.assertEqual(s, 400)
        self.assertTrue(os.path.exists(os.path.join(self.repo, ".git", "config")))

    def test_delete_and_move_act_on_the_link_not_its_target(self):
        proj = os.path.join(self.repo, "proj")
        os.symlink("models", os.path.join(proj, "m"))
        self.assertEqual(self.call("POST", "/fs/move", {"from": "m", "to": "m2"})[0], 200)
        self.assertTrue(os.path.islink(os.path.join(proj, "m2")))
        self.assertTrue(os.path.isfile(os.path.join(proj, "models", "a.sql")))
        self.assertEqual(self.call("DELETE", "/fs/file?path=m2")[0], 204)
        self.assertFalse(os.path.lexists(os.path.join(proj, "m2")))
        self.assertTrue(os.path.isfile(os.path.join(proj, "models", "a.sql")))

    def test_subdirectory_symlink_out_of_the_repo_is_refused(self):
        os.symlink("/etc", os.path.join(self.repo, "out"))
        self.ctx["subdirectory"] = "out"
        s, b = self.call("GET", "/fs/list")
        self.assertIn(s, (400, 404))

    def test_diff_does_not_read_through_a_symlink(self):
        secret = os.path.join(self.tmp, "secret.txt")
        with open(secret, "w") as f:
            f.write("TOPSECRET")
        a = os.path.join(self.repo, "proj", "models", "a.sql")
        os.unlink(a)
        os.symlink(secret, a)
        s, b = self.call("GET", "/git/diff?path=models/a.sql")
        self.assertNotIn("TOPSECRET", json.dumps(b))

    def test_status_does_not_wait_for_a_long_network_operation(self):
        got = threading.Event()
        release = threading.Event()

        def hold():
            with self.srv.app.git_lock:  # a pull/push in flight
                got.set()
                release.wait(30)

        t = threading.Thread(target=hold, daemon=True)
        t.start()
        got.wait(5)
        try:
            import socket

            socket.setdefaulttimeout(5)
            for path in ["/git/status", "/git/branches", "/fs/list"]:
                s, _ = self.call("GET", path)
                self.assertEqual(s, 200, path)
        finally:
            socket.setdefaulttimeout(None)
            release.set()
            t.join()

    def test_bad_content_length_is_400(self):
        import http.client

        c = http.client.HTTPConnection("127.0.0.1", self.srv.server_address[1])
        c.putrequest("POST", "/git/commit")
        c.putheader("Authorization", f"Bearer {TOKEN}")
        c.putheader("Content-Length", "-5")
        c.endheaders()
        r = c.getresponse()
        r.read()
        c.close()
        self.assertEqual(r.status, 400)

    def test_list_is_capped(self):
        from egret_dbt_server import fsops

        d = os.path.join(self.repo, "proj", "many")
        os.makedirs(d)
        for i in range(fsops.MAX_ENTRIES + 5):
            open(os.path.join(d, f"f{i}"), "w").close()
        s, b = self.call("GET", "/fs/list?path=many")
        self.assertEqual(s, 200)
        self.assertEqual(len(b["entries"]), fsops.MAX_ENTRIES)


if __name__ == "__main__":
    unittest.main()


class DefaultBranchAndSubdirectory(Base):
    """M1: a changed default branch is checked out by the next /init. L3: a missing subdirectory."""

    def setUp(self):
        super().setUp()
        seed = os.path.join(self.tmp, "seed")
        sh("git", "checkout", "-q", "-b", "develop", cwd=seed)
        with open(os.path.join(seed, "proj", "models", "b.sql"), "w") as f:
            f.write("select 2\n")
        sh("git", "add", "-A", cwd=seed)
        sh("git", "commit", "-qm", "develop", cwd=seed)
        sh("git", "push", "-q", self.origin, "develop", cwd=seed)
        self.repo = os.path.join(self.ws, "repo")

    def reinit(self, branch, sub=None):
        return self.call("POST", "/init", {"repo_url": self.origin, "branch": branch,
                                            "subdirectory": sub or self.sub}, ctx=False)

    def head(self):
        out = subprocess.run(["git", "symbolic-ref", "--short", "HEAD"], cwd=self.repo,
                             env=GIT_ENV, capture_output=True, check=True)
        return out.stdout.decode().strip()

    def test_a_new_default_branch_is_checked_out_on_the_next_init(self):
        self.init()
        self.assertEqual(self.head(), "main")
        s, b = self.reinit("develop")
        self.assertEqual(s, 200, b)
        self.assertEqual(self.head(), "develop")
        self.assertTrue(os.path.isfile(os.path.join(self.repo, "proj", "models", "b.sql")))

    def test_an_unchanged_default_branch_leaves_a_feature_branch_alone(self):
        self.init()
        sh("git", "checkout", "-q", "-b", "feature/x", cwd=self.repo)
        self.assertEqual(self.reinit("main")[0], 200)
        self.assertEqual(self.head(), "feature/x")

    def test_uncommitted_changes_warn_keep_the_data_and_do_not_fail(self):
        self.init()
        mine = os.path.join(self.repo, "proj", "models", "a.sql")
        with open(mine, "w") as f:
            f.write("select 99\n")
        s, b = self.reinit("develop")
        self.assertEqual(s, 200, b)
        self.assertTrue(b["warning"].startswith("default_branch_pending: "), b)
        self.assertIn("proj/models/a.sql", b["warning"])
        self.assertNotIn(self.repo, b["warning"])
        self.assertEqual(self.head(), "main")
        with open(mine) as f:
            self.assertEqual(f.read(), "select 99\n")
        # still pending on the next init, and gone once the change is
        self.assertTrue(self.reinit("develop")[1]["warning"])
        sh("git", "checkout", "--", ".", cwd=self.repo)
        s, b = self.reinit("develop")
        self.assertEqual((s, b["warning"]), (200, None))
        self.assertEqual(self.head(), "develop")

    def test_an_untracked_file_in_the_way_warns_and_names_it(self):
        self.init()
        mine = os.path.join(self.repo, "proj", "models", "b.sql")
        with open(mine, "w") as f:
            f.write("mine\n")
        s, b = self.reinit("develop")
        self.assertEqual(s, 200, b)
        self.assertIn("proj/models/b.sql", b["warning"])
        self.assertEqual(self.head(), "main")
        with open(mine) as f:
            self.assertEqual(f.read(), "mine\n")

    def test_an_ignored_file_the_branch_tracks_warns_and_is_kept(self):
        self.init()
        mine = os.path.join(self.repo, "proj", "models", "b.sql")
        with open(mine, "w") as f:
            f.write("MINE-SECRET\n")
        with open(os.path.join(self.repo, ".git", "info", "exclude"), "a") as f:
            f.write("proj/models/b.sql\n")
        sh("git", "status", "--short", cwd=self.repo)
        s, b = self.reinit("develop")
        self.assertEqual(s, 200, b)
        self.assertIn("proj/models/b.sql", b["warning"])
        self.assertEqual(self.head(), "main")
        with open(mine) as f:
            self.assertEqual(f.read(), "MINE-SECRET\n")

    def test_an_ignored_file_the_branch_does_not_track_does_not_block(self):
        self.init()
        os.makedirs(os.path.join(self.repo, "target"), exist_ok=True)
        with open(os.path.join(self.repo, "target", "x.json"), "w") as f:
            f.write("{}")
        with open(os.path.join(self.repo, ".git", "info", "exclude"), "a") as f:
            f.write("target/\n")
        s, b = self.reinit("develop")
        self.assertEqual((s, b["warning"]), (200, None))
        self.assertEqual(self.head(), "develop")

    def test_the_warning_lists_a_few_files_and_counts_the_rest(self):
        self.init()
        for n in range(8):
            with open(os.path.join(self.repo, f"f{n}.txt"), "w") as f:
                f.write("x")
        sh("git", "add", "-A", cwd=self.repo)
        sh("git", "commit", "-qm", "more", cwd=self.repo)
        for n in range(8):
            with open(os.path.join(self.repo, f"f{n}.txt"), "w") as f:
                f.write("y")
        b = self.reinit("develop")[1]
        self.assertIn("+3 more", b["warning"])
        self.assertNotIn("\n", b["warning"])

    def test_a_default_branch_missing_on_the_remote_is_its_own_code(self):
        self.init()
        s, b = self.reinit("nope")
        self.assertEqual((s, b["code"]), (422, "default_branch_not_found"), b)
        self.assertEqual(self.head(), "main")
        s, b = self.call("POST", "/init", {"repo_url": self.origin, "branch": "main"}, ctx=False)
        self.assertEqual(s, 200, b)  # the marker did not move

    def test_a_first_clone_of_a_missing_branch_is_the_same_code(self):
        s, b = self.reinit("nope")
        self.assertEqual((s, b["code"]), (422, "default_branch_not_found"), b)

    def test_a_missing_subdirectory_is_a_clear_init_error(self):
        s, b = self.reinit("main", sub="nope")
        self.assertEqual((s, b["code"]), (422, "subdirectory_not_found"))
        self.assertEqual(b["error"], "the project subdirectory is not in the repository")
        self.assertEqual(self.reinit("main")[0], 200)  # the clone stays usable for a fixed project
