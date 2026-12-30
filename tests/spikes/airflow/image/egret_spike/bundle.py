"""K-3: a DAG bundle whose version is an Egret release.

A release is downloaded once per disk as `versions/<release>`: fetched to a temporary file,
checked against its SHA-256, checked entry by entry, unpacked beside the target and renamed
into place. A `versions/<release>` folder that exists is therefore complete.

The DAG processor follows the environment's `current` pointer (`refresh`). A task pod is
given a release and fetches exactly that one (`initialize`).
"""
from __future__ import annotations

import hashlib
import json
import logging
import os
import re
import shutil
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path, PurePosixPath

from airflow.dag_processing.bundles.base import BaseDagBundle, BundleVersion

log = logging.getLogger(__name__)

RELEASE_NAME = re.compile(r"r-[0-9]{4,}")
MAX_ARCHIVE_BYTES = 512 * 1024 * 1024
MAX_UNPACKED_BYTES = 1024 * 1024 * 1024
FETCH_RECORD = ".egret-fetch.json"
HTTP_TIMEOUT_SECONDS = 15


class BundleError(Exception):
    """A release could not be fetched, or was refused."""


class EgretReleaseBundle(BaseDagBundle):
    supports_versioning = True

    def __init__(self, *, base_url: str, environment: str, token_file: str, **kwargs):
        # No I/O here: the scheduler and API server construct bundles without a token.
        super().__init__(**kwargs)
        self.base_url = base_url.rstrip("/")
        self.environment = environment
        self.token_file = token_file

    # ------------------------------------------------------------------ Airflow's interface
    def initialize(self) -> None:
        if self.version:
            with self.lock():
                self._ensure(self.version, (self.version_data or {}).get("sha256"))
        else:
            try:
                self.refresh()
            except BundleError:
                current = self._current()
                if not current or not (self.versions_dir / current["release"]).is_dir():
                    raise
                log.warning("keeping release %s", current["release"], exc_info=True)
        super().initialize()

    @property
    def path(self) -> Path:
        release = self.version
        if not release:
            current = self._current()
            release = current["release"] if current else "none"
        return self.versions_dir / release

    def get_current_version(self) -> BundleVersion | None:
        if self.version:
            return BundleVersion(version=self.version, data=self.version_data)
        current = self._current()
        if not current:
            return None
        return BundleVersion(version=current["release"], data={"sha256": current["sha256"]})

    def refresh(self) -> None:
        if self.version:
            raise BundleError(f"release {self.version} is pinned; it cannot be refreshed")
        with self.lock():
            pointer = self._get_json(f"/bundles/{self.environment}/current", "the current release")
            release, sha256 = pointer.get("release"), pointer.get("sha256")
            self._ensure(release, sha256)
            self.base_dir.mkdir(parents=True, exist_ok=True)
            staged = self.base_dir / "current.json.new"
            staged.write_text(json.dumps({"release": release, "sha256": sha256}))
            os.replace(staged, self.base_dir / "current.json")

    # ------------------------------------------------------------------ fetch and unpack
    def _current(self) -> dict | None:
        try:
            return json.loads((self.base_dir / "current.json").read_text())
        except FileNotFoundError:
            return None

    def _open(self, url_path: str, what: str):
        url = self.base_url + url_path
        try:
            token = Path(self.token_file).read_text().strip()
            request = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"})
            return urllib.request.urlopen(request, timeout=HTTP_TIMEOUT_SECONDS)
        except urllib.error.HTTPError as exc:
            raise BundleError(f"Egret refused {what} ({url}): HTTP {exc.code}") from exc
        except OSError as exc:
            raise BundleError(f"cannot reach Egret for {what} ({url}): {exc}") from exc

    def _get_json(self, url_path: str, what: str) -> dict:
        with self._open(url_path, what) as response:
            return json.loads(response.read(64 * 1024))

    def _ensure(self, release: str, sha256: str | None) -> None:
        if not isinstance(release, str) or not RELEASE_NAME.fullmatch(release):
            raise BundleError(f"not a release name: {release!r}")
        target = self.versions_dir / release
        if target.is_dir():
            return
        started = time.monotonic()
        what = f"release {release} of environment {self.environment}"
        if not sha256:
            sha256 = self._get_json(f"/bundles/{self.environment}/{release}.json", what)["sha256"]
        scratch = self.base_dir / "tmp"
        scratch.mkdir(parents=True, exist_ok=True)
        self.versions_dir.mkdir(parents=True, exist_ok=True)
        work = Path(tempfile.mkdtemp(prefix=f"{release}-", dir=scratch))
        try:
            download = work / "archive.tar.gz"
            digest, size = hashlib.sha256(), 0
            url_path = f"/bundles/{self.environment}/{release}.tar.gz"
            with self._open(url_path, what) as response, download.open("wb") as out:
                try:
                    while chunk := response.read(1 << 20):
                        size += len(chunk)
                        if size > MAX_ARCHIVE_BYTES:
                            raise BundleError(f"refused {what}: archive is too large")
                        digest.update(chunk)
                        out.write(chunk)
                except OSError as exc:
                    raise BundleError(f"cannot reach Egret for {what}: {exc}") from exc
            if digest.hexdigest() != sha256:
                raise BundleError(f"refused {what}: checksum is not {sha256}")
            tree = work / "tree"
            self._unpack(download, tree, what)
            record = {"seconds": round(time.monotonic() - started, 3), "bytes": size}
            (tree / FETCH_RECORD).write_text(json.dumps(record))
            os.rename(tree, target)
            log.info("fetched %s: %s", what, record)
        finally:
            shutil.rmtree(work, ignore_errors=True)

    @staticmethod
    def _unpack(download: Path, tree: Path, what: str) -> None:
        """Only regular files and folders below the root; all are checked before any is written."""
        try:
            with tarfile.open(download, mode="r:gz") as tar:
                members = tar.getmembers()
                for member in members:
                    name = PurePosixPath(member.name)
                    if name.is_absolute() or ".." in name.parts or not (member.isreg() or member.isdir()):
                        raise BundleError(f"refused {what}: archive entry {member.name!r}")
                if sum(member.size for member in members) > MAX_UNPACKED_BYTES:
                    raise BundleError(f"refused {what}: unpacked size is too large")
                tree.mkdir()
                tar.extractall(tree, members=members, filter="data")
        except tarfile.TarError as exc:
            raise BundleError(f"refused {what}: not a readable archive: {exc}") from exc
