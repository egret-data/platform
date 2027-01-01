#!/usr/bin/env python3
"""Checks a built egret-airflow image: test_image.py IMAGE

Needs Docker and the standard library only. Every check runs, each prints PASS or FAIL,
and the exit code is 1 if any failed. Independent checks run side by side.
"""

import json
import re
import subprocess
import sys
import tarfile
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
AIRFLOW_PYTHON = "/home/airflow/.local/bin/python"
MINORS = ("1.10", "1.11", "1.12")
PROVIDERS = {
    "standard": "1.22.1",
    "common-compat": "1.23.1",
    "common-io": "1.11.2",
    "common-sql": "3.2.0",
    "cncf-kubernetes": "12.0.0",
    "amazon": "9.42.0",
    "http": "6.4.1",
    "smtp": "3.2.2",
    "postgres": "7.1.2",
    "trino": "7.0.1",
}
DBT = {
    "1.10": {"dbt-core": "1.10.23", "dbt-trino": "1.10.6", "dbt-starrocks": "1.12.3"},
    "1.11": {"dbt-core": "1.11.17", "dbt-trino": "1.11.0", "dbt-starrocks": "1.12.3"},
    "1.12": {"dbt-core": "1.12.8", "dbt-trino": "1.12.0", "dbt-starrocks": "1.12.3"},
}

# What may be in no layer: Debian package names, then paths inside a layer.
BANNED_PACKAGES = re.compile(
    r"^(msodbcsql\d*|mssql-.*|mariadb.*|libmariadb.*|mysql-common|mysql-client.*|libmysqlclient.*"
    r"|freetds.*|tdsodbc|libsybdb\d+|libct\d+|docker-.*|docker\.io|uv)$"
)
BANNED_FILES = {
    "Microsoft ODBC driver": r"^opt/(microsoft|mssql-tools\d*)/|(^|/)libmsodbcsql[^/]*$",
    "MySQL or MariaDB client": r"^usr/(s?bin|local/bin)/(mysql|mariadb)[^/]*$"
    r"|(^|/)lib(mariadb|mysqlclient)[^/]*\.so[^/]*$|^usr/lib/([^/]+/)?libmariadb3/",
    "FreeTDS": r"^usr/(local/)?bin/(tsql|isql-tds|bsqldb|bsqlodbc|defncopy|fisql|freebcp|datacopy|osql)$"
    r"|(^|/)lib(sybdb|tdsodbc)[^/]*\.so[^/]*$|^etc/freetds/",
    "Docker CLI": r"^usr/((local/)?s?bin/docker[^/]*|libexec/docker/.*)$",
    # pip carries no uv; a package folder or a program of that exact name is uv itself.
    "uv": r"(^|/)bin/uvx?$|(^|/)site-packages/uv(-[^/]*\.dist-info)?/",
    "pip cache": r"(^|/)(\.cache/pip|pip/(http|http-v2|wheels))/.",
}

# What counts as a secret, in the layers and in the final file system.
SECRET_NAMES = (".netrc", ".pypirc", ".git-credentials", "id_rsa", "id_ed25519")
KEY_PATTERN = rb"-----BEGIN (RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----\s+[A-Za-z0-9+/]{40}"# Debian's GnuTLS carries the published keys of its own self-tests.
SELF_TEST_KEYS = r"^usr/lib/[^/]+/libgnutls\.so\.[\d.]+$"

