#!/usr/bin/env python3
"""Builds a K-3 release archive.  releases.py <release> <variant> <out.tar.gz>; prints SHA-256.

Variants: ok, broken (syntax error in the main DAG), slow (the other DAG outlives the parse
timeout), path_escape, link, large (1,000 models and 50 MB of packages), k4 (the probe Dag only),
k4trino (the Trino Dags and their dbt project).
"""
from __future__ import annotations

import hashlib
import io
import os
import sys
import tarfile
from pathlib import Path

VARIANTS = ("ok", "broken", "slow", "path_escape", "link", "large", "k4", "k4trino")
HERE = Path(__file__).resolve().parent
TEMPLATES = next(p for p in (HERE.parent / "releases", Path("/releases")) if p.is_dir())


def build(release: str, variant: str = "ok") -> bytes:
    if variant not in VARIANTS:
        raise ValueError(f"unknown variant {variant}")
    main = (TEMPLATES / "k3_release.py").read_text().replace("__RELEASE__", release)
    other = (TEMPLATES / "k3_other.py").read_text().replace("__RELEASE__", release)
    other = other.replace("__SLOW__", "time.sleep(60)" if variant == "slow" else "")
    if variant == "broken":
        main += "\ndef broken(:\n"
    files = {
        "k3_release.py": main.encode(),
        "k3_other.py": other.encode(),
        "egret_release_helper.py": f'MARKER = "{release}"\n'.encode(),
    }
    if variant == "k4":
        probe = (TEMPLATES / "k4_probe.py").read_text().replace("__RELEASE__", release)
        files = {"k4_probe.py": probe.encode()}
    if variant == "k4trino":
        dag = (TEMPLATES / "k4_trino_dag.py").read_text().replace("__RELEASE__", release)
        project = TEMPLATES / "k4_trino_dbt"
        files = {"k4_trino.py": dag.encode()}
        files.update({f"dbt/{p.relative_to(project)}": p.read_bytes()
                      for p in sorted(project.rglob("*")) if p.is_file()})
    if variant == "large":
        for i in range(1000):
            sql = f"select {i} as id from {{{{ ref('model_{max(i - 1, 0)}') }}}}\n"
            files[f"models/model_{i}.sql"] = sql.encode()
        for i in range(50):
            files[f"dbt_packages/pkg/blob_{i}.bin"] = os.urandom(1 << 20)  # does not compress
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz", compresslevel=6) as tar:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
        if variant == "path_escape":
            info = tarfile.TarInfo("../egret-k3-escaped")
            info.size = 1
            tar.addfile(info, io.BytesIO(b"x"))
        if variant == "link":
            info = tarfile.TarInfo("egret-k3-link")
            info.type, info.linkname = tarfile.SYMTYPE, "/etc/passwd"
            tar.addfile(info)
    return buffer.getvalue()


if __name__ == "__main__":
    release, variant, out = sys.argv[1:4]
    data = build(release, variant)
    Path(out).write_bytes(data)
    print(hashlib.sha256(data).hexdigest())
