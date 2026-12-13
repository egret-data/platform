"""git for one working copy.

Local operations (status, diff, commit, checkout, merge, ...) run here, as the session uid, with
no credential. Everything that talks to the origin (clone, fetch, push) is delegated to the git
sidecar (gitd.py, its own uid) through `gitd_client`: the repository credential never reaches
this process or its children (#1002). A request carries only an opaque grant handle (`Remote`).
"""
import os
import re
import shutil
import signal
import subprocess
import tempfile
import uuid

from . import gitd_client
from .errors import ApiError
from .fsops import clean_rel

# The sidecar's mirrors, mounted read-only here: the working copy is cloned and fetched FROM them
# by this process, as this uid, with no credential (#1009). The sidecar never runs git here.
MIRROR_ROOT = os.environ.get("EGRET_GITD_MIRROR", "/run/egret-mirror")
INCOMING = ".egret-incoming"  # next to the working copy: where a bundle to push is left
_MIRROR_RE = re.compile(r"^[0-9a-f]{16}/mirror\.git$")
MAX_DIFF_BYTES = 5 * 1024 * 1024
TIMEOUT_LOCAL = 60
_BRANCH_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._/-]{0,199}$")


def check_branch(name, what="branch"):
    if (
        not isinstance(name, str)
        or not _BRANCH_RE.fullmatch(name)
        or ".." in name
        or name.endswith("/")
        or name.endswith(".lock")
        or "//" in name
    ):
        raise ApiError(400, "invalid_input", f"invalid {what} name")
    return name


WARN_FILES = 5


def clean_line(path):
    """A path out of git, safe to show in one line."""
    return "".join(c if c.isprintable() else "?" for c in path)


class Remote:
    """The origin, as the sidecar knows it: an opaque grant egret registered (no credential)."""

    def __init__(self, spec):
        spec = spec or {}
        self.grant = spec.get("grant")