# Runs inside the image as root: what only the final file system can answer.
SCAN = f"SECRET_NAMES = {SECRET_NAMES!r}\nKEY_PATTERN = {KEY_PATTERN!r}\n" + r'''
import json, os, re, stat
secrets, writable, caches = [], [], []
key = re.compile(KEY_PATTERN)
for top, dirs, files in os.walk("/"):
    if top == "/":
        dirs[:] = [d for d in dirs if d not in ("proc", "sys", "dev")]
    for name in dirs + files:
        path = os.path.join(top, name)
        info = os.lstat(path)
        if stat.S_ISLNK(info.st_mode):
            continue
        allowed = re.match(r"/(tmp|opt/airflow/(logs|dags))(/|$)", path)
        if info.st_mode & stat.S_IWOTH and not allowed:
            writable.append(path)
        if re.search(r"/(\.cache/pip|pip/(http|http-v2|wheels))$", path):
            caches.append(path)
        if stat.S_ISREG(info.st_mode):
            if name in SECRET_NAMES:
                secrets.append(path)
            elif info.st_size < 1_000_000:
                with open(path, "rb") as handle:
                    if key.search(handle.read()):
                        secrets.append(path)
print(json.dumps({"secrets": secrets, "writable": writable, "caches": caches}))
'''

# Runs inside the image as its own user.
DBT_OWNER = r'''
import json, os
found = [] if os.path.isdir("/opt/dbt") else ["/opt/dbt is missing"]
if os.access("/opt", os.W_OK):
    found.append("/opt is writable")
for top, dirs, files in os.walk("/opt/dbt"):
    for path in [top, *(os.path.join(top, n) for n in dirs + files)]:
        if os.path.islink(path):
            continue
        if os.lstat(path).st_uid != 0:
            found.append(path + " is not root's")
        elif os.access(path, os.W_OK):
            found.append(path + " is writable")
print(json.dumps(sorted(set(found))))
'''

# The results of the group of checks that runs in this thread.
group = threading.local()


def run(*args, stdin=None):
    return subprocess.run(args, input=stdin, capture_output=True, text=True, timeout=900)


def check(name, problems):
    problems = [p for p in problems if p]
    if problems:
        more = f" (+{len(problems) - 8} more)" if len(problems) > 8 else ""
        group.results.append(f"FAIL {name}: {'; '.join(problems[:8])}{more}")
    else:
        group.results.append(f"PASS {name}")


def inside(image, program, *args, user=None, stdin=None, extra=()):
    options = ["docker", "run", "--rm", "-i", "--network", "none", *extra]
    if user is not None:
        options += ["--user", user]
    return run(*options, "--entrypoint", program, image, *args, stdin=stdin)


def failed(result, what):
    if result.returncode:
        tail = (result.stderr or result.stdout).strip().splitlines()[-1:]
        return f"{what} exited {result.returncode}: {' '.join(tail)}"
    return None


def layers(image, work):
    """Every layer of the saved image, as (number, open tar)."""
    saved = Path(work, "image.tar")
    subprocess.run(["docker", "save", image, "-o", str(saved)], check=True)
    with tarfile.open(saved) as outer:
        manifest = json.load(outer.extractfile("manifest.json"))
        for number, name in enumerate(manifest[0]["Layers"]):
            with tarfile.open(fileobj=outer.extractfile(name), mode="r|*") as layer:
                yield number, layer


def read_member(layer, member, key):
    """Reads a file of a layer in blocks, whatever its size. Returns (holds a key, text of a small file)."""
    handle, tail, found, kept = layer.extractfile(member), b"", False, b""
    while block := handle.read(1 << 22):
        data = tail + block
        found = found or (b"PRIVATE KEY-----" in data and bool(key.search(data)))
        if len(kept) < 1 << 24:
            kept += block
        tail = data[-4096:]
    return found, kept.decode(errors="replace")


