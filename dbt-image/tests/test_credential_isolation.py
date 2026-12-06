"""#1002: the git credential must not be readable by the process that runs dbt.

Before the fix git ran as the dbt uid, so while a git call held the repository credential any
other process of that uid (a dbt run, a package that executes code) could read it:

- https: the `Authorization` header sat in the git child's environment (`/proc/<pid>/environ`);
- ssh: the deploy key was a 0600 file in a 0700 temp dir owned by that uid.

Now git runs in the sidecar (gitd.py, uid 2000). These tests start the REAL sidecar under uid 2000
(group 1000), register a credential the way egret does (TCP, token), run a git call that hangs on
a local socket (so the credential is "in flight"), and then, as a separate process of uid 1000, as
dbt would be, look for it. They also run the same search as uid 2000, as a control: it must find
the credential, or the test proves nothing.

Linux only (reads /proc) and it needs root to start the sidecar under another uid (the test
drops privileges for each child; nothing runs as root but this process). With
`EGRET_DBT_ENFORCE_ISOLATION=1` (CI) not being root is a failure, not a skip. To run it in the
pod's profile (all capabilities dropped but SETUID, SETGID, CHOWN and KILL, no-new-privileges, read-only root),
from `dbt-image/`:

    ENFORCE=1 tests/run_isolation_in_pod_profile.sh

Caveat: in the pod the sidecar is a separate container, so dbt cannot even see its processes
(separate PID namespaces); here they share one, which is the harder case.
"""
import base64
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.request

ENFORCE = os.environ.get("EGRET_DBT_ENFORCE_ISOLATION") == "1"
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DBT_UID, GITD_UID, GID = 1000, 2000, 1000
TOKEN = "e" * 32
CANARY = "canary" + "-pw-" + "9f3c2a7e41d8"  # split: not a real credential
CANARY_KEY_LINE = "CANARYKEY" + "x7Qp2LmN4vR8sT1uW6yZ0aB3cD5eF9gH"


# What "dbt" does: a separate process of the same uid looks for the credential. It reports what
# it could read; it never receives the credential or the git pid from the test.
ATTACKER = r"""
import glob, os, sys
needle_env = sys.argv[1].encode()
needle_file = sys.argv[2].encode()
found = []
for env in glob.glob("/proc/[0-9]*/environ"):
    pid = env.split("/")[2]
    if pid == str(os.getpid()):
        continue
    try:
        data = open(env, "rb").read()
    except OSError:
        continue
    if needle_env in data:
        found.append(f"environ of pid {pid}")
for key in set(glob.glob("/tmp/egret-git-*/id") + glob.glob(os.path.join(sys.argv[3], "egret-git-*", "id"))):
    try:
        if needle_file in open(key, "rb").read():
            found.append(f"key file {key}")
    except OSError:
        pass
print("\n".join(found))
"""


class _Hang:
    """A TCP listener that accepts and never answers: git/ssh wait on it, credential in hand."""

    def __init__(self):
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(4)
        self.port = self.sock.getsockname()[1]
        self.accepted = threading.Event()
        self.release = threading.Event()
        self.conns = []
        threading.Thread(target=self._loop, daemon=True).start()

    def _loop(self):
        while not self.release.is_set():
            try:
                self.sock.settimeout(0.2)
                c, _ = self.sock.accept()
            except (socket.timeout, OSError):
                continue
            self.conns.append(c)
            self.accepted.set()

    def close(self):
        self.release.set()
        for c in self.conns:
            c.close()
        self.sock.close()



def _have_ssh():
    return any(os.access(os.path.join(d, "ssh"), os.X_OK) for d in os.environ["PATH"].split(":"))


