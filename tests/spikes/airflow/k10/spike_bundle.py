"""A versioned bundle over a folder: `/releases/current` is the pointer, `/releases/<v>` a release."""

from pathlib import Path

from airflow.dag_processing.bundles.base import BaseDagBundle, BundleVersion

ROOT = Path("/releases")


class FolderReleaseBundle(BaseDagBundle):
    supports_versioning = True

    def _current(self):
        return (ROOT / "current").read_text().strip()

    def initialize(self):
        if self.version:  # a task, not the DAG processor
            with open(ROOT / "seen.log", "a") as out:
                out.write(f"{self.version} {self.version_data}\n")
        super().initialize()

    @property
    def path(self):
        return ROOT / (self.version or self._current())

    def get_current_version(self):
        v = self._current()
        return BundleVersion(version=v, data={"release": v})

    def refresh(self):
        pass
