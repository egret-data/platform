# egret-dbt: the dbt Studio session image (P0 spike). Python 3.12, dbt-core 1.10.x + dbt-trino,
# sqlfluff (+dbt templater), sqlfmt, git, ssh. Non-root; the pod makes the root FS read-only
# and mounts /workspace (PVC), /tmp and /home/egret/.dbt as writable volumes.
FROM python:3.12-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends tini git openssh-client ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && test -x /usr/bin/tini
COPY requirements.txt /tmp/requirements.txt
RUN pip install --no-cache-dir -r /tmp/requirements.txt && rm /tmp/requirements.txt \
 && pip freeze > /opt/egret-dbt-freeze.txt
RUN useradd --uid 1000 --create-home --home-dir /home/egret egret \
 && mkdir -p /workspace /home/egret/.dbt && chown -R 1000:1000 /home/egret /workspace
ENV HOME=/home/egret \
    DBT_PROFILES_DIR=/home/egret/.dbt \
    DBT_SEND_ANONYMOUS_USAGE_STATS=false \
    DBT_PARTIAL_PARSE=true \
    PYTHONNOUSERSITE=1
WORKDIR /workspace
USER 1000
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["sleep", "infinity"]
