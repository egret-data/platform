"""File operations confined to the project root. No path leaves it, `.git` is invisible."""
import base64
import hashlib
import os
import shutil
import tempfile

from .errors import ApiError

MAX_FILE_BYTES = 5 * 1024 * 1024
HIDDEN = {".git"}


def clean_rel(raw):
    """Normalise a client path to a relative, `..`-free, `.git`-free POSIX path ('' = root)."""
    if raw is None:
        raw = ""
    if "\x00" in raw or "\\" in raw:
        raise ApiError(400, "invalid_path", "invalid path")
    if raw.startswith("/"):
        raise ApiError(400, "invalid_path", "path must be relative")
    parts = [p for p in raw.split("/") if p not in ("", ".")]
    if any(p == ".." or p in HIDDEN for p in parts):
        raise ApiError(400, "invalid_path", "invalid path")
    return "/".join(parts)


class Root:
    def __init__(self, path):
        self.path = os.path.realpath(path)

    def resolve(self, rel, must_exist=True):
        rel = clean_rel(rel)
        full = os.path.realpath(os.path.join(self.path, rel))
        # realpath follows symlinks: a link pointing outside the root fails here.
        if full != self.path and not full.startswith(self.path + os.sep):
            raise ApiError(400, "invalid_path", "path escapes the project")
        if must_exist and not os.path.lexists(full):
            raise ApiError(404, "not_found", "no such path")
        return rel, full


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def list_dir(root, rel, recursive, git_status):
    rel, full = root.resolve(rel)
    if not os.path.isdir(full):
        raise ApiError(404, "not_found", "not a directory")
    entries = []

    def walk(dir_full, dir_rel):
        try:
            names = sorted(os.listdir(dir_full))
        except OSError:
            return
        for name in names:
            if name in HIDDEN:
                continue
            p = os.path.join(dir_full, name)
            r = f"{dir_rel}/{name}" if dir_rel else name
            is_link = os.path.islink(p)
            if is_link:
                # Never follow a link out of the root; show it as the file it is.
                tgt = os.path.realpath(p)
                inside = tgt == root.path or tgt.startswith(root.path + os.sep)
                is_dir = inside and os.path.isdir(tgt)
            else:
                is_dir = os.path.isdir(p)
            try:
                size = None if is_dir else os.lstat(p).st_size
            except OSError:
                size = None
            entries.append(
                {
                    "path": r,
                    "name": name,
                    "kind": "dir" if is_dir else "file",
                    "size": size,
                    "git_status": git_status.get(r),
                }
            )
            if is_dir and recursive and not is_link:
                walk(p, r)

    walk(full, rel)
    return {"path": rel, "entries": entries}


def read_file(root, rel):
    rel, full = root.resolve(rel)
    if not os.path.isfile(full):
        raise ApiError(404, "not_found", "no such file")
    size = os.path.getsize(full)
    if size > MAX_FILE_BYTES:
        raise ApiError(413, "file_too_large", "file is too large to open in the editor")
    with open(full, "rb") as f:
        data = f.read()
    try:
        content, enc = data.decode("utf-8"), "utf8"
    except UnicodeDecodeError:
        content, enc = base64.b64encode(data).decode("ascii"), "base64"
    return {
        "path": rel,
        "content": content,
        "encoding": enc,
        "size": len(data),
        "sha256": sha256(data),
    }


def save_file(root, rel, body):
    rel, full = root.resolve(rel, must_exist=False)
    if not rel:
        raise ApiError(400, "invalid_path", "path is required")
    enc = body.get("encoding") or "utf8"
    content = body.get("content")
    if not isinstance(content, str):
        raise ApiError(400, "invalid_input", "content is required")
    if enc == "base64":
        try:
            data = base64.b64decode(content, validate=True)
        except Exception:
            raise ApiError(400, "invalid_input", "content is not valid base64")
    elif enc == "utf8":
        data = content.encode("utf-8")
    else:
        raise ApiError(400, "invalid_input", "unknown encoding")
    if len(data) > MAX_FILE_BYTES:
        raise ApiError(413, "file_too_large", "file is too large")
    base = body.get("base_sha256")
    if base is not None:
        cur = None
        if os.path.isfile(full):
            with open(full, "rb") as f:
                cur = sha256(f.read())
        if cur != base:
            raise ApiError(409, "file_changed", "the file changed since it was read")
    if os.path.isdir(full):
        raise ApiError(409, "path_exists", "a directory is in the way")
    parent = os.path.dirname(full)
    os.makedirs(parent, exist_ok=True)
    # makedirs may have followed a link; the parent must still be inside the root.
    real_parent = os.path.realpath(parent)
    if real_parent != root.path and not real_parent.startswith(root.path + os.sep):
        raise ApiError(400, "invalid_path", "path escapes the project")
    fd, tmp = tempfile.mkstemp(dir=parent, prefix=".egret-save-")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
        if os.path.exists(full):
            shutil.copymode(full, tmp)
        else:
            os.chmod(tmp, 0o644)
        os.replace(tmp, full)
    except BaseException:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise
    return {"path": rel, "sha256": sha256(data), "size": len(data)}


def delete_path(root, rel):
    rel, full = root.resolve(rel)
    if not rel:
        raise ApiError(400, "invalid_path", "cannot delete the project root")
    if os.path.islink(full) or os.path.isfile(full):
        os.unlink(full)
    else:
        shutil.rmtree(full)


def move_path(root, src, dst):
    src, sfull = root.resolve(src)
    dst, dfull = root.resolve(dst, must_exist=False)
    if not src or not dst:
        raise ApiError(400, "invalid_path", "path is required")
    if os.path.lexists(dfull):
        raise ApiError(409, "path_exists", "the target path already exists")
    if dst == src or dst.startswith(src + "/"):
        raise ApiError(400, "invalid_path", "cannot move a path into itself")
    os.makedirs(os.path.dirname(dfull), exist_ok=True)
    real_parent = os.path.realpath(os.path.dirname(dfull))
    if real_parent != root.path and not real_parent.startswith(root.path + os.sep):
        raise ApiError(400, "invalid_path", "path escapes the project")
    os.rename(sfull, dfull)
    is_dir = os.path.isdir(dfull)
    return {
        "path": dst,
        "name": dst.rsplit("/", 1)[-1],
        "kind": "dir" if is_dir else "file",
        "size": None if is_dir else os.path.getsize(dfull),
        "git_status": None,
    }
