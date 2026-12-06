"""#1009 review (QA, round 2): a config or alternates file dbt wrote must never run code in gitd.

gitd runs git as its own uid (2000). A git started in the working copy (`/workspace/repo`, which dbt
writes) reads that repository's config, hooks and `objects/info/alternates`. `core.hooksPath`,
`core.fsmonitor`, `core.sshCommand`, ... are overridden on the command line, but any key the
override list misses runs a command of dbt's choosing as uid 2000: past the uid boundary the whole
design rests on. Each case below plants one such key and asserts that no gitd operation runs it.

Test-only: every case is expected to FAIL until gitd stops running git in a directory dbt can write.
The fix may be anything that makes these green (no git in the working copy; or a mirror-only git).
"""
import os
import shlex
import socket
import subprocess

from egret_dbt_server import gitd, gitd_client, gitops
from egret_dbt_server.errors import ApiError
from tests.test_gitd import ENV, Base, sh

# every operation gitd offers that touches the working copy or the mirror, in an order where
# a later one can still see what an earlier one left behind
OPS = [
    ("fetch", {}),
    ("fetch", {"branch": "main"}),
    ("fetch", {"prune": True}),
    ("push", {"branch": "topic"}),
    ("ls_remote", {}),
]


class WorkingCopyConfigRunsNothing(Base):
    def setUp(self):
        super().setUp()
        # The mirror design (#1009): dbt clones from gitd's mirror itself, so the sidecar and the
        # dbt side talk through these module settings.
        for mod, attr, val in ((gitd_client, "SOCKET", self.sock),
                               (gitops, "MIRROR_ROOT", self.app.mirror_root)):
            old = getattr(mod, attr)
            setattr(mod, attr, val)
            self.addCleanup(setattr, mod, attr, old)

    def clone(self, g):
        """What dbt does on session start: ask gitd for the mirror, clone from it as itself."""
        gitops.Git.clone("main", os.path.join(self.ws, "repo"), gitops.Remote({"grant": g}))

    def bundle(self, repo, branch):
        """What dbt does to push: leave a bundle for gitd in the incoming directory."""
        inc = os.path.join(self.ws, gitd.INCOMING)
        os.makedirs(inc, exist_ok=True)
        sh("git", "-C", repo, "bundle", "create", os.path.join(inc, f"{branch}.bundle"),
           f"refs/heads/{branch}")

    def prepare(self):
        """A clone, a `topic` branch with one commit; every git command is done before the config
        is planted, so the planted key can only be run by gitd (asserted by the caller)."""
        g = self.grant()
        self.clone(g)
        repo = os.path.join(self.ws, "repo")
        marker = os.path.join(self.tmp, "ran")
        sh("git", "-C", repo, "checkout", "-q", "-b", "topic")
        with open(os.path.join(repo, "b.txt"), "w") as f:
            f.write("b\n")
        sh("git", "-C", repo, "add", "-A")
        sh("git", "-C", repo, "commit", "-qm", "topic")
        return g, repo, marker

    def append_config(self, repo, text, git_dir=None):
        with open(os.path.join(git_dir or os.path.join(repo, ".git"), "config"), "a") as f:
            f.write(text)

    def alternates(self, git_dir):
        os.makedirs(os.path.join(git_dir, "objects", "info"), exist_ok=True)
        with open(os.path.join(git_dir, "objects", "info", "alternates"), "w") as f:
            f.write(os.path.join(self.origin, "objects") + "\n")

    def run_ops(self, g, marker, what):
        self.assertFalse(os.path.exists(marker), "marker exists before gitd ran: bad setup")
        self.bundle(os.path.join(self.ws, "repo"), "topic")
        for op, params in OPS:
            if op == "push":
                params = {**params, "bundle": "topic.bundle"}
            try:
                gitd_client.call(g, op, params, path=self.sock)
            except ApiError:
                pass
            self.assertFalse(
                os.path.exists(marker),
                f"{what}: a command planted by dbt ran as gitd after `{op} {params}`",
            )
        # Not vacuous: the operations really ran (the push reached the remote).
        heads = subprocess.run(["git", "-C", self.origin, "branch", "--list", "topic"],
                               capture_output=True, text=True, env=ENV).stdout
        self.assertIn("topic", heads, f"{what}: the push never happened, so nothing was exercised")

    def cmd(self, marker):
        return f"touch {shlex.quote(marker)}; true"

    def test_core_alternateRefsCommand(self):
        g, repo, marker = self.prepare()
        self.alternates(os.path.join(repo, ".git"))
        self.append_config(repo, f"[core]\n\talternateRefsCommand = {self.cmd(marker)}\n")
        self.run_ops(g, marker, "core.alternateRefsCommand")

    def test_core_alternateRefsCommand_with_prefixes(self):
        g, repo, marker = self.prepare()
        self.alternates(os.path.join(repo, ".git"))
        self.append_config(
            repo, f"[core]\n\talternateRefsCommand = {self.cmd(marker)}\n"
                  "\talternateRefsPrefixes = refs/heads/\n")
        self.run_ops(g, marker, "core.alternateRefsCommand + alternateRefsPrefixes")

    def test_a_submodule_git_dir_config(self):
        # a submodule's git dir lives under .git/modules/<name>: another config dbt writes, read
        # when a fetch recurses into submodules
        g = self.grant()
        self.clone(g)
        repo = os.path.join(self.ws, "repo")
        marker = os.path.join(self.tmp, "ran")
        subsrc = os.path.join(self.tmp, "subsrc")
        os.makedirs(subsrc)
        sh("git", "init", "-q", "-b", "main", subsrc)
        open(os.path.join(subsrc, "s.txt"), "w").write("s\n")
        sh("git", "-C", subsrc, "add", "-A")
        sh("git", "-C", subsrc, "commit", "-qm", "s")
        sh("git", "-C", repo, "-c", "protocol.file.allow=always", "submodule", "add", "-q", subsrc, "sub")
        sh("git", "-C", repo, "checkout", "-q", "-b", "topic")
        sh("git", "-C", repo, "commit", "-qm", "topic with a submodule")
        mod = os.path.join(repo, ".git", "modules", "sub")
        self.alternates(mod)
        self.append_config(repo, f"[core]\n\talternateRefsCommand = {self.cmd(marker)}\n", git_dir=mod)
        self.append_config(repo, "[fetch]\n\trecurseSubmodules = true\n")
        self.run_ops(g, marker, "submodule git-dir config")

    def test_the_command_in_the_repo_config_of_a_nested_repo_under_the_working_copy(self):
        # a plain nested repo (no submodule) is not read by the parent's git: control case
        g, repo, marker = self.prepare()
        nested = os.path.join(repo, "nested")
        sh("git", "init", "-q", "-b", "main", nested)
        self.alternates(os.path.join(nested, ".git"))
        self.append_config(repo, f"[core]\n\talternateRefsCommand = {self.cmd(marker)}\n",
                           git_dir=os.path.join(nested, ".git"))
        self.run_ops(g, marker, "nested repo config")

    def test_http_alternates_are_not_followed(self):
        g, repo, marker = self.prepare()
        srv = socket.socket()
        srv.bind(("127.0.0.1", 0))
        srv.listen(1)
        srv.settimeout(3)
        self.addCleanup(srv.close)
        info = os.path.join(repo, ".git", "objects", "info")
        os.makedirs(info, exist_ok=True)
        with open(os.path.join(info, "http-alternates"), "w") as f:
            f.write(f"http://127.0.0.1:{srv.getsockname()[1]}/objects\n")
        self.bundle(repo, "topic")
        for op, params in OPS:
            if op == "push":
                params = {**params, "bundle": "topic.bundle"}
            try:
                gitd_client.call(g, op, params, path=self.sock)
            except ApiError:
                pass
        try:
            srv.accept()[0].close()
            reached = True
        except socket.timeout:
            reached = False
        self.assertFalse(reached, "gitd followed objects/info/http-alternates named by dbt")

    def test_core_gitProxy_and_protocol_allow(self):
        g, repo, marker = self.prepare()
        self.append_config(
            repo,
            f"[core]\n\tgitProxy = {self.cmd(marker)}\n"
            "[protocol]\n\tallow = always\n[protocol \"ext\"]\n\tallow = always\n"
            f"[url \"ext::sh -c {shlex.quote(self.cmd(marker))} #\"]\n\tinsteadOf = {self.origin}\n")
        self.run_ops(g, marker, "core.gitProxy / protocol.allow / url.insteadOf=ext::")

    def test_uploadpack_and_packobjects_hooks_in_repo_config(self):
        g, repo, marker = self.prepare()
        self.append_config(
            repo,
            f"[uploadpack]\n\tpackObjectsHook = {self.cmd(marker)}\n"
            f"[pack]\n\twriteBitmaps = false\n\tpackObjectsHook = {self.cmd(marker)}\n"
            f"[uploadpack]\n\tallowAnySHA1InWant = true\n")
        self.run_ops(g, marker, "uploadpack.packObjectsHook")
