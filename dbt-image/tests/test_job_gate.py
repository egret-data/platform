"""The `gate` container of a job pod (#1034): engine proxy, git ops allowlist, checkout via grant."""
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from egret_dbt_server import engine_proxy, gitd, job_gate

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
TOKEN = ".".join(["fake", "engine", "jwt", "for", "tests"])
CTL = "c" * 32
ENV = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x", "GIT_COMMITTER_NAME": "t",
       "GIT_COMMITTER_EMAIL": "t@x", "PATH": os.environ["PATH"], "HOME": tempfile.gettempdir()}


def sh(*a, cwd=None):
    subprocess.run(a, cwd=cwd, env=ENV, check=True, capture_output=True)


class Upstream(BaseHTTPRequestHandler):
    seen = []

    def log_message(self, *a):
        pass

    def do_GET(self):
        Upstream.seen.append((self.path, {**dict(self.headers), "_auth": self.headers.get_all("Authorization") or []}))
        port = self.server.server_address[1]
        if self.path.startswith("/redirect"):
            self.send_response(302)
            self.send_header("Location", "http://127.0.0.1:1/x")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        body = json.dumps({"nextUri": f"http://127.0.0.1:{port}/v1/statement/2"}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET


class ProxyBase(unittest.TestCase):
    def setUp(self):
        Upstream.seen = []
        self.up = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        threading.Thread(target=self.up.serve_forever, daemon=True).start()
        self.addCleanup(self.up.server_close)
        self.addCleanup(self.up.shutdown)
        self.proxy = engine_proxy.EngineProxy()
        self.srv = self.proxy.server(0)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.addCleanup(self.srv.server_close)
        self.addCleanup(self.srv.shutdown)
        self.base = f"http://127.0.0.1:{self.srv.server_address[1]}"

    def configure(self, **kw):
        self.proxy.configure({"host": "127.0.0.1", "port": self.up.server_address[1],
                              "http_scheme": "http", "token": TOKEN, **kw})

    def get(self, path, method="GET", headers=None, data=None):
        req = urllib.request.Request(self.base + path, method=method, headers=headers or {},
                                     data=data)
        try:
            with urllib.request.urlopen(req) as r:
                return r.status, r.read()
        except urllib.error.HTTPError as e:
            return e.code, e.read()


class Proxy(ProxyBase):
    def test_the_proxy_adds_the_token_and_drops_the_callers_credentials(self):
        self.configure()
        # lower case on purpose: a second Authorization header must not slip past the proxy's own
        import http.client
        c = http.client.HTTPConnection("127.0.0.1", self.srv.server_address[1])
        c.request("POST", "/v1/statement", body=b"select 1",
                  headers={"authorization": "Bearer forged", "Cookie": "a=b"})
        self.assertEqual(c.getresponse().status, 200)
        path, h = Upstream.seen[0]
        self.assertEqual(h["_auth"], ["Bearer " + TOKEN])
        self.assertNotIn("Cookie", h)

    def test_only_v1_paths_are_forwarded(self):
        self.configure()
        for p in ("/", "/ui/", "/v1/../etc", "/admin"):
            self.assertEqual(self.get(p)[0], 404, p)
        self.assertEqual(Upstream.seen, [])

    def test_no_engine_no_forward(self):
        self.assertEqual(self.get("/v1/info")[0], 503)
        self.assertEqual(Upstream.seen, [])

    def test_clear_stops_forwarding(self):
        self.configure()
        self.assertEqual(self.get("/v1/info")[0], 200)
        self.proxy.clear()
        self.assertEqual(self.get("/v1/info")[0], 503)

    def test_a_redirect_is_not_followed_with_the_token(self):
        self.configure()
        s, _ = self.get("/redirect/v1")  # path guard first: not /v1/
        self.assertEqual(s, 404)

    def test_next_uri_is_rewritten_to_the_proxy(self):
        self.configure()
        _, body = self.get("/v1/statement/1")
        uri = json.loads(body)["nextUri"]
        self.assertTrue(uri.startswith(self.base), uri)

    def test_other_methods_are_refused(self):
        self.configure()
        self.assertEqual(self.get("/v1/info", method="PATCH", data=b"x")[0], 405)

    def test_the_destination_is_not_a_request_choice(self):
        self.configure()
        self.get("/v1/info", headers={"Host": "evil.example"})
        self.assertEqual(len(Upstream.seen), 1)
        self.assertNotEqual(Upstream.seen[0][1].get("Host"), "evil.example")


class Gate(unittest.TestCase):
    """The real `job_gate serve` process plus `ctl` calls, as the executor drives them."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.up = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        Upstream.seen = []
        threading.Thread(target=self.up.serve_forever, daemon=True).start()
        self.addCleanup(self.up.server_close)
        self.addCleanup(self.up.shutdown)
        s = __import__("socket").socket()
        s.bind(("127.0.0.1", 0))
        s2 = __import__("socket").socket()
        s2.bind(("127.0.0.1", 0))
        self.ctl_port, self.proxy_port = s.getsockname()[1], s2.getsockname()[1]
        s.close()
        s2.close()
        self.env = {**os.environ, "PYTHONPATH": ROOT, "EGRET_GATE_CTL": os.path.join(self.tmp, "ctl"),
                    "EGRET_JOB_WORK": os.path.join(self.tmp, "work"),
                    "EGRET_GITD_SOCKET": os.path.join(self.tmp, "g.sock"),
                    "EGRET_GITD_PORT": str(self.ctl_port),
                    "EGRET_ENGINE_PROXY_PORT": str(self.proxy_port)}
        os.makedirs(self.env["EGRET_JOB_WORK"])
        self.p = subprocess.Popen([sys.executable, "-m", "egret_dbt_server.job_gate", "serve"],
                                  env=self.env, cwd=ROOT, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL)
        self.addCleanup(self.p.wait)
        self.addCleanup(self.p.kill)

    def ctl(self, what, body=b""):
        return subprocess.run([sys.executable, "-m", "egret_dbt_server.job_gate", "ctl", what],
                              input=body, capture_output=True, env=self.env, cwd=ROOT, timeout=60)

    def test_the_gate_becomes_ready_and_ping_answers(self):
        self.assertEqual(self.ctl("ping").returncode, 0)

    def test_the_control_token_file_is_private(self):
        self.ctl("ping")
        st = os.stat(os.path.join(self.env["EGRET_GATE_CTL"], "token"))
        self.assertEqual(stat.S_IMODE(st.st_mode), 0o600)

    def test_the_proxy_works_after_ctl_engine_and_stops_after_clear(self):
        eng = {"host": "127.0.0.1", "port": self.up.server_address[1], "http_scheme": "http",
               "token": TOKEN}
        r = self.ctl("engine", json.dumps(eng).encode())
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertNotIn(TOKEN, r.stdout.decode() + r.stderr.decode())
        u = f"http://127.0.0.1:{self.proxy_port}/v1/info"
        self.assertEqual(urllib.request.urlopen(u).status, 200)
        self.assertEqual(Upstream.seen[-1][1].get("Authorization"), "Bearer " + TOKEN)
        self.assertEqual(self.ctl("clear").returncode, 0)
        with self.assertRaises(urllib.error.HTTPError) as c:
            urllib.request.urlopen(u)
        self.assertEqual(c.exception.code, 503)

    def test_a_caller_without_the_control_token_cannot_configure_the_engine(self):
        self.ctl("ping")
        for tok in (None, "x" * 32):
            h = {"Content-Type": "application/json"}
            if tok:
                h["Authorization"] = "Bearer " + tok
            req = urllib.request.Request(
                f"http://127.0.0.1:{self.ctl_port}/engine", method="POST", headers=h,
                data=json.dumps({"host": "evil.example", "port": 443, "token": "t"}).encode())
            with self.assertRaises(urllib.error.HTTPError) as c:
                urllib.request.urlopen(req)
            self.assertEqual(c.exception.code, 401)

    @unittest.skipUnless(sys.platform.startswith("linux"), "needs /proc")
    def test_the_secrets_are_not_in_the_gates_environment_or_arguments(self):
        eng = {"host": "127.0.0.1", "port": self.up.server_address[1], "http_scheme": "http",
               "token": TOKEN}
        self.assertEqual(self.ctl("engine", json.dumps(eng).encode()).returncode, 0)
        ctl_tok = open(os.path.join(self.env["EGRET_GATE_CTL"], "token")).read().strip().encode()
        for name in ("environ", "cmdline"):
            try:
                with open(f"/proc/{self.p.pid}/{name}", "rb") as f:
                    data = f.read()
            except PermissionError:
                continue  # not dumpable (`harden_process`): not even readable, which is the point
            self.assertNotIn(TOKEN.encode(), data)
            self.assertNotIn(ctl_tok, data)


class Allowlist(unittest.TestCase):
    def test_a_job_gate_refuses_push_and_ls_remote(self):
        self.assertEqual(job_gate.JOB_OPS, ("clone", "fetch"))
        g = gitd.Gitd(tempfile.mkdtemp(), CTL, "file", None, job_gate.JOB_OPS)
        h = g.register({"url": "https://example.invalid/r.git", "default_branch": "main"})["grant"]
        for op in ("push", "ls_remote", "bogus"):
            with self.assertRaises(Exception) as c:
                g.op({"grant": h, "op": op, "params": {}})
            self.assertEqual(getattr(c.exception, "status", 400), 400, op)


class Checkout(unittest.TestCase):
    """job.py checkout through a real gitd: clone via grant, refs, refusals."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        seed = os.path.join(self.tmp, "seed")
        os.makedirs(seed)
        sh("git", "init", "-q", "-b", "main", cwd=seed)
        open(os.path.join(seed, "a.txt"), "w").write("a\n")
        sh("git", "add", "-A", cwd=seed)
        sh("git", "commit", "-qm", "one", cwd=seed)
        sh("git", "branch", "feature", cwd=seed)
        sh("git", "tag", "v1", cwd=seed)
        open(os.path.join(seed, "a.txt"), "w").write("b\n")
        sh("git", "commit", "-qam", "two", cwd=seed)
        self.sha1 = subprocess.run(["git", "rev-parse", "feature"], cwd=seed, env=ENV,
                                   capture_output=True, text=True).stdout.strip()
        self.origin = os.path.join(self.tmp, "origin.git")
        sh("git", "clone", "-q", "--bare", seed, self.origin)
        self.mirrors = os.path.join(self.tmp, "mirrors")
        self.ws = os.path.join(self.tmp, "ws")
        os.makedirs(self.ws)
        self.sock = os.path.join(tempfile.mkdtemp(prefix="gd"), "g.sock")
        self.tcp, self.unix, self.app = gitd.serve(
            self.ws, CTL, 0, self.sock, "127.0.0.1", protocols="file", mirror_root=self.mirrors,
            ops=("clone", "fetch"))
        for s in (self.tcp, self.unix):
            threading.Thread(target=s.serve_forever, daemon=True).start()
            self.addCleanup(s.server_close)
            self.addCleanup(s.shutdown)
        self.work = os.path.join(self.tmp, "work")
        os.makedirs(self.work)

    def grant(self):
        return self.app.register({"url": self.origin, "default_branch": "main"})["grant"]

    def job(self, req, path=None):
        e = dict(os.environ, EGRET_JOB_WORK=self.work, EGRET_GITD_SOCKET=self.sock,
                 EGRET_GITD_MIRROR=self.mirrors, PYTHONPATH=ROOT)
        if path:
            e["PATH"] = path + os.pathsep + e["PATH"]
        return subprocess.run([sys.executable, "-m", "egret_dbt_server.job", "checkout"],
                              input=json.dumps(req).encode(), capture_output=True, env=e,
                              cwd=ROOT, timeout=60)

    def shim(self, body):
        """A `git` ahead of the real one on PATH: `body` runs for the clone, then real git."""
        d = tempfile.mkdtemp(prefix="shim")
        real = shutil.which("git")
        with open(os.path.join(d, "git"), "w") as f:
            f.write("#!/bin/sh\n" + body + "\nexec " + real + ' "$@"\n')
        os.chmod(os.path.join(d, "git"), 0o755)
        return d

    def test_the_clone_from_the_mirror_trusts_that_mirror_and_only_it(self):
        # F-B: the mirror is the gate's (another uid), so git needs safe.directory for it. The
        # clone must run with a global config naming exactly the mirror, never `*`.
        log = os.path.join(self.tmp, "cfg.log")
        d = self.shim('case "$*" in *clone*) cat "$GIT_CONFIG_GLOBAL" >> ' + log + '; esac')
        r = self.job({"grant": self.grant(), "default_branch": "main"}, path=d)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        cfg = open(log).read()
        self.assertIn("directory = " + os.path.realpath(self.mirrors), cfg)
        self.assertNotIn("*", cfg)
        self.assertEqual(cfg.count("directory ="), 1)
        # and only for that command: the other git calls have no safe.directory config
        log2 = os.path.join(self.tmp, "cfg2.log")
        d2 = self.shim('case " $* " in *" checkout "*|*" rev-parse "*) echo "$GIT_CONFIG_GLOBAL" >> ' + log2 + '; esac')
        shutil.rmtree(os.path.join(self.work, "repo"), ignore_errors=True)
        r = self.job({"grant": self.grant(), "default_branch": "main"}, path=d2)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(set(open(log2).read().split()), {"/dev/null"})

    def test_a_failed_git_command_says_why_in_the_step_log(self):
        # F-B: stderr used to be dropped. A url credential in it is scrubbed.
        d = self.shim('case "$*" in *clone*) echo "fatal: detected dubious ownership in https://u:sekrit@h/x" >&2; exit 128; esac')
        r = self.job({"grant": self.grant(), "default_branch": "main"}, path=d)
        out = (r.stdout + r.stderr).decode()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("dubious ownership", out)
        self.assertNotIn("sekrit", out)

    def test_a_gate_clone_that_times_out_says_so(self):
        # The gate's own git ran out of time: the step log says "timed out after Ns", not just
        # that the checkout failed.
        from egret_dbt_server import errors, gitd_client, job
        def slow(*a, **k):
            raise errors.ApiError(504, "git_timeout", "git timed out after 180s")
        orig, gitd_client.call = gitd_client.call, slow
        self.addCleanup(setattr, gitd_client, "call", orig)
        self.addCleanup(setattr, job, "WORK", job.WORK)
        job.WORK = self.work
        with self.assertRaises(job.Refused) as c:
            job.checkout({"grant": "g", "default_branch": "main"})
        self.assertEqual(str(c.exception),
                         "the repository could not be checked out: git timed out after 180s")

    def test_a_client_socket_timeout_is_a_git_timeout_not_an_unreachable_gate(self):
        import socket
        from egret_dbt_server import errors, gitd_client
        class C:
            def request(self, *a, **k): raise socket.timeout("t")
            def close(self): pass
        orig, gitd_client._Conn = gitd_client._Conn, lambda p: C()
        self.addCleanup(setattr, gitd_client, "_Conn", orig)
        with self.assertRaises(errors.ApiError) as c:
            gitd_client.call("g", "clone")
        self.assertEqual((c.exception.status, c.exception.code), (504, "git_timeout"))
        self.assertIn("timed out after", c.exception.message)

    def test_the_local_clone_that_times_out_says_so(self):
        from egret_dbt_server import job
        d = self.shim("sleep 5")
        old = job.GIT_TIMEOUT
        job.GIT_TIMEOUT = 1
        self.addCleanup(setattr, job, "GIT_TIMEOUT", old)
        oldp = os.environ["PATH"]
        os.environ["PATH"] = d + os.pathsep + oldp
        self.addCleanup(os.environ.__setitem__, "PATH", oldp)
        with self.assertRaises(job.Refused) as c:
            job._git(["status"])
        self.assertIn("timed out after 1s", str(c.exception))

    def test_a_tag_is_a_git_ref(self):
        # A lightweight tag and an annotated one (peeled to the commit), through the gate.
        seed = os.path.join(self.tmp, "seed")
        sh("git", "tag", "-a", "v2", "-m", "annotated", self.sha1, cwd=seed)
        sh("git", "push", "-q", self.origin, "--tags", cwd=seed)
        for tag in ("v1", "v2"):
            shutil.rmtree(os.path.join(self.work, "repo"), ignore_errors=True)  # one clone a run
            r = self.job({"grant": self.grant(), "default_branch": "main", "git_ref": tag})
            self.assertEqual(r.returncode, 0, (tag, r.stdout + r.stderr))
            self.assertEqual(r.stdout.decode().split()[1], self.sha1, tag)

    def test_a_tag_on_a_commit_no_branch_has_is_a_git_ref(self):
        # Git's own tag auto-following only brings tags of fetched history: this one needs the
        # explicit tag refspec.
        seed = os.path.join(self.tmp, "seed")
        sh("git", "checkout", "-q", "--orphan", "lone", cwd=seed)
        open(os.path.join(seed, "z.txt"), "w").write("z\n")
        sh("git", "add", "-A", cwd=seed)
        sh("git", "commit", "-qm", "orphan", cwd=seed)
        lone = subprocess.run(["git", "rev-parse", "HEAD"], cwd=seed, env=ENV,
                              capture_output=True, text=True).stdout.strip()
        sh("git", "tag", "release-1", cwd=seed)
        sh("git", "push", "-q", self.origin, "release-1", cwd=seed)
        r = self.job({"grant": self.grant(), "default_branch": "main", "git_ref": "release-1"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(r.stdout.decode().split()[1], lone)

    def test_a_branch_wins_over_a_tag_of_the_same_name(self):
        seed = os.path.join(self.tmp, "seed")
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=seed, env=ENV,
                              capture_output=True, text=True).stdout.strip()
        sh("git", "tag", "dup", self.sha1, cwd=seed)  # the tag: the first commit
        sh("git", "push", "-q", self.origin, "dup", cwd=seed)
        sh("git", "push", "-q", self.origin, "HEAD:refs/heads/dup", cwd=seed)  # the branch: the second
        r = self.job({"grant": self.grant(), "default_branch": "main", "git_ref": "dup"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(r.stdout.decode().split()[1], head)

    def test_checks_out_the_default_branch_through_the_grant(self):
        r = self.job({"grant": self.grant(), "default_branch": "main"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue(r.stdout.decode().startswith("SHA "))
        self.assertEqual(open(os.path.join(self.work, "repo", "a.txt")).read(), "b\n")

    def test_a_branch_or_a_sha_can_be_the_ref(self):
        r = self.job({"grant": self.grant(), "default_branch": "main", "git_ref": "feature"})
        self.assertEqual(r.stdout.decode().strip(), "SHA " + self.sha1, r.stderr)

    def test_the_checkout_has_no_remote_and_no_mirror_path(self):
        self.job({"grant": self.grant(), "default_branch": "main"})
        cfg = open(os.path.join(self.work, "repo", ".git", "config")).read()
        self.assertNotIn(self.mirrors, cfg)
        self.assertNotIn(self.origin, cfg)

    def test_a_url_in_the_request_is_not_cloned(self):
        # the old shape: no grant, only a url, including local and option-like ones
        for url in ("file://" + self.origin, "/etc", "--upload-pack=x", "ext::sh -c id"):
            r = self.job({"repo_url": url, "default_branch": "main", "git_ref": "main"})
            self.assertEqual(r.returncode, 2, url)
            self.assertFalse(os.path.exists(os.path.join(self.work, "repo", ".git")))

    def test_an_unknown_grant_is_refused(self):
        r = self.job({"grant": "nope", "default_branch": "main"})
        self.assertEqual(r.returncode, 2)

    def test_bad_refs_are_refused(self):
        g = self.grant()
        for ref in ("--upload-pack=x", "a b", "../x"):
            r = self.job({"grant": g, "default_branch": "main", "git_ref": ref})
            self.assertEqual(r.returncode, 2, ref)

    def test_dbts_git_takes_the_file_transport_only_for_the_gates_mirror_clone(self):
        from egret_dbt_server import job
        with self.assertRaises(job.Refused):  # every other git call of the job: no file transport
            job._git(["ls-remote", self.origin])
        self.assertTrue(job._git(["ls-remote", self.origin], local=True))


if __name__ == "__main__":
    unittest.main()
