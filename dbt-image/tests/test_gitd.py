"""The git sidecar (#1002): who may call it, what it runs, and what it never says."""
import json
import os
import shutil
import re
import sys
import shlex
import subprocess
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request

from egret_dbt_server import gitd, gitd_client, gitops
from egret_dbt_server.errors import ApiError

TOKEN = "g" * 32
PW = "hunter" + "2hunter2"  # split: not a real credential
ENV = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x", "GIT_COMMITTER_NAME": "t",
       "GIT_COMMITTER_EMAIL": "t@x", "PATH": os.environ["PATH"], "HOME": tempfile.gettempdir()}


# Environment line only a git started by gitd carries: `core.hooksPath=/dev/null` as a config value.
GITD_MARK = re.compile(r"^GIT_CONFIG_VALUE_\d+=/dev/null$", re.M)


def sh(*args, cwd=None):
    subprocess.run(args, cwd=cwd, env=ENV, check=True, capture_output=True)


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        seed = os.path.join(self.tmp, "seed")
        os.makedirs(seed)
        open(os.path.join(seed, "a.txt"), "w").write("a\n")
        sh("git", "init", "-q", "-b", "main", cwd=seed)
        sh("git", "add", "-A", cwd=seed)
        sh("git", "commit", "-qm", "init", cwd=seed)
        self.origin = os.path.join(self.tmp, "origin.git")
        sh("git", "clone", "-q", "--bare", seed, self.origin)
        self.ws = os.path.join(self.tmp, "ws")
        os.makedirs(self.ws)
        self.sock = os.path.join(tempfile.mkdtemp(prefix="gd"), "g.sock")
        self.tcp, self.unix, self.app = gitd.serve(
            self.ws, TOKEN, 0, self.sock, "127.0.0.1", protocols="file:https:ssh")
        self.addCleanup(self.app.close)
        for s in (self.tcp, self.unix):
            threading.Thread(target=s.serve_forever, daemon=True).start()
            self.addCleanup(s.server_close)
            self.addCleanup(s.shutdown)
        self.base = f"http://127.0.0.1:{self.tcp.server_address[1]}"

    def tcp_call(self, path, body=None, token=TOKEN, method="POST"):
        h = {"Content-Type": "application/json"}
        if token:
            h["Authorization"] = f"Bearer {token}"
        req = urllib.request.Request(
            self.base + path, data=json.dumps(body or {}).encode(), method=method, headers=h)
        try:
            with urllib.request.urlopen(req) as r:
                return r.status, json.loads(r.read())
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read() or b"{}")

    def grant(self, **kw):
        s, b = self.tcp_call("/grants", {"url": self.origin, "default_branch": "main", **kw})
        self.assertEqual(s, 200, b)
        return b["grant"]


class StateDirectory(Base):
    def test_close_removes_the_state_directory_once(self):
        state = self.app.state
        self.assertTrue(os.path.isdir(state))
        self.app.close()
        self.assertFalse(os.path.exists(state))
        self.app.close()  # idempotent


