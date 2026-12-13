"""The working copy is cloned and fetched from the sidecar's mirror, which belongs to another uid.

git refuses such a repository ("dubious ownership") unless `safe.directory` is set, and it reads
that only from the global config file: not from -c, not from GIT_CONFIG_COUNT. GIT_CONFIG_GLOBAL
is /dev/null here, so `gitops.Git.run(safe_dir=...)` must point it at a one-line file naming the
mirror, exactly. A different owner is simulated with git's GIT_TEST_ASSUME_DIFFERENT_OWNER.
"""
import os
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
from egret_dbt_server import gitops  # noqa: E402
from egret_dbt_server.errors import ApiError  # noqa: E402

ENV = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x", "GIT_COMMITTER_NAME": "t",
       "GIT_COMMITTER_EMAIL": "t@x", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}


def _git(*args, cwd):
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                   env={**os.environ, **ENV})


class Foreign(gitops.Git):
    """A Git whose every command sees repositories as owned by someone else."""

    def _env(self, tmpdir):
        return {**super()._env(tmpdir), "GIT_TEST_ASSUME_DIFFERENT_OWNER": "1"}


class SafeDirectory(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = os.path.realpath(self.tmp.name)
        self.mirror = os.path.join(root, "mirrors", "0123456789abcdef", "mirror.git")
        self.other = os.path.join(root, "mirrors", "fedcba9876543210", "mirror.git")
        for m in (self.mirror, self.other):
            os.makedirs(os.path.dirname(m))
            work = m + ".work"
            _git("init", "-q", "-b", "main", work, cwd=root)
            open(os.path.join(work, "a"), "w").write("1\n")
            _git("add", "a", cwd=work)
            _git("commit", "-q", "-m", "c", cwd=work)
            _git("clone", "-q", "--bare", work, m, cwd=root)
        self.root = root

    def _clone(self, mirror, dest, **kw):
        g = Foreign(dest, self.root, "main")
        g.run(["clone", "--branch", "main", "--", mirror, dest], cwd=self.root,
              file_transport=True, **kw)

    def test_the_bug_without_safe_dir(self):
        with self.assertRaises(ApiError) as e:
            self._clone(self.mirror, os.path.join(self.root, "w0"))
        self.assertIn("dubious ownership", e.exception.message)

    def test_clone_with_safe_dir(self):
        dest = os.path.join(self.root, "w1")
        self._clone(self.mirror, dest, safe_dir=self.mirror)
        self.assertTrue(os.path.exists(os.path.join(dest, "a")))

    def test_only_the_named_mirror_is_trusted(self):
        with self.assertRaises(ApiError) as e:
            self._clone(self.other, os.path.join(self.root, "w2"), safe_dir=self.mirror)
        self.assertIn("dubious ownership", e.exception.message)

    def test_the_config_is_one_exact_path_and_is_gone_afterwards(self):
        seen = {}

        class Spy(gitops.Git):
            def _env(self, tmpdir):
                return super()._env(tmpdir)

        real = subprocess.Popen

        def popen(argv, **kw):
            cfg = kw["env"]["GIT_CONFIG_GLOBAL"]
            seen["cfg"] = cfg
            seen["text"] = open(cfg).read()
            seen["count"] = kw["env"].get("GIT_CONFIG_COUNT")
            return real(argv, **kw)

        subprocess.Popen = popen
        try:
            Spy(self.root, self.root, "main").run(["--version"], safe_dir=self.mirror)
        finally:
            subprocess.Popen = real
        self.assertEqual(seen["text"], f"[safe]\n\tdirectory = {self.mirror}\n")
        self.assertNotIn("*", seen["text"])
        self.assertFalse(os.path.exists(seen["cfg"]))

    def test_without_safe_dir_the_global_config_stays_empty(self):
        env = gitops.Git(self.root, self.root, "main")._env(self.root)
        self.assertEqual(env["GIT_CONFIG_GLOBAL"], "/dev/null")
        self.assertNotIn("safe.directory", env.values())


if __name__ == "__main__":
    unittest.main()
