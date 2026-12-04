# egret-dbt: the dbt Studio session image. Python 3.12, dbt-core 1.10.x + dbt-trino 1.10.x,
# sqlfluff (jinja templater), sqlfmt, git, ssh. Non-root; the pod makes the root FS read-only
# and mounts /workspace (PVC), /tmp and /home/egret/.dbt as writable volumes.
FROM python:3.12-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends tini git openssh-client ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && test -x /usr/bin/tini
COPY requirements.txt /tmp/requirements.txt
RUN pip install --no-cache-dir -r /tmp/requirements.txt && rm /tmp/requirements.txt \
 && pip freeze > /opt/egret-dbt-freeze.txt
# The session server (stdlib only) and the egret-owned dbt package that overrides
# trino__list_relations_without_caching (P0: the stock macro reads system.metadata, which
# Ranger-compiled profiles do not grant).
COPY egret_dbt_server /opt/egret-dbt/egret_dbt_server
COPY packages /opt/egret-dbt/packages
RUN useradd --uid 1000 --create-home --home-dir /home/egret egret \
 && mkdir -p /workspace /home/egret/.dbt /etc/egret-dbt && chown -R 1000:1000 /home/egret /workspace
# Lint defaults (dialect trino). sqlfluff reads ~/.sqlfluff below any .sqlfluff in the project.
COPY --chown=1000:1000 sqlfluff.default /home/egret/.sqlfluff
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
