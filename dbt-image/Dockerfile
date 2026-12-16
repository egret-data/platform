# egret-dbt: the dbt Studio session image (the same image runs the git sidecar). Python 3.12, one image per dbt minor
# (G7c: DBT_MINOR=1.10/1.11/1.12 selects requirements-${DBT_MINOR}.txt), each with dbt-trino and dbt-starrocks;
# sqlfluff (jinja templater), sqlfmt, git, ssh. Non-root; the pod makes the root FS read-only
# and mounts /workspace (PVC), /tmp and /home/egret/.dbt as writable volumes.
FROM python:3.12-slim
ARG DBT_MINOR=1.10
RUN apt-get update \
 && apt-get install -y --no-install-recommends tini git openssh-client ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && test -x /usr/bin/tini
COPY requirements-${DBT_MINOR}.txt /tmp/requirements.txt
RUN pip install --no-cache-dir -r /tmp/requirements.txt && rm /tmp/requirements.txt \
 && pip freeze > /opt/egret-dbt-freeze.txt
# The session server (stdlib only) and the egret-owned override of
# trino__list_relations_without_caching (P0: the stock macro reads system.metadata, which
# Ranger-compiled profiles do not grant). The server copies it into the project's macro path.
COPY egret_dbt_server /opt/egret-dbt/egret_dbt_server
COPY packages /opt/egret-dbt/packages
RUN useradd --uid 1000 --create-home --home-dir /home/egret egret \
 && useradd --uid 2000 --gid 1000 --no-create-home --home-dir /nonexistent gitd \
 && mkdir -p /workspace /home/egret/.dbt /etc/egret-dbt && chown -R 1000:1000 /home/egret /workspace
# The git sidecar (`python -m egret_dbt_server.gitd`, #1002) runs this same image as uid 2000
# (gid 1000: the working copy is group-shared); only it ever holds the repository credential.
# ssh remotes are verified against /etc/egret-dbt/known_hosts, which the operator mounts
# (EGRET_DBT_KNOWN_HOSTS overrides the path). Without it ssh remotes are refused.
ENV HOME=/home/egret \
    DBT_PROFILES_DIR=/home/egret/.dbt \
    DBT_SEND_ANONYMOUS_USAGE_STATS=false \
    DBT_PARTIAL_PARSE=true \
    PYTHONNOUSERSITE=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    PYTHONPATH=/opt/egret-dbt \
    EGRET_DBT_PORT=8080 \
    EGRET_DBT_WORKSPACE=/workspace
WORKDIR /workspace
USER 1000
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--"]
# EGRET_DBT_TOKEN (per-session bearer) is injected by the launcher; the server refuses to start without it.
CMD ["python", "-m", "egret_dbt_server"]