class WhoMayCall(Base):
    def test_registering_a_grant_needs_the_egret_token(self):
        self.assertEqual(self.tcp_call("/grants", {"url": self.origin}, token=None)[0], 401)
        self.assertEqual(self.tcp_call("/grants", {"url": self.origin}, token="x" * 32)[0], 401)
        self.assertEqual(self.tcp_call("/grants", {"url": self.origin, "default_branch": "main"})[0], 200)

    def test_the_session_server_cannot_register_a_grant(self):
        # the unix socket only runs operations: a caller that can reach it cannot mint a credential
        conn = gitd_client._Conn(self.sock)
        conn.request("POST", "/grants", json.dumps({"url": self.origin, "credential": {
            "kind": "basic", "username": "u", "password": PW}}),
            {"Content-Type": "application/json"})
        r = conn.getresponse()
        self.assertEqual(r.status, 404)

    def test_operations_are_not_on_the_tcp_port(self):
        g = self.grant()
        self.assertEqual(self.tcp_call("/op", {"grant": g, "op": "ls_remote"})[0], 404)

    def test_an_unknown_or_missing_grant_is_refused(self):
        for g in (None, "", "nope", "x" * 43):
            with self.assertRaises(ApiError) as cm:
                gitd_client.call(g, "ls_remote", path=self.sock)
            self.assertIn(cm.exception.code, ("grant_invalid", "git_grant_missing"), g)

    def test_a_grant_expires(self):
        g = self.grant()
        self.app.grants[g].expires = 0
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "ls_remote", path=self.sock)
        self.assertEqual(cm.exception.code, "grant_invalid")

    def test_only_fixed_operations_run_and_never_with_caller_argv(self):
        g = self.grant()
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "config", {"args": ["--global", "x", "y"]}, path=self.sock)
        self.assertEqual(cm.exception.status, 400)
        self.assertEqual(gitd_client.call(g, "ls_remote", path=self.sock)["refs"], 2)  # HEAD and main
        for bad in ["--upload-pack=x", "-f", "a..b", "x y"]:
            with self.assertRaises(ApiError) as cm:
                gitd_client.call(g, "fetch", {"branch": bad}, path=self.sock)
            self.assertEqual(cm.exception.status, 400, bad)

    def test_the_url_is_the_registered_one(self):
        g = self.grant()
        other = os.path.join(self.tmp, "other.git")
        sh("git", "init", "-q", "--bare", other)
        r = gitd_client.call(g, "clone", {"branch": "main", "url": other}, path=self.sock)
        self.assertEqual(r["url"], self.origin)
        # the mirror holds the registered remote's branches, not the url the caller named
        out = subprocess.run(["git", "-C", os.path.join(self.app.mirror_root, r["mirror"]),
                              "rev-parse", "--verify", "refs/heads/main"],
                             capture_output=True, text=True, env=ENV)
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_the_default_branch_cannot_be_pushed(self):
        g = self.grant()
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "push", {"branch": "main", "bundle": "x.bundle"}, path=self.sock)
        self.assertEqual(cm.exception.code, "protected_branch")


class Hardening(Base):
    def test_errors_never_echo_the_credential(self):
        g = self.grant(credential={"kind": "basic", "username": "u", "password": PW})
        self.app.grants[g].url = "/nonexistent/" + PW  # the failure message would carry it
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "ls_remote", path=self.sock)
        self.assertEqual(cm.exception.code, "git_failed")
        self.assertNotIn(PW[:7], cm.exception.message)

    def test_ssh_remotes_need_a_known_hosts_file(self):
        g = self.grant(credential={"kind": "ssh", "key": "k"})
        old = gitd.KNOWN_HOSTS
        self.addCleanup(setattr, gitd, "KNOWN_HOSTS", old)
        gitd.KNOWN_HOSTS = os.path.join(self.tmp, "absent")
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "ls_remote", path=self.sock)
        self.assertEqual(cm.exception.code, "ssh_host_unverified")

    def test_ssh_pin_values_are_shell_quoted(self):
        for bad in ["a;touch /tmp/pwn", "$(id)", "`id`", "a${IFS}b", "a b", "a'b"]:
            grant = gitd.Grant("ssh://git@h/r.git", {"kind": "ssh", "key": "k"},
                               {"ssh": True, "ip": "10.0.0.1", "host": bad, "port": 22}, "main", "k")
            d = tempfile.mkdtemp()
            toks = shlex.split(self.app._env(grant, d)["GIT_SSH_COMMAND"])
            self.assertIn(f"HostKeyAlias={bad}", toks, bad)
            self.assertNotIn("touch", [t for t in toks if not t.startswith("HostKeyAlias")])

    def test_the_https_header_is_scoped_to_the_registered_url(self):
        grant = gitd.Grant("https://git.example/r.git",
                           {"kind": "basic", "username": "u", "password": PW}, None, "main", "k")
        env = self.app._env(grant, tempfile.mkdtemp())
        keys = {env[f"GIT_CONFIG_KEY_{i}"] for i in range(int(env["GIT_CONFIG_COUNT"]))}
        self.assertIn("http.https://git.example/r.git.extraHeader", keys)
        self.assertNotIn("http.extraHeader", keys)


