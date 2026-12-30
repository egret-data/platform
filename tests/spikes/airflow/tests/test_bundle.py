#!/usr/bin/env python3
"""K-3 unit tests: the release bundle, the fake Egret, the release builder and the
deployment confirmation. Runs inside the spike image with no cluster and no database.

Every refusal has a positive control beside it: the same server, the same bundle and the
same code path accept the good input, and the refusal names what it refused.
"""
from __future__ import annotations

import hashlib
import io
import json
import multiprocessing
import os
import sys
import tarfile
import tempfile
import threading
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
# In the container the host's lib/ is mounted as lib-k3 (/lib is the system's).
for folder in ("image", "broker", "lib-k3" if (HERE.parent / "lib-k3").is_dir() else "lib"):
    sys.path.insert(0, str(HERE.parent / folder))

STORAGE = tempfile.mkdtemp(prefix="bundles-")
os.environ["AIRFLOW__DAG_PROCESSOR__DAG_BUNDLE_STORAGE_PATH"] = STORAGE

import confirm  # noqa: E402
import fake_egret  # noqa: E402
import releases  # noqa: E402

from egret_spike.bundle import BundleError, EgretReleaseBundle  # noqa: E402

TOKEN = "unit-test-token"
ENV = "prod"


class Egret:
    """The fake Egret on a free port, in this process."""

    def __init__(self) -> None:
        self.root = Path(tempfile.mkdtemp(prefix="egret-"))
        (self.root / "token").write_text(TOKEN + "\n")
        self.server = fake_egret.server(self.root, TOKEN, port=0)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def publish(self, release: str, data: bytes, sha256: str | None = None) -> str:
        sha = sha256 or hashlib.sha256(data).hexdigest()
        fake_egret.put(self.root, ENV, release, io.BytesIO(data), sha)
        fake_egret.point(self.root, ENV, release)
        return sha

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()


