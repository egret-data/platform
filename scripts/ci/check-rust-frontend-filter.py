#!/usr/bin/env python3
"""Fail when Rust code names a frontend path that the `rust_frontend` filter in .github/workflows/ci.yml misses.

CI skips the long Rust jobs for pull requests that only touch frontend/**, except for the paths in
that filter. If a crate starts reading another frontend file, a frontend-only change to it would no
longer run the Rust test that reads it; this check catches that on the next Rust run.
"""
import fnmatch
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
FILTER = ROOT / ".github/workflows/ci.yml"
# Whole-tree scans, covered by the rust-frontend-guard job rather than the filter.
WHOLE_TREE = {"frontend/src", "frontend"}

block = FILTER.read_text().split("            rust_frontend:\n", 1)[1].split("\n      - ", 1)[0]
globs = re.findall(r"^\s*-\s*'([^']+)'", block, re.M)
if not globs:
    sys.exit(f"{FILTER}: no globs found")


def covered(path: str) -> bool:
    for g in globs:
        if fnmatch.fnmatchcase(path, g) or fnmatch.fnmatchcase(path + "/x", g):
            return True
    return False


missing = {}
for rs in (ROOT / "crates").rglob("*.rs"):
    for m in re.finditer(r"frontend/[A-Za-z0-9_./-]+", rs.read_text(errors="replace")):
        p = m.group(0).rstrip("/.")
        if p in WHOLE_TREE or covered(p):
            continue
        missing.setdefault(p, rs.relative_to(ROOT))

for p, rs in sorted(missing.items()):
    print(f"::error file={rs}::{p} is read by Rust but not listed in {FILTER.relative_to(ROOT)}")
sys.exit(1 if missing else 0)