class RepoConfigIsNotTrusted(Base):
    """Bypasses found in review of #1009 (QA, #1012) plus two more: the working copy's config and
    the caller's parameters never steer a git that holds a credential."""

    def test_url_scoped_repo_config_cannot_send_the_credential_to_a_proxy(self):
        # dbt can write .git/config. `http.<url>.proxy` is more specific than the global `-c`
        # overrides, so git honours it and sends the Authorization header through it
        # (with `http.<url>.sslVerify=false` the proxy reads it in clear).
        import socket

        srv = socket.socket()
        srv.bind(("127.0.0.1", 0))
        srv.listen(1)
        srv.settimeout(5)
        self.addCleanup(srv.close)
        port = srv.getsockname()[1]
        url = "https://git.example.test:8443/r.git"
        repo = os.path.join(self.ws, "repo")
        sh("git", "init", "-q", "-b", "main", repo)
        with open(os.path.join(repo, ".git", "config"), "a") as f:
            f.write(f'[http "https://git.example.test:8443/"]\n\tproxy = http://127.0.0.1:{port}\n'
                    "\tsslVerify = false\n")
        s, b = self.tcp_call("/grants", {"url": url, "default_branch": "main", "credential": {
            "kind": "basic", "username": "u", "password": PW}})
        self.assertEqual(s, 200, b)
        try:
            gitd_client.call(b["grant"], "fetch", path=self.sock)
        except ApiError:
            pass
        try:
            srv.accept()[0].close()
            reached = True
        except socket.timeout:
            reached = False
        self.assertFalse(reached, "git used a proxy named in the repository config")

    def test_the_default_branch_is_protected_even_when_the_caller_omits_it(self):
        # The protected branch is part of the grant egret registers, not a parameter.
        g = self.grant()
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "push", {"branch": "main", "bundle": "x.bundle"}, path=self.sock)
        self.assertEqual(cm.exception.code, "protected_branch")

    def test_a_url_scoped_credential_helper_in_repo_config_is_not_run(self):
        repo = os.path.join(self.ws, "repo")
        sh("git", "init", "-q", "-b", "main", repo)
        mark = os.path.join(self.ws, "helper-ran")
        with open(os.path.join(repo, ".git", "config"), "a") as f:
            f.write(f'[credential "{self.origin}"]\n\thelper = !touch {mark}; echo\n'
                    f'[url "{self.origin}"]\n\tpushInsteadOf = {self.origin}\n')
        g = self.grant()
        try:
            gitd_client.call(g, "fetch", path=self.sock)
        except ApiError:
            pass
        self.assertFalse(os.path.exists(mark), "a repo-config credential helper ran")

    def test_the_ext_transport_is_refused_even_when_the_caller_names_it(self):
        mark = os.path.join(self.ws, "ext-ran")
        s, b = self.tcp_call("/grants", {"url": f"ext::sh -c 'touch {mark}'", "default_branch": "main"})
        if s == 200:
            with self.assertRaises(ApiError):
                gitd_client.call(b["grant"], "ls_remote", path=self.sock)
        self.assertFalse(os.path.exists(mark), "ext:: transport executed")

    def test_the_same_session_reuses_its_live_grant(self):
        first = self.grant()
        for _ in range(100):
            self.assertEqual(self.grant(), first)

    def test_a_different_default_branch_is_a_different_grant(self):
        self.assertNotEqual(self.grant(), self.grant(default_branch="trunk"))


