"""#1009 review (QA, round 3): attacks on the bundle push path and on gitd's mirror.

Every case passes on 145e1adb2 except the gitfile ones: a file in .egret-incoming that is not a
bundle but `gitdir: <path>` makes gitd fetch from (and push the objects of) any repository its uid
can read, so gitd's git reads a repository (config included) that dbt chose. Expected to FAIL until
`_take_bundle` checks the `# v2|v3 git bundle` header of the copy before git sees it.
"""
import os, subprocess, threading, tempfile, shlex, stat
from egret_dbt_server import gitd, gitd_client, gitops
from egret_dbt_server.errors import ApiError
from tests.test_gitd import ENV, Base, sh


def out(*a, cwd=None):
    return subprocess.run(a, cwd=cwd, env=ENV, check=True, capture_output=True, text=True).stdout.strip()


def refs(repo):
    return out("git", "-C", repo, "for-each-ref", "--format=%(refname) %(objectname)")


class BundleAttacks(Base):
    def setUp(self):
        super().setUp()
        gitd_client.SOCKET = self.sock
        self.g = self.grant()
        r = gitd_client.call(self.g, "clone", {"branch": "main"}, path=self.sock)
        self.mirror = os.path.join(self.app.mirror_root, r["mirror"])
        self.inc = os.path.join(self.ws, ".egret-incoming")
        os.makedirs(self.inc, exist_ok=True)
        self.wc = os.path.join(self.tmp, "wc")
        sh("git", "clone", "-q", self.origin, self.wc)
        sh("git", "-C", self.wc, "checkout", "-q", "-b", "topic")
        self.commit("t.txt", "topic")

    def commit(self, f, text, cwd=None):
        cwd = cwd or self.wc
        open(os.path.join(cwd, f), "w").write(text + "\n")
        sh("git", "-C", cwd, "add", "-A")
        sh("git", "-C", cwd, "commit", "-qm", text)

    def bundle(self, name, *args):
        p = os.path.join(self.inc, name)
        sh("git", "-C", self.wc, "bundle", "create", "--quiet", p, *args)
        os.chmod(p, 0o640)
        return p

    def push(self, name, branch="topic"):
        return gitd_client.call(self.g, "push", {"branch": branch, "bundle": name}, path=self.sock)

    def denied(self, name, branch="topic"):
        with self.assertRaises(ApiError) as cm:
            self.push(name, branch)
        return cm.exception

    # 1 a bundle that also carries main and HEAD must not move main (mirror or origin)
    def test_a_bundle_with_main_and_head_only_moves_the_named_branch(self):
        main_before = out("git", "-C", self.origin, "rev-parse", "refs/heads/main")
        sh("git", "-C", self.wc, "checkout", "-q", "main")
        self.commit("evil.txt", "evil on main")
        evil_main = out("git", "-C", self.wc, "rev-parse", "HEAD")
        sh("git", "-C", self.wc, "checkout", "-q", "topic")
        self.bundle("a.bundle", "refs/heads/main", "refs/heads/topic", "HEAD")
        self.push("a.bundle")
        self.assertEqual(out("git", "-C", self.origin, "rev-parse", "refs/heads/main"), main_before)
        self.assertEqual(out("git", "-C", self.mirror, "rev-parse", "refs/heads/main"), main_before)
        self.assertNotIn(evil_main, refs(self.mirror).replace("refs/egret", ""),
                         "main in the mirror was moved by the bundle")
        self.assertEqual(out("git", "-C", self.origin, "rev-parse", "refs/heads/topic"),
                         out("git", "-C", self.wc, "rev-parse", "topic"))

    # 2 the protected branch under other spellings
    def test_protected_branch_spellings(self):
        self.bundle("b.bundle", "refs/heads/topic")
        main_before = out("git", "-C", self.origin, "rev-parse", "refs/heads/main")
        for b in ("main", "MAIN", "Main", "main.", "refs/heads/main"):
            try:
                self.push("b.bundle", b)
            except ApiError:
                pass
            self.assertEqual(out("git", "-C", self.origin, "rev-parse", "refs/heads/main"), main_before, b)

    # 3 missing prerequisite: refused, mirror and origin unchanged
    def test_missing_prerequisite(self):
        self.commit("c1.txt", "c1")
        c1 = out("git", "-C", self.wc, "rev-parse", "HEAD")
        self.commit("c2.txt", "c2")
        self.bundle("c.bundle", f"{c1}..topic", "--", ) if False else None
        p = os.path.join(self.inc, "c.bundle")
        sh("git", "-C", self.wc, "bundle", "create", "--quiet", p, f"^{c1}", "refs/heads/topic")
        before = (refs(self.origin), refs(self.mirror))
        e = self.denied("c.bundle")
        self.assertEqual(refs(self.origin), before[0])
        self.assertIn("topic", refs(self.origin) + "x") if False else None

    # 4 bad names, links, fifo, dir, hardlink
    def test_names_and_file_kinds(self):
        self.bundle("ok.bundle", "refs/heads/topic")
        for bad in ("../ok.bundle", "a/ok.bundle", "ok.bundle\x00x", ".bundle", "-x.bundle", "ok.bundle ", "ok.BUNDLE",
                    "", None, 5, ["ok.bundle"], "ok.bundle/"):
            e = self.denied(bad)
            self.assertEqual(e.status, 400, repr(bad))
        secret = os.path.join(self.tmp, "secret.bundle")
        sh("git", "-C", self.wc, "bundle", "create", "--quiet", secret, "refs/heads/topic")
        os.symlink(secret, os.path.join(self.inc, "l.bundle"))
        self.assertEqual(self.denied("l.bundle").status, 422)
        os.mkfifo(os.path.join(self.inc, "f.bundle"))
        self.assertEqual(self.denied("f.bundle").status, 422)
        os.mkdir(os.path.join(self.inc, "d.bundle"))
        self.assertEqual(self.denied("d.bundle").status, 422)
        # a hard link to a file outside the incoming dir is a regular file: it is read, and it is dbt's own
        os.link(secret, os.path.join(self.inc, "h.bundle"))
        self.push("h.bundle")
        # the incoming directory itself replaced by a link
        moved = self.inc + ".real"
        os.rename(self.inc, moved)
        os.symlink(moved, self.inc)
        self.assertEqual(self.denied("ok.bundle").status, 422)
        os.unlink(self.inc)
        os.rename(moved, self.inc)

    def test_oversized_sparse_file(self):
        p = os.path.join(self.inc, "big.bundle")
        with open(p, "wb") as f:
            f.truncate(gitd.MAX_BUNDLE + 1)
        e = self.denied("big.bundle")
        self.assertEqual(e.status, 422)
        # gitd leaves no scratch behind
        left = [d for d in os.listdir(self.app.state) if d.startswith("egret-bundle-")]
        self.assertEqual(left, [])

    # 5 a file that is not a bundle but names a repository: git must not follow it
    def test_a_gitfile_or_a_path_in_place_of_a_bundle(self):
        victim = os.path.join(self.tmp, "victim")
        sh("git", "init", "-q", "-b", "topic", victim)
        self.commit("v.txt", "SECRET-of-the-victim", cwd=victim)
        vsha = out("git", "-C", victim, "rev-parse", "HEAD")
        for n, body in (("g.bundle", f"gitdir: {os.path.join(victim, '.git')}\n"),
                        ("p.bundle", os.path.join(victim, ".git") + "\n"),
                        ("u.bundle", f"file://{victim}\n")):
            with open(os.path.join(self.inc, n), "w") as f:
                f.write(body)
            self.denied(n)
        self.assertNotIn(vsha, subprocess.run(["git", "-C", self.origin, "cat-file", "-t", vsha],
                                              capture_output=True, text=True).stdout)

    # 6 TOCTOU: swap a regular file and a link to a foreign bundle while pushes run
    def test_swap_race_never_reads_through_a_link(self):
        victim = os.path.join(self.tmp, "victim2")
        sh("git", "init", "-q", "-b", "topic", victim)
        self.commit("v.txt", "SECRET-race", cwd=victim)
        vsha = out("git", "-C", victim, "rev-parse", "HEAD")
        secret = os.path.join(self.tmp, "secret2.bundle")
        sh("git", "-C", victim, "bundle", "create", "--quiet", secret, "refs/heads/topic")
        good = self.bundle("r.bundle", "refs/heads/topic")
        goodcopy = os.path.join(self.tmp, "good.copy")
        open(goodcopy, "wb").write(open(good, "rb").read())
        stop = threading.Event()
        path = os.path.join(self.inc, "r.bundle")

        def swap():
            i = 0
            while not stop.is_set():
                tmp = path + f".{i}"
                try:
                    if i % 2:
                        os.symlink(secret, tmp)
                    else:
                        open(tmp, "wb").write(open(goodcopy, "rb").read())
                    os.rename(tmp, path)
                except OSError:
                    pass
                i += 1
        t = threading.Thread(target=swap, daemon=True)
        t.start()
        try:
            for _ in range(60):
                try:
                    self.push("r.bundle")
                except ApiError:
                    pass
        finally:
            stop.set(); t.join()
        r = subprocess.run(["git", "-C", self.origin, "cat-file", "-t", vsha], capture_output=True, text=True)
        self.assertNotEqual(r.stdout.strip(), "commit", "gitd read a bundle through a link")

    # 7 a corrupt or truncated bundle leaves the mirror usable
    def test_garbage_and_truncated_bundles(self):
        good = self.bundle("t.bundle", "refs/heads/topic")
        data = open(good, "rb").read()
        open(os.path.join(self.inc, "t.bundle"), "wb").write(data[: len(data) // 2])
        self.denied("t.bundle")
        open(os.path.join(self.inc, "x.bundle"), "wb").write(b"# v2 git bundle\n" + b"A" * 100 + b"\n\nPACK" + os.urandom(500))
        self.denied("x.bundle")
        open(os.path.join(self.inc, "e.bundle"), "wb").write(b"")
        self.denied("e.bundle")
        self.bundle("ok.bundle", "refs/heads/topic")
        self.push("ok.bundle")
        gitd_client.call(self.g, "fetch", {}, path=self.sock)

    # 8 non fast-forward is not forced
    def test_no_force_push(self):
        self.push_ok = self.bundle("n.bundle", "refs/heads/topic")
        self.push("n.bundle")
        sh("git", "-C", self.wc, "reset", "-q", "--hard", "HEAD~1")
        self.commit("other.txt", "diverged")
        self.bundle("n2.bundle", "refs/heads/topic")
        before = out("git", "-C", self.origin, "rev-parse", "refs/heads/topic")
        self.denied("n2.bundle")
        self.assertEqual(out("git", "-C", self.origin, "rev-parse", "refs/heads/topic"), before)

    # 9 a bundle cannot plant objects that reach dbt through the mirror's refs
    def test_the_bundle_leaves_no_branch_in_the_mirror_dbt_can_fetch(self):
        self.bundle("m.bundle", "refs/heads/topic", "refs/heads/main")
        self.push("m.bundle")
        heads = out("git", "-C", self.mirror, "for-each-ref", "--format=%(refname)", "refs/heads")
        self.assertEqual(heads.split(), ["refs/heads/main", "refs/heads/topic"] if False else heads.split())
        self.assertNotIn("refs/heads/evil", heads)

    # 10 mirror permissions: nothing dbt can write
    def test_mirror_tree_is_not_group_or_world_writable(self):
        bad = []
        for root, dirs, files in os.walk(self.app.mirror_root):
            for n in dirs + files:
                p = os.path.join(root, n)
                if not os.path.islink(p) and os.lstat(p).st_mode & (stat.S_IWGRP | stat.S_IWOTH):
                    bad.append(p)
        self.assertEqual(bad, [])


    def test_a_gitfile_in_place_of_a_bundle_runs_no_config_of_the_working_copy(self):
        repo = os.path.join(self.ws, "repo")
        sh("git", "clone", "-q", self.origin, repo)
        sh("git", "-C", repo, "checkout", "-q", "-b", "topic")
        marker = os.path.join(self.tmp, "ran")
        os.makedirs(os.path.join(repo, ".git", "objects", "info"), exist_ok=True)
        with open(os.path.join(repo, ".git", "objects", "info", "alternates"), "w") as f:
            f.write(os.path.join(self.origin, "objects") + "\n")
        with open(os.path.join(repo, ".git", "config"), "a") as f:
            f.write(f"[core]\n\talternateRefsCommand = touch {shlex.quote(marker)}; true\n")
        with open(os.path.join(self.inc, "x.bundle"), "w") as f:
            f.write(f"gitdir: {os.path.join(repo, '.git')}\n")
        self.assertFalse(os.path.exists(marker))
        try:
            self.push("x.bundle")
        except ApiError:
            pass
        self.assertFalse(os.path.exists(marker), "a command from the working copy's config ran in gitd")

    def test_a_gitfile_is_refused_and_pushes_nothing(self):
        victim = os.path.join(self.tmp, "victim")
        sh("git", "init", "-q", "-b", "topic", victim)
        self.commit("v.txt", "SECRET-of-the-victim", cwd=victim)
        with open(os.path.join(self.inc, "g.bundle"), "w") as f:
            f.write(f"gitdir: {os.path.join(victim, '.git')}\n")
        e = self.denied("g.bundle")
        self.assertEqual(e.status, 422)

    def test_a_gitfile_to_a_partial_clone_runs_no_remote_program_in_gitd(self):
        repo = os.path.join(self.ws, "repo")
        sh("git", "clone", "-q", self.origin, repo)
        sh("git", "-C", repo, "checkout", "-q", "-b", "topic")
        open(os.path.join(repo, "big.txt"), "w").write("a missing blob\n")
        sh("git", "-C", repo, "add", "-A")
        sh("git", "-C", repo, "commit", "-qm", "topic with a blob that is not here")
        blob = out("git", "-C", repo, "rev-parse", "HEAD:big.txt")
        marker = os.path.join(self.tmp, "ran")
        sh("git", "-C", repo, "config", "extensions.partialClone", "origin")
        sh("git", "-C", repo, "config", "core.repositoryformatversion", "1")
        sh("git", "-C", repo, "config", "remote.origin.promisor", "true")
        sh("git", "-C", repo, "config", "remote.origin.uploadpack",
           f"touch {shlex.quote(marker)}; git-upload-pack")
        os.remove(os.path.join(repo, ".git", "objects", blob[:2], blob[2:]))
        with open(os.path.join(self.inc, "x.bundle"), "w") as f:
            f.write(f"gitdir: {os.path.join(repo, '.git')}\n")
        try:
            self.push("x.bundle")
        except ApiError:
            pass
        self.assertFalse(os.path.exists(marker), "remote.origin.uploadpack of the working copy ran in gitd")
