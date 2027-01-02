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

## Egret's package

The image carries Egret's package in `/opt/egret`: the auth manager, the cluster policy, the block on
`executor_config` and the re-reading of a renewed log credential (`AWS_SHARED_CREDENTIALS_FILE`;
`tests/test_log_credential.py IMAGE` checks it against the bundled store, and fails if the image gets
aiobotocore, which the re-reading does not cover). **No Airflow process starts without its configuration**, task pods and the migration job included:

| Variable | Value |
|---|---|
| `EGRET_AIRFLOW_INSTANCE_ID` | the instance's UUID, the audience of Egret's tokens |
| `EGRET_AIRFLOW_WORKSPACE_ID` | the UUID of the Egret workspace |
| `EGRET_AIRFLOW_PUBLIC_KEYS` | path of a mounted JWKS file with Egret's public P-256 keys, each with its own `kid` |
| `EGRET_AIRFLOW_INTERRUPT_GUARD` | `on` stops dbt when a Cosmos task is cut short; `off` if unset |

The image sets `PYTHONPATH=/opt/egret` and `AIRFLOW__CORE__AUTH_MANAGER`; a pod must not override them.

- **API.** Only `/api/v2` and the Execution API are served: no web UI, no sign-in, no token route, no documentation
  pages. Health and version answer without a token. Everything else under `/api/v2` needs a bearer token.
- **Token.** ES256 with a `kid`; claims `iss` (`egret`), `aud`, `workspace`, `sub`, `op` (`read` or `operate`),
  `jti`, `iat`, `nbf`, `exp`; at most 120 s, 30 s of clock skew, at most 4096 characters. `read_extra` may list
  `xcom`, `rendered`, `source`, `logs`, which a token does not see otherwise.
- **Writes** of an `operate` token: trigger, clear, pause. Clearing (a run or tasks, dry run or not) also needs
  `rendered` in `read_extra`, because the answer carries task instances with their rendered fields. Marking a state
  and backfill are refused (`ROLE_TABLE` in `egret_airflow/auth_manager.py`). Connections, variables and
  configuration are refused to all.
- **Keys** are read at start: rotating them needs a restart of the API servers.
- **`executor_config`** is not supported: a Dag that sets it does not load, and the stored value is never read.
  The executor must be `KubernetesExecutor`. Dag authors: do not pass it through `expand_kwargs` either; such a Dag
  loads, and the task fails when it runs.

The block replaces two methods of Airflow's classes at start-up. `tests/test_package.py IMAGE` checks all of the above
against a running instance (Docker Compose, about two minutes); run it after every Airflow upgrade.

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
