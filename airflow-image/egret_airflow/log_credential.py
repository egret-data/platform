"""The log store's credential is renewed in its mounted file; botocore reads that file only once.

Every signature asks the credential object for its values, so the object looks at the file again when it
has been replaced. Only the file AWS_SHARED_CREDENTIALS_FILE names is treated so.
"""
import os

from botocore.credentials import Credentials, SharedCredentialProvider

FILE = "AWS_SHARED_CREDENTIALS_FILE"
_load = SharedCredentialProvider.load


def _version(path):
    try:
        stat = os.stat(path)
    except OSError:
        return None
    return stat.st_ino, stat.st_mtime_ns, stat.st_size


class _Renewed(Credentials):
    def __init__(self, provider, path, first, version):
        super().__init__(first.access_key, first.secret_key, first.token, first.method)
        self._provider, self._path, self._current, self._seen = provider, path, first, version

    def get_frozen_credentials(self):
        version = _version(self._path)
        if version is not None and version != self._seen:
            # A file that does not read leaves the last credential; the next request tries again.
            latest = _load(self._provider)
            if latest is not None:
                self._current, self._seen = latest, version
        return self._current.get_frozen_credentials()


def _renewed(provider):
    path = os.environ.get(FILE)
    # Looked at before the read: a replacement in between is then seen at the next request.
    version = _version(path) if path else None
    first = _load(provider)
    if first is None or not path:
        return first
    return _Renewed(provider, path, first, version)


def install():
    SharedCredentialProvider.load = _renewed
