"""#1002: the git credential must not be readable by the process that runs dbt.

git and dbt run as the same uid in the session pod. While a git call holds the repository
credential, any other process of that uid (a dbt run, a package that executes code) can read it:

- https: the `Authorization` header sits in the git child's environment, so
  `/proc/<git pid>/environ` is readable by the same uid;
- ssh: the deploy key is a 0600 file in a 0700 temp dir owned by that uid.

Each test starts a real git call that hangs on a local socket (so the credential is "in flight"),
then runs a SECOND, independent process, as dbt would be, and tries to find the credential. The
test asserts that it cannot. It cannot be satisfied today.

Known issue, so the tests are `expectedFailure` by default: a plain run stays green and reports
"expected failure". `EGRET_DBT_ENFORCE_ISOLATION=1` turns them into plain assertions (red until
#1002 is fixed). When the fix lands, delete `_known_issue`: an unexpected success fails the run,
which is the reminder.

Linux only (it reads /proc). To run it as the pod runs it (uid 1000, all capabilities dropped,
no-new-privileges, read-only root, default seccomp), from `dbt-image/`:

    tests/run_isolation_in_pod_profile.sh
"""
import base64
import os
import socket
import subprocess
import sys
import tempfile
import threading
import unittest

os.environ["EGRET_DBT_GIT_PROTOCOLS"] = "http:https:ssh"  # the "remote" is a local socket

from egret_dbt_server.gitops import Git, Remote  # noqa: E402

ENFORCE = os.environ.get("EGRET_DBT_ENFORCE_ISOLATION") == "1"
CANARY = "canary" + "-pw-" + "9f3c2a7e41d8"  # split: not a real credential
CANARY_KEY_LINE = "CANARYKEY" + "x7Qp2LmN4vR8sT1uW6yZ0aB3cD5eF9gH"


def _known_issue(fn):
    return fn if ENFORCE else unittest.expectedFailure(fn)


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


@unittest.skipUnless(sys.platform.startswith("linux"), "reads /proc: Linux only")
class GitCredentialIsolation(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.hang = _Hang()
        self.git = Git(self.tmp, self.tmp, "main")
        self.result = {}

    def tearDown(self):
        self.hang.close()
        if getattr(self, "thread", None):
            self.thread.join(20)

    def _start(self, argv, remote):
        def run():
            try:
                self.git.run(argv, remote=remote, check=False)
            except Exception as e:  # the call is killed when the listener closes
                self.result["err"] = repr(e)

        self.thread = threading.Thread(target=run, daemon=True)
        self.thread.start()
        self.assertTrue(self.hang.accepted.wait(15), "git never reached the listener")

    def _dbt_side_can_read(self, env_needle, file_needle):
        out = subprocess.run(
            [sys.executable, "-I", "-c", ATTACKER, env_needle, file_needle, tempfile.gettempdir()],
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(out.returncode, 0, out.stderr)
        return [ln for ln in out.stdout.splitlines() if ln]

    @_known_issue
    def test_https_header_is_not_readable_from_proc_environ(self):
        tok = base64.b64encode(f"git:{CANARY}".encode()).decode()
        remote = Remote({"credential": {"kind": "basic", "username": "git", "password": CANARY}})
        self._start(["ls-remote", f"http://127.0.0.1:{self.hang.port}/r.git"], remote)
        leaks = self._dbt_side_can_read(tok, "never-in-a-file")
        self.assertEqual(leaks, [], f"a same-uid process read the https credential: {leaks}")

    @_known_issue
    @unittest.skipUnless(
        any(os.access(os.path.join(d, "ssh"), os.X_OK) for d in os.environ["PATH"].split(":")),
        "needs the ssh client",
    )
    def test_ssh_key_file_is_not_readable_by_the_dbt_uid(self):
        known = os.path.join(self.tmp, "known_hosts")
        open(known, "w").close()
        import egret_dbt_server.gitops as gitmod

        self.addCleanup(setattr, gitmod, "KNOWN_HOSTS", gitmod.KNOWN_HOSTS)
        gitmod.KNOWN_HOSTS = known
        # The PEM markers are split so the file holds no private-key literal (gitleaks).
        pem = "OPENSSH " + "PRIVATE KEY"
        key = f"-----BEGIN {pem}-----\n{CANARY_KEY_LINE}\n-----END {pem}-----"
        remote = Remote(
            {
                "credential": {"kind": "ssh", "key": key},
                "pin": {"ssh": True, "ip": "127.0.0.1", "host": "git.example", "port": self.hang.port},
            }
        )
        self._start(["ls-remote", f"ssh://git@git.example:{self.hang.port}/r.git"], remote)
        leaks = self._dbt_side_can_read("never-in-environ", CANARY_KEY_LINE)
        self.assertEqual(leaks, [], f"a same-uid process read the ssh key: {leaks}")


if __name__ == "__main__":
    unittest.main()