def check_layers(image):
    files = {what: [] for what in BANNED_FILES}
    packages, secrets = set(), []
    key = re.compile(KEY_PATTERN)
    patterns = {what: re.compile(p) for what, p in BANNED_FILES.items()}
    with tempfile.TemporaryDirectory() as work:
        for number, layer in layers(image, work):
            for member in layer:
                path = member.name.removeprefix("./").lstrip("/")
                # A whiteout removes a file of a lower layer; that layer is read on its own.
                if path.rsplit("/", 1)[-1].startswith(".wh."):
                    continue
                if not member.isdir():
                    for what, pattern in patterns.items():
                        if pattern.search(path):
                            files[what].append(f"layer {number}: {path}")
                if not member.isfile():
                    continue
                holds_key, text = read_member(layer, member, key)
                if (holds_key and not re.match(SELF_TEST_KEYS, path)) or path.rsplit("/", 1)[-1] in SECRET_NAMES:
                    secrets.append(f"layer {number}: {path}")
                if re.match(r"var/lib/dpkg/status($|\.d/[^/]+$)", path):
                    for block in text.split("\n\n"):
                        name = re.search(r"^Package: (\S+)", block, re.M)
                        status = re.search(r"^Status: (.*)", block, re.M)
                        gone = status and status.group(1).endswith("not-installed")
                        if name and not gone and BANNED_PACKAGES.match(name.group(1)):
                            packages.add(f"{name.group(1)} (layer {number})")
    for what, found in files.items():
        check(f"no {what} file in any layer", found)
    check("no excluded package in any layer", sorted(packages))
    check("no private key or credential file in any layer", secrets)
    history = run("docker", "history", "--no-trunc", "--format", "{{.CreatedBy}}", image).stdout
    # An "ARG name=default" line is the declaration, not the value the build ran with.
    ran = "\n".join(line for line in history.splitlines() if not line.startswith("ARG "))
    check(
        "history installs no database client",
        sorted(set(re.findall(r"INSTALL_(?:MSSQL|MYSQL)_CLIENT=true", ran))),
    )


def check_user(image):
    config = json.loads(run("docker", "inspect", image).stdout)[0]["Config"]
    uid = inside(image, "id", "-u").stdout.strip()
    check("user is not root", [None if uid.isdigit() and uid != "0" and config.get("User") not in ("", "0", "root") else f"uid {uid}"])
    env = [e.split("=", 1) for e in config.get("Env") or []]
    secret_env = [k for k, v in env if v and re.search(r"(PASSWORD|SECRET|TOKEN|FERNET|PRIVATE_KEY|ACCESS_KEY)", k)]
    check("no secret in the environment", secret_env)


def check_restricted(image):
    # Docker's default seccomp profile is the one RuntimeDefault selects.
    walls = (
        "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
        "--tmpfs", "/tmp", "--tmpfs", "/opt/airflow/logs:mode=1777",
    )
    result = run("docker", "run", "--rm", "--network", "none", *walls, image, "airflow", "version")
    check(
        "starts read-only, no capabilities, RuntimeDefault seccomp",
        [failed(result, "airflow version"), None if "3.4.1" in result.stdout else "no 3.4.1 in the output"],
    )


def pip_versions(image, python):
    result = inside(image, python, "-m", "pip", "list", "--format", "json", "--disable-pip-version-check")
    if result.returncode:
        return {}, failed(result, python)
    return {p["name"].lower().replace("_", "-"): p["version"] for p in json.loads(result.stdout)}, None


def check_airflow(image):
    result = inside(image, "airflow", "version")
    check("airflow version is 3.4.1", [failed(result, "airflow version"), None if result.stdout.strip().endswith("3.4.1") else result.stdout.strip()[-60:]])
    result = inside(image, AIRFLOW_PYTHON, "-c", "import cosmos; print(cosmos.__version__)")
    check("Cosmos 1.16.1 imports", [failed(result, "import cosmos"), None if result.stdout.strip() == "1.16.1" else f"got {result.stdout.strip()!r}"])
    installed, error = pip_versions(image, AIRFLOW_PYTHON)
    wrong = [
        f"{name} {installed.get('apache-airflow-providers-' + name)} != {version}"
        for name, version in PROVIDERS.items()
        if installed.get("apache-airflow-providers-" + name) != version
    ]
    check("providers at the report's versions", [error, *wrong])
    result = inside(image, AIRFLOW_PYTHON, "-c", "import importlib.util as u; print(u.find_spec('dbt'))")
    check("Airflow's Python cannot import dbt", [failed(result, "find_spec"), None if result.stdout.strip() == "None" else result.stdout.strip()])
    pip_check(image, "airflow", AIRFLOW_PYTHON)