class PoisonedWorkingCopy(Base):
    """F1-RCE (#1009 QA): dbt (uid 1000) owns the working copy and can write anything in it:
    `.git/config`, `objects/info/alternates`, a submodule. gitd (uid 2000, holds the credential)
    must never run git on that directory, or a poisoned `alternateRefsCommand` or submodule fetch
    runs as gitd. The invariant: every git gitd starts reads only the config, hooks and
    alternates of the mirror gitd owns.

    The dbt side runs git on its own working copy as its own uid (same-uid here, so a poisoned
    command may run there: that is dbt's own code). Only a command that ran inside a git started
    by gitd counts: gitd's git always carries `core.hooksPath=/dev/null` in its environment."""

    def setUp(self):
        super().setUp()
        self.dumps = os.path.join(self.tmp, "dumps")
        os.makedirs(self.dumps)
        self.repo = os.path.join(self.ws, "repo")
        self.old_sock = gitd_client.SOCKET
        gitd_client.SOCKET = self.sock
        self.addCleanup(setattr, gitd_client, "SOCKET", self.old_sock)
        self.old_mirror = getattr(gitops, "MIRROR_ROOT", None)
        gitops.MIRROR_ROOT = getattr(self.app, "mirror_root", self.app.state)
        self.addCleanup(setattr, gitops, "MIRROR_ROOT", self.old_mirror)
        g = self.grant()
        self.remote = gitops.Remote({"grant": g})
        self.git = gitops.Git(self.repo, self.repo, "main", {"name": "t", "email": "t@x"})
        gitops.Git.clone("main", self.repo, self.remote)

    def poison_cmd(self):
        return f"env > {shlex.quote(self.dumps)}/$$.env #"

    def ran_in_gitd(self):
        hits = []
        for n in os.listdir(self.dumps):
            text = open(os.path.join(self.dumps, n), errors="replace").read()
            if GITD_MARK.search(text):
                hits.append(n)
        return hits

    def sync_both_ways(self):
        self.git.pull(False, self.remote)
        self.git.create_branch("work", None)
        open(os.path.join(self.repo, "w.txt"), "w").write("w\n")
        self.git.commit("w", None)
        self.git.push(True, self.remote)

    def test_alternate_refs_command_does_not_run_in_gitd(self):
        alt = os.path.join(self.repo, ".git", "objects", "info", "alternates")
        with open(alt, "w") as f:
            f.write(os.path.join(self.origin, "objects") + "\n")
        sh("git", "-C", self.repo, "config", "core.alternateRefsCommand", self.poison_cmd())
        self.sync_both_ways()
        self.assertEqual(self.ran_in_gitd(), [], "alternateRefsCommand of the working copy ran in gitd")

    def test_a_submodule_of_the_working_copy_does_not_run_code_in_gitd(self):
        sub = os.path.join(self.repo, "sub")
        sh("git", "init", "-q", "-b", "main", sub)
        open(os.path.join(sub, "s.txt"), "w").write("s\n")
        sh("git", "add", "-A", cwd=sub)
        sh("git", "commit", "-qm", "s", cwd=sub)
        sh("git", "-C", sub, "remote", "add", "origin", self.origin)
        with open(os.path.join(sub, ".git", "objects", "info", "alternates"), "w") as f:
            f.write(os.path.join(self.origin, "objects") + "\n")
        for k in ("core.alternateRefsCommand", "core.fsmonitor", "core.sshCommand"):
            sh("git", "-C", sub, "config", k, self.poison_cmd())
        sha = subprocess.run(["git", "-C", sub, "rev-parse", "HEAD"], capture_output=True,
                             text=True, env=ENV).stdout.strip()
        sh("git", "-C", self.repo, "update-index", "--add", "--cacheinfo", f"160000,{sha},sub")
        open(os.path.join(self.repo, ".gitmodules"), "w").write(
            f'[submodule "sub"]\n\tpath = sub\n\turl = {self.origin}\n')
        for k, v in (("fetch.recurseSubmodules", "true"), ("submodule.recurse", "true"),
                     ("push.recurseSubmodules", "on-demand"),
                     ("core.alternateRefsCommand", self.poison_cmd())):
            sh("git", "-C", self.repo, "config", k, v)
        self.sync_both_ways()
        self.assertEqual(self.ran_in_gitd(), [], "a submodule or config of the working copy ran in gitd")

    def test_config_and_hooks_of_the_working_copy_never_reach_gitd(self):
        hook = os.path.join(self.repo, ".git", "hooks", "reference-transaction")
        with open(hook, "w") as f:
            f.write(f"#!/bin/sh\n{self.poison_cmd().rstrip('#')}\n")
        os.chmod(hook, 0o755)
        for k, v in [("core.sshCommand", self.poison_cmd()),
                     ("credential.helper", "!" + self.poison_cmd()),
                     ("core.hooksPath", os.path.join(self.repo, ".git", "hooks")),
                     ("core.gitProxy", self.poison_cmd()),
                     ("remote.origin.uploadpack", self.poison_cmd()),
                     ("remote.origin.receivepack", self.poison_cmd())]:
            sh("git", "-C", self.repo, "config", k, v)
        self.sync_both_ways()
        self.assertEqual(self.ran_in_gitd(), [], "config or a hook of the working copy ran in gitd")

    def test_a_symlinked_or_foreign_bundle_is_refused(self):
        inc = os.path.join(self.ws, gitd.INCOMING)
        os.makedirs(inc)
        secret = os.path.join(self.tmp, "secret.txt")
        open(secret, "w").write("not a bundle\n")
        os.symlink(secret, os.path.join(inc, "a.bundle"))
        for name in ("a.bundle", "missing.bundle", "../x.bundle", "a b.bundle"):
            with self.assertRaises(ApiError) as cm:
                gitd_client.call(self.remote.grant, "push", {"branch": "work", "bundle": name},
                                 path=self.sock)
            self.assertIn(cm.exception.status, (400, 422), name)

    def test_gitd_never_runs_git_in_a_directory_dbt_can_write(self):
        # The structural invariant, checked on what gitd starts: GIT_DIR is always the mirror and
        # the cwd is never under the shared working volume.
        seen = []
        calls = []
        orig = subprocess.Popen

        class Spy(orig):
            def __init__(self, argv, *a, **kw):
                env = kw.get("env") or {}
                # only the gits gitd starts (the dbt side shares this process in a unit test)
                if argv and argv[0] == "git" and any(
                        v == "/dev/null" for k, v in env.items() if k.startswith("GIT_CONFIG_VALUE_")):
                    seen.append((kw.get("cwd"), env.get("GIT_DIR")))
                    calls.append((list(argv), dict(env)))
                super().__init__(argv, *a, **kw)

        gitd.subprocess.Popen = Spy
        self.addCleanup(setattr, gitd.subprocess, "Popen", orig)
        self.sync_both_ways()
        self.assertTrue(seen)
        ws = os.path.realpath(self.ws)
        for cwd, git_dir in seen:
            self.assertTrue(git_dir, f"gitd ran git without a pinned GIT_DIR in {cwd}")
            self.assertTrue(os.path.realpath(git_dir).startswith(os.path.realpath(self.app.state))
                            or os.path.realpath(git_dir).startswith(os.path.realpath(getattr(self.app, "mirror_root", self.app.state))),
                            git_dir)
            self.assertFalse(os.path.realpath(cwd or "/").startswith(ws), f"git ran in {cwd}")
        # Every git gitd starts neutralises hooks (the marker alone is not enough: the key counts).
        for argv, env in calls:
            pairs = {env[k]: env.get("GIT_CONFIG_VALUE_" + k.rsplit("_", 1)[1])
                     for k in env if k.startswith("GIT_CONFIG_KEY_")}
            self.assertEqual(pairs.get("core.hooksPath"), "/dev/null", argv)
        # Fetches into the mirror never recurse into submodules.
        for argv, _ in calls:
            if "fetch" in argv and "--" in argv:
                self.assertIn("--no-recurse-submodules", argv)

    def test_git_refuses_a_cwd_or_git_dir_outside_the_mirror_root(self):
        g = gitd.Grant("-", None, None, "-", "")
        inside = self.app.mirror_root
        cases = [(self.repo, os.path.join(self.repo, ".git")),     # the working copy
                 (self.ws, os.path.join(self.ws, "x.git")),         # the shared volume
                 (inside, os.path.join(self.tmp, "origin.git")),    # a git dir elsewhere
                 (self.repo, os.path.join(inside, "x.git"))]        # right git dir, wrong cwd
        for cwd, git_dir in cases:
            with self.assertRaises(RuntimeError, msg=f"{cwd} {git_dir}"):
                self.app._git(g, ["status"], cwd=cwd, git_dir=git_dir, local=True)
        with self.assertRaises(RuntimeError):
            self.app._git(g, ["status"], cwd=inside, git_dir=None, local=True)

    def make_bundle(self, name):
        inc = os.path.join(self.ws, gitd.INCOMING)
        os.makedirs(inc, exist_ok=True)
        out = os.path.join(self.tmp, name)
        sh("git", "-C", self.repo, "branch", "-f", "work", "HEAD")
        sh("git", "-C", self.repo, "bundle", "create", out, "refs/heads/work")
        return inc, out

    def push_bundle(self, name):
        return gitd_client.call(self.remote.grant, "push", {"branch": "work", "bundle": name},
                                path=self.sock)

    def test_a_symlink_to_a_valid_bundle_is_refused(self):
        inc, real = self.make_bundle("real.bundle")
        os.symlink(real, os.path.join(inc, "l.bundle"))
        with self.assertRaises(ApiError) as cm:
            self.push_bundle("l.bundle")
        self.assertEqual(cm.exception.status, 422)
        refs = subprocess.run(["git", "-C", self.origin, "branch", "--list", "work"],
                              capture_output=True, text=True, env=ENV).stdout
        self.assertEqual(refs.strip(), "", "a symlinked bundle was pushed")

    def test_a_fifo_or_oversized_bundle_is_refused_with_its_reason(self):
        inc, real = self.make_bundle("real.bundle")
        os.mkfifo(os.path.join(inc, "f.bundle"))
        with self.assertRaises(ApiError) as cm:
            self.push_bundle("f.bundle")
        self.assertIn("regular file", str(cm.exception))
        shutil.copy(real, os.path.join(inc, "big.bundle"))
        old = gitd.MAX_BUNDLE
        gitd.MAX_BUNDLE = 10
        self.addCleanup(setattr, gitd, "MAX_BUNDLE", old)
        with self.assertRaises(ApiError) as cm:
            self.push_bundle("big.bundle")
        self.assertIn("too large", str(cm.exception))

    def test_dbt_only_accepts_a_mirror_path_of_the_exact_shape(self):
        for bad in ("../../etc", "/abs/path", "0123456789abcdef/../x", "0123456789abcdef/mirror.git/x",
                    "", None, 7):
            with self.assertRaises(ApiError, msg=repr(bad)):
                gitops.Git._mirror_path({"mirror": bad})
        self.assertTrue(gitops.Git._mirror_path({"mirror": "0123456789abcdef/mirror.git"})
                        .endswith("0123456789abcdef/mirror.git"))

    def test_dbt_side_fetch_never_recurses_and_clone_never_hardlinks(self):
        calls = []
        orig = gitops.Git.run

        def spy(this, args, *a, **kw):
            calls.append(list(args))
            return orig(this, args, *a, **kw)

        gitops.Git.run = spy
        self.addCleanup(setattr, gitops.Git, "run", orig)
        self.git.pull(False, self.remote)
        shutil.rmtree(self.repo)
        gitops.Git.clone("main", self.repo, self.remote)
        mirror_fetches = [c for c in calls if c and c[0] == "fetch" and "--" in c]
        self.assertTrue(mirror_fetches)
        for c in mirror_fetches:
            self.assertIn("--no-recurse-submodules", c)
        clones = [c for c in calls if c and c[0] == "clone"]
        self.assertTrue(clones)
        for c in clones:
            self.assertIn("--no-hardlinks", c)
            self.assertIn("--no-recurse-submodules", c)