class Git:
    def __init__(self, repo_dir, project_dir, default_branch, author=None):
        self.repo = repo_dir
        self.cwd = project_dir
        self.default_branch = default_branch
        self.author = author or {}

    # -- process plumbing -------------------------------------------------------------

    def _env(self, tmpdir):
        conf = [
            ("http.followRedirects", "false"),
            # (`safe.directory` is not set here: git reads it from the global config file only,
            # never from GIT_CONFIG_COUNT or -c. `run(safe_dir=...)` writes that file.)
            ("core.sharedRepository", "group"),
        ]
        env = {
            "PATH": os.environ.get("PATH", ""),
            "HOME": tmpdir,
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
            # no network from here: remotes go through the sidecar
            "GIT_ALLOW_PROTOCOL": "none",
            "GIT_LITERAL_PATHSPECS": "1",
            "GIT_OPTIONAL_LOCKS": "0",
            "LC_ALL": "C",
            "GIT_CONFIG_COUNT": str(len(conf)),
        }
        for i, (k, v) in enumerate(conf):
            env[f"GIT_CONFIG_KEY_{i}"] = k
            env[f"GIT_CONFIG_VALUE_{i}"] = v
        return env

    def run(self, args, cwd=None, ok_codes=(0,), check=True, input_=None, file_transport=False,
            safe_dir=None):
        """Run a local git; the whole process group is killed on timeout. Returns stdout text.

        `safe_dir` is a repository owned by another uid (the sidecar's mirror) that git would
        refuse as "dubious ownership". It is trusted, that exact path and nothing else, through a
        one-line global config in this call's private tmpdir."""
        tmpdir = tempfile.mkdtemp(prefix="egret-git-")
        os.chmod(tmpdir, 0o700)
        try:
            env = self._env(tmpdir)
            if safe_dir:
                cfg = os.path.join(tmpdir, "gitconfig")
                with open(cfg, "w") as f:
                    f.write("[safe]\n\tdirectory = " + os.path.realpath(safe_dir) + "\n")
                env["GIT_CONFIG_GLOBAL"] = cfg
            if file_transport:
                # a path, never a network: the sidecar's mirror
                env["GIT_ALLOW_PROTOCOL"] = "file"
            ident = []
            if self.author.get("name"):
                ident = [
                    "-c",
                    f"user.name={self.author['name']}",
                    "-c",
                    f"user.email={self.author.get('email', '')}",
                ]
            argv = ["git", *ident, *args]
            p = subprocess.Popen(
                argv,
                cwd=cwd or self.cwd,
                env=env,
                stdin=subprocess.PIPE if input_ is not None else subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                start_new_session=True,
            )
            try:
                out, err = p.communicate(input_, timeout=TIMEOUT_LOCAL)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                p.communicate()
                raise ApiError(504, "git_timeout", f"git timed out after {TIMEOUT_LOCAL}s")
            if check and p.returncode not in ok_codes:
                msg = err.decode("utf-8", "replace").strip()
                lines = [ln for ln in msg.splitlines() if ln.strip()]
                line = next((ln for ln in lines if ln.startswith(("fatal:", "error:"))),
                            lines[0] if lines else "git failed")
                raise ApiError(422, "git_failed", line[:300])
            return out.decode("utf-8", "replace") if p.returncode in ok_codes else ""
        finally:
            shutil.rmtree(tmpdir, ignore_errors=True)

    # -- clone ------------------------------------------------------------------------

    @staticmethod
    def _mirror_path(resp):
        rel = resp.get("mirror") if isinstance(resp, dict) else None
        if not isinstance(rel, str) or not _MIRROR_RE.fullmatch(rel):
            raise ApiError(502, "git_failed", "the git sidecar returned no mirror")
        return os.path.join(MIRROR_ROOT, rel)

    def _from_mirror(self, resp, branch=None, prune=False):
        """Fetch from the sidecar's mirror into this working copy: this uid, no credential."""
        mirror = self._mirror_path(resp)
        spec = (f"+refs/heads/{branch}:refs/remotes/origin/{branch}" if branch
                else "+refs/heads/*:refs/remotes/origin/*")
        self.run(["fetch", "--no-tags", "--no-recurse-submodules", *(["--prune"] if prune else []),
                  "--", mirror, spec], file_transport=True, safe_dir=mirror)

    @staticmethod
    def clone(branch, dest, remote):
        """The sidecar brings the branches into its mirror (it holds the credential); this
        process clones from the mirror and points `origin` at the url egret registered."""
        if os.path.isdir(os.path.join(dest, ".git")):
            return False
        check_branch(branch)
        try:
            resp = gitd_client.call(remote.grant, "clone", {"branch": branch})
        except ApiError as e:
            if e.code == "git_failed" and "not found in upstream" in e.message:
                raise ApiError(422, "default_branch_not_found",
                               "the project's default branch is not on the remote")
            raise
        url = resp.get("url")
        if not isinstance(url, str) or not url or url.startswith("-"):
            raise ApiError(502, "git_failed", "the git sidecar returned no url")
        parent = os.path.dirname(os.path.abspath(dest))
        os.makedirs(parent, exist_ok=True)
        g = Git(dest, parent, branch)
        mirror = Git._mirror_path(resp)
        g.run(["clone", "--branch", branch, "--no-hardlinks", "--no-recurse-submodules", "--",
               mirror, dest], cwd=parent, file_transport=True, safe_dir=mirror)
        g.run(["remote", "set-url", "origin", url], cwd=dest)
        return True

    def switch_default(self, branch, remote):
        """The project's default branch changed: check the new one out if that loses nothing.

        Returns None once on `branch`, else a one-line warning (`default_branch_pending: ...`)
        and leaves everything as it is: tracked files with uncommitted changes, or untracked
        files the new branch would overwrite, stop the switch. The user commits or discards
        them and the next init switches. A local branch of that name is reused as it is (never
        reset); otherwise it is created from the remote one. A branch that is not on the remote
        is 422 `default_branch_not_found`.
        """
        check_branch(branch)
        cur = self.run(["symbolic-ref", "--short", "-q", "HEAD"], ok_codes=(0, 1)).strip()
        if cur == branch:
            return None
        try:
            resp = gitd_client.call(remote.grant, "fetch", {"branch": branch})
            self._from_mirror(resp, branch)
        except ApiError as e:
            if e.code == "git_failed" and "couldn't find remote ref" in e.message:
                raise ApiError(422, "default_branch_not_found",
                               "the project's default branch is not on the remote")
            raise
        blocking = self._blocking_files(branch)
        if blocking:
            shown = ", ".join(blocking[:WARN_FILES])
            more = f", +{len(blocking) - WARN_FILES} more" if len(blocking) > WARN_FILES else ""
            return (
                f"default_branch_pending: the default branch is now {branch} but the working "
                f"copy is on {cur or 'a detached HEAD'} and {shown}{more} would be lost or "
                "overwritten; commit or discard them, then restart the session"
            )
        have = self.run(["rev-parse", "--verify", "-q", f"refs/heads/{branch}"],
                        ok_codes=(0, 1)).strip()
        if have:
            self.run(["checkout", branch, "--"])
        else:
            self.run(["checkout", "-b", branch, "--track", f"origin/{branch}"])
        return None

    def _blocking_files(self, branch):
        """Repo-relative paths that stop a checkout of `branch`: tracked files with changes, and
        files the branch tracks that are on disk but not tracked here (untracked, or ignored:
        checkout would silently overwrite an ignored one). Only the branch's own paths are
        looked at, so ignored trees such as target/ or dbt_packages/ are never scanned."""
        def lines(args):
            raw = self.run(args)
            return [clean_line(p) for p in raw.split("\x00") if p]

        changed = lines(["diff", "--name-only", "-z", "HEAD", "--"])
        here = set(lines(["ls-tree", "-r", "--name-only", "-z", "HEAD"]))
        theirs = lines(["ls-tree", "-r", "--name-only", "-z", f"refs/remotes/origin/{branch}"])
        top = self.run(["rev-parse", "--show-toplevel"]).strip()
        in_the_way = [p for p in theirs
                      if p not in here and os.path.lexists(os.path.join(top, p))]
        return sorted(set(changed) | set(in_the_way))

    # -- status -----------------------------------------------------------------------

    def _prefix(self):
        top = self.run(["rev-parse", "--show-prefix"]).strip()
        return top  # '' at the repo root, else 'sub/dir/'

    def status_map(self):
        """{project-relative path: (flag, staged)} plus branch info."""
        prefix = self._prefix()
        raw = self.run(["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"])
        branch, upstream, ahead, behind = "", None, 0, 0
        changes = {}
        parts = raw.split("\x00")
        i = 0
        while i < len(parts):
            ln = parts[i]
            i += 1
            if not ln:
                continue
            if ln.startswith("# branch.head "):
                branch = ln[len("# branch.head "):]
            elif ln.startswith("# branch.upstream "):
                upstream = ln[len("# branch.upstream "):]
            elif ln.startswith("# branch.ab "):
                m = re.match(r"# branch.ab \+(\d+) -(\d+)", ln)
                if m:
                    ahead, behind = int(m.group(1)), int(m.group(2))
            elif ln.startswith("#"):
                continue
            elif ln.startswith("? "):
                self._add(changes, prefix, ln[2:], "?", False)
            elif ln.startswith("1 "):
                f = ln.split(" ", 8)
                self._add(changes, prefix, f[8], self._flag(f[1]), f[1][0] != ".")
            elif ln.startswith("2 "):
                f = ln.split(" ", 9)
                i += 1  # the original path follows as its own NUL field
                self._add(changes, prefix, f[9], self._flag(f[1]), f[1][0] != ".")
            elif ln.startswith("u "):
                f = ln.split(" ", 10)
                self._add(changes, prefix, f[10], "M", False)
        return branch, upstream, ahead, behind, changes

    @staticmethod
    def _flag(xy):
        if "D" in xy:
            return "D"
        if "A" in xy:
            return "A"
        return "M"

    @staticmethod
    def _add(changes, prefix, path, flag, staged):
        if prefix and not path.startswith(prefix):
            return
        changes[path[len(prefix):]] = (flag, staged)

    def status(self):
        branch, upstream, ahead, behind, ch = self.status_map()
        return {
            "branch": branch,
            "upstream": upstream,
            "protected_branch": branch == self.default_branch,
            "ahead": ahead,
            "behind": behind,
            "changes": [
                {"path": p, "status": f, "staged": s} for p, (f, s) in sorted(ch.items())
            ],
        }

    def flags(self):
        """Per-path flag for the file tree, directories inheriting 'M' from their children."""
        _, _, _, _, ch = self.status_map()
        out = {}
        for p, (f, _) in ch.items():
            out[p] = f
            parts = p.split("/")[:-1]
            for n in range(1, len(parts) + 1):
                out.setdefault("/".join(parts[:n]), "M")
        return out

    def diff(self, rel):
        rel = clean_rel(rel)
        if not rel:
            raise ApiError(400, "invalid_path", "path is required")
        _, _, _, _, ch = self.status_map()
        if rel not in ch:
            raise ApiError(404, "not_found", "the path has no changes")
        flag = ch[rel][0]
        prefix = self._prefix()
        old = None
        if flag != "?" and flag != "A":
            r = subprocess_show(self, f"HEAD:{prefix}{rel}")
            old = r
        new = None
        if flag != "D":
            # Never follow a link: a typechange to a symlink must not reveal its target.
            full = os.path.join(os.path.realpath(self.cwd), rel)
            parent = os.path.realpath(os.path.dirname(full))
            top = os.path.realpath(self.cwd)
            inside = parent == top or parent.startswith(top + os.sep)
            if inside and os.path.isfile(full) and not os.path.islink(full):
                with open(full, "rb") as f:
                    new = f.read(MAX_DIFF_BYTES).decode("utf-8", "replace")
        return {"path": rel, "status": flag, "old_text": old, "new_text": new}

    def branches(self):
        raw = self.run(
            [
                "for-each-ref",
                "--format=%(refname)%09%(objectname)%09%(HEAD)",
                "refs/heads",
                "refs/remotes",
            ]
        )
        cur = self.run(["symbolic-ref", "--short", "-q", "HEAD"], ok_codes=(0, 1)).strip()
        out = []
        for ln in raw.splitlines():
            ref, sha, head = (ln.split("\t") + ["", ""])[:3]
            if ref.endswith("/HEAD"):
                continue
            if ref.startswith("refs/heads/"):
                out.append(
                    {
                        "name": ref[len("refs/heads/"):],
                        "remote": False,
                        "current": head.strip() == "*",
                        "sha": sha,
                    }
                )
            elif ref.startswith("refs/remotes/"):
                out.append(
                    {"name": ref[len("refs/remotes/"):], "remote": True, "current": False, "sha": sha}
                )
        return {"current": cur, "branches": out}

    # -- actions ----------------------------------------------------------------------

    def _refuse_protected(self):
        cur = self.run(["symbolic-ref", "--short", "-q", "HEAD"], ok_codes=(0, 1)).strip()
        if cur == self.default_branch:
            raise ApiError(
                422, "protected_branch", "the current branch is protected; create a branch first"
            )
        return cur

    def _paths(self, paths):
        return [p for p in (clean_rel(p) for p in paths) if p] if paths else None

    def pull(self, rebase, remote):
        # The sidecar fetches; the merge or rebase runs here, with no credential and no network.
        self._from_mirror(gitd_client.call(remote.grant, "fetch"))
        up = self.run(["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"],
                      ok_codes=(0, 128), check=False).strip()
        if not up:
            raise ApiError(422, "git_failed", "there is no tracking information for the current branch")
        if rebase:
            out = self.run(["rebase", "--", up])
        else:
            out = self.run(["merge", "--no-edit", "--", up])
        return {"status": self.status(), "sha": None, "message": out.strip()[:2000] or None}

    def commit(self, message, paths):
        if not isinstance(message, str) or not message.strip():
            raise ApiError(400, "invalid_input", "commit message is required")
        self._refuse_protected()
        ps = self._paths(paths)
        if ps:
            self.run(["add", "--", *ps])
        else:
            self.run(["add", "-A", "--", "."])
        tail = ["--only", "--", *ps] if ps else []
        # `git commit` exits 1 with "nothing to commit"; surface that plainly.
        out = self.run(["commit", "-m", message, *tail], ok_codes=(0, 1))
        if "nothing to commit" in out or "no changes added" in out:
            raise ApiError(422, "nothing_to_commit", "there is nothing to commit")
        sha = self.run(["rev-parse", "HEAD"]).strip()
        return {"status": self.status(), "sha": sha, "message": None}

    def push(self, set_upstream, remote):
        cur = self._refuse_protected()
        _, upstream, _, _, _ = self.status_map()
        # The objects leave as a bundle in the incoming directory; the sidecar copies that
        # regular file into its own scratch and reads it there. It never opens this repository.
        inc = os.path.join(os.path.dirname(os.path.abspath(self.repo)), INCOMING)
        os.makedirs(inc, mode=0o750, exist_ok=True)
        name = f"{uuid.uuid4().hex}.bundle"
        path = os.path.join(inc, name)
        try:
            self.run(["bundle", "create", "--quiet", path, f"refs/heads/{cur}"])
            os.chmod(path, 0o640)
            gitd_client.call(remote.grant, "push", {"branch": cur, "bundle": name})
        finally:
            try:
                os.unlink(path)
            except OSError:
                pass
        # The sidecar pushed to the registered url, so the tracking ref is updated here.
        self.run(["update-ref", f"refs/remotes/origin/{cur}", "HEAD"])
        if upstream is None and set_upstream is not False:
            self.run(["branch", "--set-upstream-to", f"origin/{cur}"])
        return {"status": self.status(), "sha": None, "message": None}

    def checkout(self, branch):
        check_branch(branch)
        local = branch[len("origin/"):] if branch.startswith("origin/") else branch
        check_branch(local)
        self.run(["checkout", local, "--"])
        return {"status": self.status(), "sha": None, "message": None}

    def create_branch(self, name, start):
        check_branch(name)
        args = ["checkout", "-b", name]
        if start:
            args.append(check_branch(start, "start point"))
        self.run(args)
        return {"status": self.status(), "sha": None, "message": None}

    def revert(self, paths):
        ps = self._paths(paths) or ["."]
        self.run(["reset", "-q", "--", *ps], ok_codes=(0, 1, 128), check=False)
        self.run(["checkout", "--", *ps], check=False)
        self.run(["clean", "-fdq", "--", *ps], check=False)
        return {"status": self.status(), "sha": None, "message": None}

    def prune(self, remote):
        self._from_mirror(gitd_client.call(remote.grant, "fetch", {"prune": True}), prune=True)
        cur = self.run(["symbolic-ref", "--short", "-q", "HEAD"], ok_codes=(0, 1)).strip()
        raw = self.run(["for-each-ref", "--format=%(refname:short)%09%(upstream:track)", "refs/heads"])
        gone = [
            ln.split("\t")[0]
            for ln in raw.splitlines()
            if "[gone]" in ln and ln.split("\t")[0] not in (cur, self.default_branch)
        ]
        for b in gone:
            self.run(["branch", "-D", b])
        msg = ("Deleted: " + ", ".join(gone)) if gone else "Nothing to prune"
        return {"status": self.status(), "sha": None, "message": msg}


def subprocess_show(g, spec):
    try:
        return g.run(["show", spec])
    except ApiError:
        return None


def _is_ip(host):
    import ipaddress

    try:
        ipaddress.ip_address(host)
        return True
    except ValueError:
        return False
