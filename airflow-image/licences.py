#!/usr/bin/env python3
"""Packages and licences of a built egret-airflow image. Needs Docker and the standard library.

    licences.py IMAGE [--out licences.csv]   list every Debian and Python package with its licence
    licences.py IMAGE --check                also fail on a package that accepted-packages.csv lacks,
                                             or whose declared licence differs from the one there
    licences.py IMAGE --accept               rewrite accepted-packages.csv from the image, keeping notes

A licence is what the package itself declares, not a legal reading of it. Libraries compiled into
a binary wheel are not listed.
"""

import argparse
import csv
import json
import subprocess
import sys
from pathlib import Path

ACCEPTED = Path(__file__).resolve().parent / "accepted-packages.csv"
PYTHONS = {"airflow": "/home/airflow/.local/bin/python"} | {
    m: f"/opt/dbt/{m}/bin/python" for m in ("1.10", "1.11", "1.12")
}
NOTES = {"mysql-connector-python": "not for publication, owner's question 1"}

# Runs inside the image.
PYTHON_LIST = r"""
import importlib.metadata as md, json
out = []
for d in md.distributions():
    m = d.metadata
    licence = m.get("License-Expression") or ""
    if not licence:
        licence = " | ".join(c.split(" :: ")[-1] for c in m.get_all("Classifier") or [] if c.startswith("License ::"))
    if not licence:
        text = (m.get("License") or "").strip()
        licence = text.splitlines()[0][:80] if text else ""
    out.append((m["Name"].lower().replace("_", "-"), d.version, licence))
print(json.dumps(out))
"""
DEB_LIST = r"""
import glob, json, re
out = {}
for path in ["/var/lib/dpkg/status", *glob.glob("/var/lib/dpkg/status.d/*")]:
    try:
        text = open(path, errors="replace").read()
    except (FileNotFoundError, IsADirectoryError):
        continue
    for block in text.split("\n\n"):
        name = re.search(r"^Package: (\S+)", block, re.M)
        version = re.search(r"^Version: (\S+)", block, re.M)
        status = re.search(r"^Status: (.*)", block, re.M)
        if not name or not version or (status and not status.group(1).endswith(" installed")):
            continue
        try:
            copyright = open(f"/usr/share/doc/{name.group(1)}/copyright", errors="replace").read()
        except OSError:
            copyright = ""
        licences = sorted(set(re.findall(r"^License: *(\S.*?) *$", copyright, re.M)))
        out[name.group(1)] = (name.group(1), version.group(1), " | ".join(licences))
print(json.dumps(list(out.values())))
"""


def inside(image, python, program):
    result = subprocess.run(
        ["docker", "run", "--rm", "-i", "--network", "none", "--entrypoint", python, image, "-"],
        input=program, capture_output=True, text=True, timeout=600,
    )
    if result.returncode:
        sys.exit(f"{python} in {image} failed: {result.stderr.strip()[-500:]}")
    return json.loads(result.stdout)


def packages(image):
    rows = {("os", "deb", *p) for p in inside(image, PYTHONS["airflow"], DEB_LIST)}
    for environment, python in PYTHONS.items():
        rows |= {(environment, "python", *p) for p in inside(image, python, PYTHON_LIST)}
    return sorted(rows)


def write(path, header, rows):
    with open(path, "w", newline="") as handle:
        out = csv.writer(handle, lineterminator="\n")
        out.writerow(header)
        out.writerows(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("image")
    parser.add_argument("--out", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--accept", action="store_true")
    args = parser.parse_args()

    rows = packages(args.image)
    if args.out:
        write(args.out, ["environment", "type", "name", "version", "licences"],
              [(*r[:4], r[4] or "NOT-DECLARED") for r in rows])
    declared = {}
    for row in rows:
        declared.setdefault(row[:3], set()).add(row[4] or "NOT-DECLARED")
    keys = sorted(declared)
    licences = {k: " / ".join(sorted(v)) for k, v in declared.items()}
    old = {}
    if ACCEPTED.exists():
        with ACCEPTED.open(newline="") as handle:
            old = {(r["environment"], r["type"], r["name"]): r for r in csv.DictReader(handle)}
    if args.accept:
        write(ACCEPTED, ["environment", "type", "name", "licence", "note"],
              [(*k, licences[k], old.get(k, {}).get("note") or NOTES.get(k[2], "")) for k in keys])
    if args.check:
        new = [k for k in keys if k not in old]
        for environment, kind, name in new:
            print(f"not accepted: {kind} package {name} in {environment}")
        changed = [k for k in keys if k in old and old[k].get("licence") != licences[k]]
        for key in changed:
            environment, kind, name = key
            print(f"licence changed: {kind} package {name} in {environment}: "
                  f"accepted {old[key].get('licence')!r}, now {licences[key]!r}")
        if new or changed:
            sys.exit(f"{len(new)} new package(s), {len(changed)} changed licence(s). "
                     "Read their licences, then run licences.py IMAGE --accept.")
    print(f"{len(rows)} packages")


if __name__ == "__main__":
    main()
