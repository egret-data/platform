# Tests the demo git host's REST answers egret cannot do without. Needs python3 and git, nothing else.
import os
import subprocess
import tempfile
import unittest

WORK = tempfile.TemporaryDirectory()
os.environ["STUB_DATA"] = os.path.join(WORK.name, "data")
os.environ["STUB_SEED_DIR"] = os.path.join(WORK.name, "seed")

import stub  # noqa: E402  (reads the two variables above)

SLUG = "demo/shop"


def commit(path, text, branch, parent):
    """One commit on `branch` that writes `path`, made without a working tree."""
    blob = stub.git(SLUG, "hash-object", "-w", "--stdin", inp=text).stdout.strip()
    index = os.path.join(WORK.name, "index")
    env = dict(os.environ, GIT_INDEX_FILE=index, GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@egret.local",
               GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@egret.local")

    def run(*args):
        return subprocess.run(["git", "-C", stub.repo_dir(SLUG), *args], check=True, capture_output=True,
                              text=True, env=env).stdout.strip()

    run("read-tree", parent) if parent else run("read-tree", "--empty")
    run("update-index", "--add", "--cacheinfo", f"100644,{blob},{path}")
    sha = run("commit-tree", run("write-tree"), *(["-p", parent] if parent else []), "-m", path)
    run("update-ref", f"refs/heads/{branch}", sha)
    return sha


class Compare(unittest.TestCase):
    def test_lists_what_the_head_changed_since_it_forked(self):
        os.makedirs(stub.repo_dir(SLUG))
        subprocess.run(["git", "init", "--bare", "-q", "-b", "main", stub.repo_dir(SLUG)], check=True)
        fork = commit("a.sql", "select 1\n", "main", None)
        head = commit("b.sql", "select 2\n", "feature", fork)
        base = commit("c.sql", "select 3\n", "main", fork)

        code, body, _ = stub.H.api(None, "GET", f"/repos/{SLUG}/compare/{base}...{head}", {"per_page": ["1"]}, {})

        self.assertEqual(code, 200, body)
        self.assertEqual(body["merge_base_commit"]["sha"], fork)
        self.assertEqual([(f["filename"], f["status"]) for f in body["files"]], [("b.sql", "added")])

        code, _, _ = stub.H.api(None, "GET", f"/repos/{SLUG}/compare/{base}...{'0' * 40}", {}, {})
        self.assertEqual(code, 404)


if __name__ == "__main__":
    unittest.main()
