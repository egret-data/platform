"""QA PoCs for the job-pod artifact reader and env filter (#1038 review).

The first three fail on the current head; the last one passes and exists so that the in-pod read
bound (the third of the three size layers) is covered on its own.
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
            job.os, "fstat", return_value=mock.Mock(st_mode=small.st_mode, st_size=10)
        ):
            code, data = self.read()
        self.assertEqual((code, data), (3, b""))


if __name__ == "__main__":
    unittest.main()