def pip_check(image, name, python):
    result = inside(image, python, "-m", "pip", "check", "--disable-pip-version-check")
    check(f"pip check clean: {name}", [failed(result, "pip check")])


def check_dbt_owner(image):
    result = inside(image, AIRFLOW_PYTHON, "-", stdin=DBT_OWNER)
    error = failed(result, "scan")
    check("/opt/dbt is root's and the runtime user cannot write it", [error] if error else json.loads(result.stdout))


def check_dbt(image, minor):
    python, dbt = f"/opt/dbt/{minor}/bin/python", f"/opt/dbt/{minor}/bin/dbt"
    quiet = ("-e", "DBT_SEND_ANONYMOUS_USAGE_STATS=false")
    pip_check(image, minor, python)
    installed, error = pip_versions(image, python)
    wrong = [f"{k} {installed.get(k)} != {v}" for k, v in DBT[minor].items() if installed.get(k) != v]
    check(f"dbt {minor}: versions", [error, *wrong, *outside_dbt_image(minor)])
    result = inside(image, dbt, "--version", extra=quiet)
    output = result.stdout + result.stderr
    check(
        f"dbt {minor}: dbt --version lists trino and starrocks",
        [failed(result, "dbt --version")] + [None if re.search(rf"- {a}:\s+{re.escape(DBT[minor]['dbt-' + a])}\b", output) else f"no {a}" for a in ("trino", "starrocks")],
    )
    both = f"{dbt} --version && {python} -m pip check --disable-pip-version-check"
    result = inside(image, "sh", "-c", both, extra=("--read-only", "--tmpfs", "/tmp", *quiet))
    check(f"dbt {minor}: dbt --version and pip check on a read-only root", [failed(result, "read-only run")])


def outside_dbt_image(minor):
    """The pins above must be ones dbt-image's requirements allow."""
    text = (ROOT / "dbt-image" / f"requirements-{minor}.txt").read_text()
    number = lambda v: tuple(int(x) for x in v.split("."))
    problems = []
    for package, version in DBT[minor].items():
        line = re.search(rf"^{package}([<>=][^\s#]*)", text, re.M)
        if not line:
            problems.append(f"{package} is not in dbt-image")
            continue
        for op, bound in re.findall(r"(>=|==|<)([\d.]+)", line.group(1)):
            a, b = number(version), number(bound)
            if not {">=": a >= b, "==": a == b, "<": a < b}[op]:
                problems.append(f"{package} {version} is outside dbt-image's {line.group(1)}")
    return problems


def check_files(image):
    result = inside(image, AIRFLOW_PYTHON, "-", user="0", stdin=SCAN)
    error = failed(result, "scan")
    found = json.loads(result.stdout) if not error else {"secrets": [], "writable": [], "caches": []}
    check("no private key or credential file", [error, *found["secrets"]])
    check("no pip cache", [error, *found["caches"]])
    check("nothing world-writable outside /tmp and /opt/airflow/{logs,dags}", [error, *found["writable"]])


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    image = sys.argv[1]
    if run("docker", "image", "inspect", image).returncode:
        sys.exit(f"no such image: {image}")

    def results(job):
        function, *args = job
        group.results = []
        function(image, *args)
        return group.results

    jobs = [(check_user,), (check_restricted,), (check_layers,), (check_airflow,), (check_dbt_owner,)]
    jobs += [(check_dbt, minor) for minor in MINORS] + [(check_files,)]
    failures = 0
    with ThreadPoolExecutor(max_workers=4) as pool:
        for lines in pool.map(results, jobs):
            print("\n".join(lines), flush=True)
            failures += sum(line.startswith("FAIL ") for line in lines)
    print(f"{failures} failed")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