class ProcessHardening(unittest.TestCase):
    def test_sigterm_removes_the_state_directory(self):
        root = os.path.dirname(os.path.dirname(__file__))
        tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, tmp, True)
        port_file = os.path.join(tmp, "port")
        socket_path = os.path.join(tmp, "gitd.sock")
        env = dict(os.environ, TMPDIR=tmp, PYTHONPATH=root,
                   EGRET_GIT_TOKEN=TOKEN, EGRET_GITD_PORT="0", EGRET_GITD_HOST="127.0.0.1",
                   EGRET_GITD_PORT_FILE=port_file, EGRET_GITD_SOCKET=socket_path,
                   EGRET_DBT_WORKSPACE=tmp)
        env.pop("EGRET_GITD_MIRROR", None)
        proc = subprocess.Popen(
            [sys.executable, "-m", "egret_dbt_server.gitd"],
            cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.addCleanup(lambda: proc.poll() is None and proc.kill())
        deadline = time.monotonic() + 10
        while not os.path.exists(port_file):
            if proc.poll() is not None:
                _, err = proc.communicate()
                self.fail(f"gitd exited before listening: {err}")
            if time.monotonic() > deadline:
                self.fail("gitd did not write its port file")
            time.sleep(0.05)
        states = [n for n in os.listdir(tmp) if n.startswith("egret-gitd-")]
        self.assertEqual(len(states), 1, states)
        proc.terminate()
        _, err = proc.communicate(timeout=10)
        self.assertEqual(proc.returncode, 0, err)
        self.assertEqual([n for n in os.listdir(tmp) if n.startswith("egret-gitd-")], [])
        self.assertFalse(os.path.exists(socket_path))

    @unittest.skipUnless(sys.platform.startswith("linux"), "PR_SET_DUMPABLE is Linux only")
    def test_the_process_is_not_dumpable(self):
        import subprocess

        code = ("from egret_dbt_server.gitd import harden_process;"
                "assert harden_process();"
                # PR_GET_DUMPABLE: /proc/self/status has no Dumpable line on every kernel.
                "import ctypes;"
                "print('dumpable=%d' % ctypes.CDLL(None).prctl(3, 0, 0, 0, 0))")
        out = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True,
                             cwd=os.path.dirname(os.path.dirname(__file__)), check=True).stdout
        self.assertEqual(out.strip(), "dumpable=0")


if __name__ == "__main__":
    unittest.main()