@unittest.skipUnless(sys.platform.startswith("linux"), "reads /proc: Linux only")
class GitCredentialIsolation(unittest.TestCase):
    def setUp(self):
        if os.geteuid() != 0:
            if ENFORCE:
                self.fail("must run as root to start the sidecar under its own uid")
            self.skipTest("needs root to start the sidecar under uid 2000")
        # Without CAP_DAC_OVERRIDE root reaches the sidecar's files through the group, like dbt.
        self._groups = os.getgroups()
        os.setgroups([GID])
        self.addCleanup(os.setgroups, self._groups)
        self.tmp = tempfile.mkdtemp()
        os.chmod(self.tmp, 0o755)
        self.hang = _Hang()
        self.ws = os.path.join(self.tmp, "ws")
        self.run_dir = os.path.join(self.tmp, "run")
        self.scratch = os.path.join(self.tmp, "tmp")
        for d in (self.ws, self.run_dir, self.scratch):
            os.makedirs(d)
            os.chmod(d, 0o2770)
            os.chown(d, 0, GID)  # root-owned, group 1000: both sides can work in it
        self.known = os.path.join(self.tmp, "known_hosts")
        open(self.known, "w").close()
        os.chmod(self.known, 0o644)
        port_file = os.path.join(self.run_dir, "port")
        self.gitd = subprocess.Popen(
            [sys.executable, "-m", "egret_dbt_server.gitd"],
            user=GITD_UID, group=GID, extra_groups=[],
            env={
                "PATH": os.environ["PATH"], "PYTHONPATH": SRC, "PYTHONDONTWRITEBYTECODE": "1",
                "EGRET_GIT_TOKEN": TOKEN, "EGRET_GITD_PORT": "0", "EGRET_GITD_HOST": "127.0.0.1",
                "EGRET_GITD_PORT_FILE": port_file, "TMPDIR": self.scratch,
                "EGRET_GITD_SOCKET": os.path.join(self.run_dir, "gitd.sock"),
                "EGRET_DBT_WORKSPACE": self.ws, "EGRET_DBT_KNOWN_HOSTS": self.known,
                "EGRET_DBT_GIT_PROTOCOLS": "http:https:ssh",  # the "remote" is a local socket
            },
            stderr=subprocess.PIPE,
        )
        for _ in range(100):
            if os.path.exists(port_file) and os.path.exists(os.path.join(self.run_dir, "gitd.sock")):
                break
            time.sleep(0.1)
        else:
            self.gitd.kill()
            _, err = self.gitd.communicate()
            self.fail(f"the sidecar did not start: {(err or b'').decode()[-800:]}")
        self.port = int(open(port_file).read())
        self.result = {}

    def tearDown(self):
        if getattr(self, "gitd", None):
            self.gitd.kill()
            self.gitd.wait()
        if getattr(self, "hang", None):
            self.hang.close()
        if getattr(self, "thread", None):
            self.thread.join(20)

    def _grant(self, url, credential, pin=None):
        """What egret does: register with the sidecar over TCP, with the token only it holds."""
        req = urllib.request.Request(
            f"http://127.0.0.1:{self.port}/grants",
            data=json.dumps({"url": url, "credential": credential, "pin": pin,
                             "default_branch": "main"}).encode(),
            method="POST",
            headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req) as r:
            return json.loads(r.read())["grant"]

    def _in_flight(self, grant):
        """What the dbt server does: ask the sidecar for a git call that then hangs."""
        from egret_dbt_server import gitd_client

        sock = os.path.join(self.run_dir, "gitd.sock")

        def run():
            try:
                gitd_client.call(grant, "ls_remote", path=sock)
            except Exception as e:  # the call fails when the listener closes
                self.result["err"] = repr(e)

        self.thread = threading.Thread(target=run, daemon=True)
        self.thread.start()
        self.assertTrue(self.hang.accepted.wait(15), "git never reached the listener")

    def _search(self, uid, env_needle, file_needle):
        out = subprocess.run(
            [sys.executable, "-I", "-c", ATTACKER, env_needle, file_needle, self.scratch],
            user=uid, group=GID, extra_groups=[], capture_output=True, text=True, timeout=30,
            env={"PATH": os.environ["PATH"]},
        )
        self.assertEqual(out.returncode, 0, out.stderr)
        return [ln for ln in out.stdout.splitlines() if ln]

    def test_https_header_is_not_readable_from_proc_environ(self):
        tok = base64.b64encode(f"git:{CANARY}".encode()).decode()
        g = self._grant(
            f"http://127.0.0.1:{self.hang.port}/r.git",
            {"kind": "basic", "username": "git", "password": CANARY},
        )
        self._in_flight(g)
        self.assertTrue(
            self._search(GITD_UID, tok, "never-in-a-file"),
            "control: the search must find the header as the sidecar's own uid",
        )
        leaks = self._search(DBT_UID, tok, "never-in-a-file")
        self.assertEqual(leaks, [], f"a dbt-uid process read the https credential: {leaks}")

    @unittest.skipUnless(_have_ssh(), "needs the ssh client")
    def test_ssh_key_file_is_not_readable_by_the_dbt_uid(self):
        # The PEM markers are split so the file holds no private-key literal (gitleaks).
        pem = "OPENSSH " + "PRIVATE KEY"
        key = f"-----BEGIN {pem}-----\n{CANARY_KEY_LINE}\n-----END {pem}-----"
        g = self._grant(
            f"ssh://git@git.example:{self.hang.port}/r.git",
            {"kind": "ssh", "key": key},
            {"ssh": True, "ip": "127.0.0.1", "host": "git.example", "port": self.hang.port},
        )
        self._in_flight(g)
        self.assertTrue(
            self._search(GITD_UID, "never-in-environ", CANARY_KEY_LINE),
            "control: the search must find the key file as the sidecar's own uid",
        )
        leaks = self._search(DBT_UID, "never-in-environ", CANARY_KEY_LINE)
        self.assertEqual(leaks, [], f"a dbt-uid process read the ssh key: {leaks}")

    def test_the_egret_token_is_not_readable_from_the_dbt_uid(self):
        # EGRET_GIT_TOKEN (what mints grants) is popped from the environment and only the
        # sidecar's uid could read it anyway.
        self.assertEqual(self._search(DBT_UID, TOKEN, "never-in-a-file"), [])

    def test_a_same_uid_process_cannot_read_the_dbt_servers_environ_or_memory(self):
        # The dbt server holds the grant handle (and, before it pops it, the bearer). Another
        # process of uid 1000 (a dbt macro, a user shell) must not reach either through /proc.
        victim_code = (
            "import os,sys,time;"
            "from egret_dbt_server.gitd import harden_process;"
            "secret='HANDLE-' + 'in-memory-canary';"
            "harden_process();"
            "print(os.getpid(),flush=True);time.sleep(30)"
        )
        victim = subprocess.Popen(
            [sys.executable, "-c", victim_code], user=DBT_UID, group=GID, extra_groups=[],
            env={"PATH": os.environ["PATH"], "PYTHONPATH": SRC, "PYTHONDONTWRITEBYTECODE": "1",
                 "EGRET_DBT_TOKEN": "environ-canary-" + "x" * 20},
            stdout=subprocess.PIPE, text=True,
        )
        self.addCleanup(victim.kill)
        pid = int(victim.stdout.readline())
        probe = (
            "import sys\n"
            "for f in ('environ','mem','maps'):\n"
            "    try:\n"
            f"        open('/proc/{pid}/'+f,'rb').read(16)\n"
            "        print('READ '+f)\n"
            "    except OSError:\n"
            "        pass\n"
        )
        out = subprocess.run(
            [sys.executable, "-I", "-c", probe], user=DBT_UID, group=GID, extra_groups=[],
            capture_output=True, text=True, timeout=30, env={"PATH": os.environ["PATH"]},
        )
        self.assertEqual(out.stdout.strip(), "", f"same-uid process read the server: {out.stdout}")


if __name__ == "__main__":
    unittest.main()
