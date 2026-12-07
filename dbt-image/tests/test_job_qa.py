"""QA PoCs for the job-pod artifact reader and env filter (#1038 review).

The first three failed on the #1038 head (now fixed). The size layers (fstat `st_size`, the bounded
read, the length of what was read) each have a test that goes red when only that layer is removed.
"""
import io
import json
import os
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
from egret_dbt_server import job  # noqa: E402


class ArtifactReaderQA(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.mkdtemp()
        self._old = job.WORK
        job.WORK = self.work
        self.addCleanup(setattr, job, "WORK", self._old)
        os.makedirs(os.path.join(self.work, "repo", "proj", "target"))
        self.meta("proj")

    def meta(self, sub):
        with open(os.path.join(self.work, "env.json"), "w") as f:
            json.dump({"subdirectory": sub, "env": {"K": "a-value"}}, f)

    def read(self, name="manifest.json"):
        buf = io.BytesIO()
        fake = mock.Mock(buffer=buf)
        with mock.patch.object(sys, "stdout", fake):
            code = job.artifact(name)
        return code, buf.getvalue()

    def test_a_hard_link_to_another_file_is_not_an_artifact(self):
        # `target/manifest.json` hard-linked to the 0600 env.json of the run: the reader returns it
        # (it is a regular file, not a symlink). Refuse a file with more than one link.
        target = os.path.join(self.work, "repo", "proj", "target", "manifest.json")
        os.link(os.path.join(self.work, "env.json"), target)
        code, data = self.read()
        self.assertEqual((code, data), (3, b""), "a hard link was served as an artifact")

    def test_a_subdirectory_that_goes_through_a_symlink_is_refused(self):
        # O_NOFOLLOW covers the last two components only; a link in the middle of `subdirectory`
        # (committed in the repository) walks out of the checkout.
        outside = os.path.join(self.work, "outside", "d", "target")
        os.makedirs(outside)
        with open(os.path.join(outside, "manifest.json"), "w") as f:
            f.write("OUTSIDE")
        os.makedirs(os.path.join(self.work, "repo", "x"))
        os.symlink(os.path.join(self.work, "outside"), os.path.join(self.work, "repo", "x", "mid"))
        self.meta("x/mid/d")
        code, data = self.read()
        self.assertEqual((code, data), (3, b""), "an artifact outside the checkout was read")

    def test_the_pod_refuses_every_env_name_the_api_refuses(self):
        # `deploy_validate::env_name_allowed` refuses these; the pod is documented as "the last
        # line" but lets them through (job.env_ok), so a row written around the API gets them.
        for name in ("ALL_PROXY", "FTP_PROXY", "CURL_CA_BUNDLE", "NODE_OPTIONS"):
            self.assertFalse(job.env_ok(name, "x"), name)

    def test_the_read_bound_holds_when_the_file_grows_after_fstat(self):
        # fstat says small, the file is bigger: the bounded read is the last size check.
        target = os.path.join(self.work, "repo", "proj", "target", "manifest.json")
        with open(target, "wb") as f:
            f.write(b"x" * 4096)
        small = os.fstat(os.open(target, os.O_RDONLY))
        with mock.patch.object(job, "MAX_ARTIFACT_BYTES", 1024), mock.patch.object(
            job.os, "fstat", return_value=mock.Mock(st_mode=small.st_mode, st_size=10, st_nlink=1)
        ):
            code, data = self.read()
        self.assertEqual((code, data), (3, b""))

    def test_the_read_itself_is_bounded_not_only_its_result_checked(self):
        # F7: the memory layer. An unbounded `read()` followed by a length check still refuses the
        # file but has already pulled all of it into memory; the read must ask for a bounded size.
        target = os.path.join(self.work, "repo", "proj", "target", "manifest.json")
        with open(target, "wb") as f:
            f.write(b"x" * 10)
        asked = []
        real_fdopen = os.fdopen

        def spy(*a, **k):
            f = real_fdopen(*a, **k)
            inner = f.read
            f.read = lambda n=-1: (asked.append(n), inner(n))[1]
            return f

        with mock.patch.object(job, "MAX_ARTIFACT_BYTES", 1024), mock.patch.object(job.os, "fdopen", spy):
            self.assertEqual(self.read()[0], 0)
        self.assertEqual(len(asked), 1)
        self.assertTrue(0 < asked[0] <= 1025, asked)

    def test_fstat_size_alone_refuses_a_big_file(self):
        # F7: the first size layer. The bytes are small (the bounded read would pass them), fstat
        # says too big: only the `st_size` check can refuse it.
        target = os.path.join(self.work, "repo", "proj", "target", "manifest.json")
        with open(target, "wb") as f:
            f.write(b"x" * 10)
        real = os.fstat(os.open(target, os.O_RDONLY))
        with mock.patch.object(job, "MAX_ARTIFACT_BYTES", 1024), mock.patch.object(
            job.os, "fstat",
            return_value=mock.Mock(st_mode=real.st_mode, st_size=4096, st_nlink=1),
        ):
            code, data = self.read()
        self.assertEqual((code, data), (3, b""))

    def test_a_link_at_every_depth_of_subdirectory_is_refused(self):
        # F5, each component: first, middle and last.
        for sub, link in (("l1/d", "l1"), ("a/l2/d", "a/l2"), ("a/b/l3", "a/b/l3")):
            with self.subTest(sub=sub):
                outside = os.path.join(self.work, "o-" + sub.replace("/", "-"), "target")
                os.makedirs(outside)
                with open(os.path.join(outside, "manifest.json"), "w") as f:
                    f.write("OUTSIDE")
                at = os.path.join(self.work, "repo", link)
                os.makedirs(os.path.dirname(at), exist_ok=True)
                os.symlink(os.path.dirname(outside), at)
                if sub.endswith("/d"):
                    os.makedirs(os.path.join(os.path.dirname(outside), "d", "target"), exist_ok=True)
                self.meta(sub)
                self.assertEqual(self.read()[0], 3)

    def test_a_plain_nested_subdirectory_still_works(self):
        os.makedirs(os.path.join(self.work, "repo", "a", "b", "target"))
        with open(os.path.join(self.work, "repo", "a", "b", "target", "manifest.json"), "w") as f:
            f.write("{}")
        self.meta("a/b")
        self.assertEqual(self.read(), (0, b"{}"))

    def test_the_pod_env_rules_are_the_rules_of_the_api(self):
        # The same name list as `deploy_validate`: this is the Python half of the cross-check
        # (the Rust half compares env_rules.json with its constants).
        for name in ("PATH", "LD_PRELOAD", "DYLD_X", "GIT_DIR", "EGRET_X", "DBT_PROFILES_DIR",
                     "DBT_LOG_PATH", "X_PROXY", "DBT_ENV_SECRET_A", "lower", "A" * 65):
            self.assertFalse(job.env_ok(name, "x"), name)
        for name in ("DBT_ENV_A", "MY_VAR", "TZ", "LANG", "DBT_THREADS", "A" * 64):
            self.assertTrue(job.env_ok(name, "x"), name)


if __name__ == "__main__":
    unittest.main()


class MirrorRootOwnership(unittest.TestCase):
    """F-A: in a pod the mirror volume is root-owned (fsGroup, 2777) and the gate's uid cannot chmod
    it; gitd crashed at start with EPERM and every run failed."""

    def gitd(self, mode):
        from egret_dbt_server import gitd

        root = os.path.join(tempfile.mkdtemp(), "mirrors")
        os.makedirs(root)
        os.chmod(root, mode)

        def eperm(path, m):
            if os.path.realpath(path) == os.path.realpath(root):
                raise PermissionError(1, "Operation not permitted", path)
            return real(path, m)

        real = os.chmod
        with mock.patch.object(gitd.os, "chmod", side_effect=eperm):
            return gitd.Gitd(tempfile.mkdtemp(), "t" * 8, "file", root, ("clone", "fetch")), root

    def test_gitd_starts_when_it_may_not_chmod_a_volume_that_is_already_open(self):
        g, root = self.gitd(0o2777)
        self.assertEqual(g.mirror_root, os.path.realpath(root))

    def test_gitd_still_refuses_a_root_it_can_neither_chmod_nor_the_others_can_read(self):
        with self.assertRaises(PermissionError):
            self.gitd(0o700)
