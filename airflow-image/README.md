# egret-airflow

The image every component of a managed Airflow instance runs: Airflow 3.4.1, Astronomer Cosmos 1.16.1, the
providers Egret uses and one dbt environment per minor (1.10, 1.11, 1.12) under `/opt/dbt/`. `/opt/dbt` belongs to
root: the runtime user runs dbt from it and cannot change it.

## Not published

Egret does not publish this image; an operator builds it. It contains `mysql-connector-python` (GPL-2.0 with the
Universal FOSS Exception), which `dbt-starrocks` needs at run time, and whether Egret may distribute it has not
been decided. It also carries GPL system packages, whose source duty falls on whoever distributes the image.
`accepted-packages.csv` marks the first one. Nothing here is a legal opinion.

The official `apache/airflow` images are not used as a base: they contain Microsoft's ODBC Driver, whose licence
does not allow redistributing it.

## Build

Needs Docker with BuildKit (buildx), `curl`, `patch` and access to GitHub, ghcr.io, the Debian and dhi.io package
repositories and PyPI. About 12 minutes from nothing; 2.7 GB on disk, 584 MB compressed (amd64).

```sh
airflow-image/build.sh registry.example.com/egret-airflow:3.4.1
airflow-image/tests/test_image.py registry.example.com/egret-airflow:3.4.1
```

Push it to your own registry and give that name to the chart. Keep an image in use pullable. `BUILD_MEMORY=6g`
limits the memory of the build (buildx 0.39 or later).

Only amd64 has been built and checked. The Python base image also has an arm64 variant; the build for it is not
verified.

## How the base is built

`build.sh` fetches Airflow's own `Dockerfile` of 3.4.1 and `constraints-3.12.txt` by commit, checks both hashes
and builds from the hardened Python image the official image uses, by digest. The build frontend is pinned by digest
too. What is left out:

| Left out | How |
|---|---|
| Microsoft ODBC driver | `INSTALL_MSSQL_CLIENT=false` |
| MariaDB and MySQL clients | `INSTALL_MYSQL_CLIENT=false` |
| FreeTDS | `RUNTIME_APT_DEPS`: Airflow's list without `freetds-bin` and `tdsodbc` |
| Docker CLI | **`upstream.patch`**: Airflow's Dockerfile always installs it |
| `uv` | **`upstream.patch`**: uninstalled in the build stage, before it is copied into the final image |

`upstream.patch` changes Airflow's recipe in those two places and nowhere else. It must apply exactly, or the build
stops.

Debian packages come from live repositories, so two builds can differ in patch versions. Python packages of the
dbt environments are all pinned; Airflow's follow its constraints file.

## Packages and licences

```sh
airflow-image/licences.py IMAGE --out licences.csv   # what is in it, with the licence each package declares
airflow-image/licences.py IMAGE --check              # fails on a new package or a changed declared licence
airflow-image/licences.py IMAGE --accept             # after reading the new licences
```

## Changing it

Pins are in `requirements-*.txt`; the dbt adapters must stay within `dbt-image/requirements-*.txt`. A new Airflow
version means new commits and hashes in `build.sh`, and a patch that still applies. `tests/test_image.py` states
what the image must and must not contain.
