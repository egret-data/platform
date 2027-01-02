# syntax=docker/dockerfile:1.4@sha256:9ba7531bd80fb0a858632727cf7a112fbfd19b17e94c4e84ced81e24ef1a0dbc
# egret-airflow: one image for every component of a managed Airflow instance. Build it with ./build.sh,
# which first builds the base from Airflow's own Dockerfile. NOT published: see README.md.
ARG BASE_IMAGE=egret-airflow-base:3.4.1
FROM ${BASE_IMAGE}

# One environment per dbt minor. Airflow's own Python cannot import dbt.
# /tmp is a tmpfs while pip runs: the sub-build of a source package writes a cache despite --no-cache-dir.
USER root
# /var/tmp is world-writable in the base image; only /tmp and Airflow's logs and DAGs may be.
RUN chmod 0755 /var/tmp
USER 50000

RUN --mount=type=tmpfs,target=/tmp \
    --mount=type=bind,source=requirements-airflow.txt,target=/mnt/requirements.txt \
    --mount=type=bind,from=constraints,source=constraints.txt,target=/mnt/constraints.txt \
    pip install --no-cache-dir -r /mnt/requirements.txt --constraint /mnt/constraints.txt \
    || { echo "egret-airflow: pip could not install Airflow's packages (is PyPI reachable?)" >&2; exit 1; }

# The dbt environments are installed as root, so the runtime user can run them and not change them.
USER root
RUN --mount=type=tmpfs,target=/tmp \
    --mount=type=bind,source=requirements-dbt-1.10.txt,target=/mnt/requirements.txt \
    python -m venv /opt/dbt/1.10 && /opt/dbt/1.10/bin/pip install --no-cache-dir -r /mnt/requirements.txt \
    || { echo "egret-airflow: pip could not install dbt 1.10 (is PyPI reachable?)" >&2; exit 1; }
RUN --mount=type=tmpfs,target=/tmp \
    --mount=type=bind,source=requirements-dbt-1.11.txt,target=/mnt/requirements.txt \
    python -m venv /opt/dbt/1.11 && /opt/dbt/1.11/bin/pip install --no-cache-dir -r /mnt/requirements.txt \
    || { echo "egret-airflow: pip could not install dbt 1.11 (is PyPI reachable?)" >&2; exit 1; }
RUN --mount=type=tmpfs,target=/tmp \
    --mount=type=bind,source=requirements-dbt-1.12.txt,target=/mnt/requirements.txt \
    python -m venv /opt/dbt/1.12 && /opt/dbt/1.12/bin/pip install --no-cache-dir -r /mnt/requirements.txt \
    || { echo "egret-airflow: pip could not install dbt 1.12 (is PyPI reachable?)" >&2; exit 1; }
USER 50000

# Egret's package, root's and read only. PYTHONPATH puts its airflow_local_settings in front of any other.
COPY --chown=0:0 --chmod=0755 airflow_local_settings.py /opt/egret/
COPY --chown=0:0 --chmod=0755 egret_airflow /opt/egret/egret_airflow
ENV PYTHONPATH=/opt/egret \
    AIRFLOW__CORE__AUTH_MANAGER=egret_airflow.auth_manager.EgretAuthManager