def archive(*members: tuple[str, str, str]) -> bytes:
    """(name, kind, content-or-target) -> tar.gz; kind is file, symlink, hardlink or fifo."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        for name, kind, value in members:
            info = tarfile.TarInfo(name)
            if kind == "file":
                info.size = len(value.encode())
                tar.addfile(info, io.BytesIO(value.encode()))
                continue
            info.type = {"symlink": tarfile.SYMTYPE, "hardlink": tarfile.LNKTYPE,
                         "fifo": tarfile.FIFOTYPE}[kind]
            info.linkname = value
            tar.addfile(info)
    return buffer.getvalue()


GOOD = archive(("dags.py", "file", "A = 1\n"))


def _initialize(args) -> str:
    name, url, token_file, release = args
    bundle = EgretReleaseBundle(
        name=name, base_url=url, environment=ENV, token_file=token_file, version=release
    )
    bundle.initialize()
    return str(sum(1 for p in bundle.path.rglob("*.py")))


class BundleCase(unittest.TestCase):
    def setUp(self):
        self.egret = Egret()
        self.name = f"egret-{self.id().rsplit('.', 1)[-1]}"

    def tearDown(self):
        self.egret.stop()

    def bundle(self, **kwargs) -> EgretReleaseBundle:
        kwargs.setdefault("token_file", str(self.egret.root / "token"))
        return EgretReleaseBundle(
            name=self.name, base_url=self.egret.url, environment=ENV, **kwargs
        )

    def assert_control_accepts(self):
        """The same server and bundle name accept a good release after a refusal."""
        self.egret.publish("r-0099", GOOD)
        control = self.bundle()
        control.refresh()
        self.assertEqual(control.get_current_version().version, "r-0099")
        self.assertEqual((control.path / "dags.py").read_text(), "A = 1\n")

    def assert_refused(self, release: str, reason: str, **publish):
        data = publish.pop("data", GOOD)
        self.egret.publish(release, data, **publish)
        bundle = self.bundle()
        with self.assertRaisesRegex(BundleError, f"{release}.*{reason}"):
            bundle.refresh()
        self.assertIsNone(bundle.get_current_version())
        self.assertFalse((bundle.versions_dir / release).exists())
        self.assertEqual(list(bundle.base_dir.glob("tmp/*")), [], "leftovers")


class Refusals(BundleCase):
    def test_bad_checksum(self):
        self.assert_refused("r-0001", "checksum", sha256="0" * 64)
        self.assert_control_accepts()

    def test_archive_entries_that_escape_or_are_not_plain_files(self):
        cases = {
            "r-0001": ("../escaped", "file", "x"),
            "r-0002": ("/tmp/egret-k3-absolute", "file", "x"),
            "r-0003": ("a/../../escaped", "file", "x"),
            "r-0004": ("link", "symlink", "/etc/passwd"),
            "r-0005": ("link", "symlink", "dags.py"),
            "r-0006": ("link", "hardlink", "dags.py"),
            "r-0007": ("pipe", "fifo", ""),
        }
        for release, member in cases.items():
            with self.subTest(member=member):
                self.assert_refused(
                    release, "archive entry",
                    data=archive(("dags.py", "file", "A = 1\n"), member),
                )
        self.assertEqual(list(Path(STORAGE).rglob("escaped")), [])
        self.assertFalse(Path("/tmp/egret-k3-absolute").exists())
        self.assert_control_accepts()

    def test_release_name_from_egret_cannot_be_a_path(self):
        (self.egret.root / "current").mkdir(exist_ok=True)
        (self.egret.root / "current" / ENV).write_text("../../x")
        self.egret.server.unchecked_current = True
        with self.assertRaisesRegex(BundleError, "release name"):
            self.bundle().refresh()
        self.egret.server.unchecked_current = False
        self.assert_control_accepts()

    def test_wrong_token(self):
        self.egret.publish("r-0001", GOOD)
        wrong = self.egret.root / "wrong"
        wrong.write_text("nope")
        with self.assertRaisesRegex(BundleError, "401"):
            self.bundle(token_file=str(wrong)).refresh()
        control = self.bundle()
        control.refresh()
        self.assertEqual(control.get_current_version().version, "r-0001")

    def test_pinned_checksum_from_the_run_wins(self):
        self.egret.publish("r-0001", GOOD)
        with self.assertRaisesRegex(BundleError, "checksum"):
            self.bundle(version="r-0001", version_data={"sha256": "1" * 64}).initialize()
        good = {"sha256": hashlib.sha256(GOOD).hexdigest()}
        self.bundle(version="r-0001", version_data=good).initialize()


class Behaviour(BundleCase):
    def test_construction_needs_no_network_or_token(self):
        bundle = EgretReleaseBundle(
            name=self.name, base_url="http://127.0.0.1:1", environment=ENV,
            token_file="/nonexistent",
        )
        self.assertTrue(bundle.supports_versioning)
        self.assertIsNone(bundle.get_current_version())

    def test_refresh_follows_the_pointer_both_ways(self):
        first = self.egret.publish("r-0001", GOOD)
        bundle = self.bundle()
        bundle.initialize()
        self.assertEqual(bundle.path, bundle.versions_dir / "r-0001")
        self.assertEqual(bundle.get_current_version().data, {"sha256": first})
        self.egret.publish("r-0002", archive(("dags.py", "file", "A = 2\n")))
        bundle.refresh()
        self.assertEqual((bundle.path / "dags.py").read_text(), "A = 2\n")
        fake_egret.point(self.egret.root, ENV, "r-0001")
        bundle.refresh()
        self.assertEqual(bundle.get_current_version().version, "r-0001")
        self.assertEqual((bundle.path / "dags.py").read_text(), "A = 1\n")

    def test_pinned_old_release_is_downloaded_again_after_removal(self):
        self.egret.publish("r-0001", GOOD)
        self.egret.publish("r-0002", GOOD)
        bundle = self.bundle(version="r-0001")
        bundle.initialize()
        self.assertEqual(bundle.path.name, "r-0001")
        import shutil

        shutil.rmtree(bundle.path)
        again = self.bundle(version="r-0001")
        again.initialize()
        self.assertTrue((again.path / "dags.py").is_file())

    def test_egret_down(self):
        self.egret.publish("r-0001", GOOD)
        self.bundle().initialize()
        self.egret.stop()
        # A restarted processor keeps what it has; refresh reports the outage.
        processor = self.bundle()
        processor.initialize()
        self.assertEqual(processor.get_current_version().version, "r-0001")
        with self.assertRaisesRegex(BundleError, "cannot reach Egret"):
            processor.refresh()
        self.bundle(version="r-0001").initialize()  # on disk: no network
        with self.assertRaisesRegex(BundleError, "cannot reach Egret for release r-0002"):
            self.bundle(version="r-0002").initialize()
        self.egret = Egret()

    def test_twelve_processes_see_only_whole_releases(self):
        data = archive(*[(f"m/{i}.py", "file", "x = 1\n" * 200) for i in range(300)])
        self.egret.publish("r-0001", data)
        args = (self.name, self.egret.url, str(self.egret.root / "token"), "r-0001")
        with multiprocessing.get_context("fork").Pool(12) as pool:
            seen = pool.map(_initialize, [args] * 12)
        self.assertEqual(seen, ["300"] * 12)


class Releases(BundleCase):
    def load(self, variant: str, release: str, **kwargs):
        from airflow.dag_processing.dagbag import BundleDagBag

        data = releases.build(release, variant, **kwargs)
        self.egret.publish(release, data)
        bundle = self.bundle(version=release)
        bundle.initialize()
        for name in ("egret_release_helper",):
            sys.modules.pop(name, None)
        before = list(sys.path)
        try:
            return bundle, BundleDagBag(
                dag_folder=bundle.path, bundle_path=bundle.path, bundle_name=self.name
            )
        finally:
            sys.path[:] = before

    def test_good_release_parses_and_carries_its_marker_twice(self):
        bundle, bag = self.load("ok", "r-0001")
        self.assertEqual(bag.import_errors, {})
        self.assertEqual(sorted(bag.dags), ["k3_other", "k3_release"])
        self.assertIn("r-0001", bag.dags["k3_release"].description)
        self.assertIn('MARKER = "r-0001"', (bundle.path / "egret_release_helper.py").read_text())
        record = json.loads((bundle.path / ".egret-fetch.json").read_text())
        self.assertGreater(record["bytes"], 0)

    def test_broken_release_is_an_import_error_in_the_main_dag(self):
        _, bag = self.load("broken", "r-0002")
        self.assertEqual([Path(p).name for p in bag.import_errors], ["k3_release.py"])
        self.assertEqual(list(bag.dags), ["k3_other"])

    def test_slow_release_only_slows_the_other_dag(self):
        data = releases.build("r-0003", "slow")
        with tarfile.open(fileobj=io.BytesIO(data)) as tar:
            self.assertIn(b"time.sleep(60)", tar.extractfile("k3_other.py").read())
            self.assertNotIn(b"time.sleep(60)", tar.extractfile("k3_release.py").read())

    def test_large_release_has_1000_models_and_50_mb(self):
        started = time.monotonic()
        bundle, bag = self.load("large", "r-0004")
        self.assertEqual(bag.import_errors, {})
        self.assertEqual(len(list((bundle.path / "models").glob("*.sql"))), 1000)
        size = sum(p.stat().st_size for p in (bundle.path / "dbt_packages").rglob("*"))
        self.assertGreaterEqual(size, 50 * 1024 * 1024)
        record = json.loads((bundle.path / ".egret-fetch.json").read_text())
        print(f"\n      large release on 1 CPU: {record} ({time.monotonic() - started:.1f}s)")

    def test_escape_variants_are_refused(self):
        for release, variant in (("r-0005", "path_escape"), ("r-0006", "link")):
            with self.subTest(variant=variant):
                self.assert_refused(release, "archive entry", data=releases.build(release, variant))
        self.assert_control_accepts()


class Confirmation(unittest.TestCase):
    DAGS = ("k3_release", "k3_other")

    def decide(self, versions, errors=(), elapsed=10):
        return confirm.decide(
            self.DAGS, "r-0002", versions,
            [{"bundle_name": b, "filename": "f.py"} for b in errors], elapsed,
        )

    def test_confirmed_only_when_every_dag_reports_it_without_errors(self):
        both = {"k3_release": "r-0002", "k3_other": "r-0002"}
        self.assertEqual(self.decide(both), "confirmed")
        self.assertEqual(self.decide(both, errors=["other-bundle"]), "confirmed")
        self.assertEqual(self.decide(both, errors=["egret"]), "pending")
        self.assertEqual(self.decide(both, errors=["egret"], elapsed=120), "failed")

    def test_a_silent_parse_timeout_is_failed_not_confirmed(self):
        one = {"k3_release": "r-0002", "k3_other": "r-0001"}
        self.assertEqual(self.decide(one), "pending")
        self.assertEqual(self.decide(one, elapsed=120), "failed")
        self.assertEqual(self.decide({}, elapsed=120), "failed")


if __name__ == "__main__":
    unittest.main()
