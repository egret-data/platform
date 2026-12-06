"""The git sidecar (#1002): who may call it, what it runs, and what it never says."""
import json
import os
import sys
import shlex
import subprocess
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

from egret_dbt_server import gitd, gitd_client
from egret_dbt_server.errors import ApiError

TOKEN = "g" * 32
PW = "hunter" + "2hunter2"  # split: not a real credential
ENV = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x", "GIT_COMMITTER_NAME": "t",
       "GIT_COMMITTER_EMAIL": "t@x", "PATH": os.environ["PATH"], "HOME": tempfile.gettempdir()}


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
        gitd_client.call(g, "clone", {"branch": "main", "url": other}, path=self.sock)
        out = subprocess.run(["git", "-C", os.path.join(self.ws, "repo"), "config", "remote.origin.url"],
                             capture_output=True, text=True, env=ENV).stdout.strip()
        self.assertEqual(out, self.origin)

    def test_the_default_branch_cannot_be_pushed(self):
        g = self.grant()
        gitd_client.call(g, "clone", {"branch": "main"}, path=self.sock)
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "push", {"branch": "main"}, path=self.sock)
        self.assertEqual(cm.exception.code, "protected_branch")


class Hardening(Base):
    def test_repository_config_cannot_redirect_or_run_code(self):
        g = self.grant()
        gitd_client.call(g, "clone", {"branch": "main"}, path=self.sock)
        repo = os.path.join(self.ws, "repo")
        marker = os.path.join(self.tmp, "ran")
        hook = os.path.join(repo, ".git", "hooks", "reference-transaction")
        with open(hook, "w") as f:
            f.write(f"#!/bin/sh\ntouch {shlex.quote(marker)}\n")
        os.chmod(hook, 0o755)
        for k, v in [("core.fsmonitor", f"touch {marker}; echo"),
                     ("core.sshCommand", f"touch {marker}"),
                     ("credential.helper", f"!touch {marker}; true"),
                     ("core.hooksPath", os.path.join(repo, ".git", "hooks"))]:
            sh("git", "-C", repo, "config", k, v)
        gitd_client.call(g, "fetch", path=self.sock)
        self.assertFalse(os.path.exists(marker), "repository config or a hook ran in the sidecar")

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
        # The guard is the `default_branch` param, which the (dbt uid) caller supplies. A caller
        # holding the handle can omit it. The grant egret registers should carry the branch.
        s, b = self.tcp_call("/grants", {"url": self.origin, "default_branch": "main"})
        self.assertEqual(s, 200, b)
        g = b["grant"]
        gitd_client.call(g, "clone", {"branch": "main"}, path=self.sock)
        repo = os.path.join(self.ws, "repo")
        sh("git", "-C", repo, "commit", "-q", "--allow-empty", "-m", "direct")
        with self.assertRaises(ApiError) as cm:
            gitd_client.call(g, "push", {"branch": "main"}, path=self.sock)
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


class ProcessHardening(unittest.TestCase):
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
