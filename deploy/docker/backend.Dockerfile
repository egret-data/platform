# syntax=docker/dockerfile:1
# Base of the demo-dbt stage: the local `demo` stage, or a published demo image (no Rust build), see deploy/demo/dbt/README.md.
ARG DEMO_BASE=demo

# ---- Stage 1: build the egret binary ----
# BuildKit cache mounts keep the cargo registry + the workspace `target/` warm
# across builds, so a source change recompiles only the changed crates instead of
# the whole ~20-40min workspace (a bare `COPY . . && cargo build` rebuilt
# everything on any file change). cargo-chef doesn't work here — this workspace's
# vendored `third_party/` patch crates + build scripts break its dummy-project
# reconstruction — so we cache the real target dir instead.
FROM rust:bookworm AS builder
WORKDIR /src
COPY . .
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true
# Scope the compiled-target cache per build identity so parallel demo stacks
# (different COMPOSE_PROJECT_NAME) or branches never share `/src/target`. A shared
# target cache let one checkout's build leave another's crates looking up to date,
# so the image shipped a stale binary (#816). The registry and git caches stay
# shared: their contents are immutable per lockfile.
ARG CARGO_TARGET_CACHE=egret-demo
ARG CARGO_BUILD_JOBS
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,id=egret-target-${CARGO_TARGET_CACHE},target=/src/target \
    cargo build --release -p egret-bin --locked \
 && cp target/release/egret /usr/local/bin/egret

# ---- Demo runtime: egret + the Data Apps payload, for `apps.pod.launcher = "subprocess"` ----
# DEMO ONLY. The subprocess launcher runs marimo as the same uid as the server and gives no
# isolation (crates/egret-apps/src/subprocess_pod.rs). Production uses the Kubernetes launcher and
# the separate egret-apps pod image; the default (last) stage below is unchanged.
# Pinned to bookworm (the builder's glibc) by tag and digest. apps-image/Dockerfile uses the floating
# python:3.12-slim and may drift from this.
FROM python:3.12.15-slim-bookworm@sha256:34386ef0cb081344d7ec1c103ba398e6e9f64e9ab3a1509accc92a4e24a07258 AS demo
ARG MARIMO_VERSION=0.25.0
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -r -u 10001 egret
WORKDIR /opt/egret-apps/src
COPY apps-image/requirements.txt apps-image/constraints.txt ./
RUN pip install --no-cache-dir -r requirements.txt -c constraints.txt
COPY apps-image/pyproject.toml ./
COPY apps-image/egret_marimo ./egret_marimo
RUN pip install --no-cache-dir --no-deps . \
 && cd / && rm -rf /opt/egret-apps/src
WORKDIR /opt/egret-apps
COPY apps-image/venv-shim ./venv-shim
COPY apps-image/config ./config
RUN chmod +x venv-shim/bin/python \
 && mkdir -p /var/lib/egret-apps && chown 10001:10001 /var/lib/egret-apps \
 && python -c "import marimo,sys; sys.exit(marimo.__version__ != '${MARIMO_VERSION}')" \
 && cd /tmp && python -I -c "import egret_marimo,sys; sys.exit('site-packages' not in egret_marimo.__file__)"
ENV MARIMO_SKIP_UPDATE_CHECK=1 \
    PYTHONNOUSERSITE=1 \
    EGRET_REAL_PYTHON=/usr/local/bin/python \
    EGRET_MARIMO_VERSION=${MARIMO_VERSION} \
    EGRET_VENV_SHIM=/opt/egret-apps/venv-shim \
    XDG_CONFIG_HOME=/opt/egret-apps/config
COPY --from=builder /usr/local/bin/egret /usr/local/bin/egret
WORKDIR /
USER 10001
EXPOSE 8080
ENTRYPOINT ["egret"]
CMD ["serve"]

# ---- Demo + dbt (DEMO/TEST ONLY, see deploy/demo/dbt/README.md): not the default stage ----
# One self-signed certificate for the git host stub; the dbt image trusts it, so git over https works.
FROM debian:bookworm-slim AS demo-ca
RUN apt-get update && apt-get install -y --no-install-recommends openssl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir /certs \
 && openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=githost-stub" \
      -addext "subjectAltName=DNS:githost-stub,DNS:localhost" \
      -keyout /certs/stub.key -out /certs/stub.crt \
 && chmod 644 /certs/stub.key

# The `demo` image plus git and the dbt session server, run as a subprocess by egret.
FROM ${DEMO_BASE} AS demo-dbt
USER root
RUN apt-get update \
 && apt-get install -y --no-install-recommends git \
 && rm -rf /var/lib/apt/lists/*
COPY dbt-image/requirements-1.10.txt /opt/egret-dbt/requirements.txt
RUN python -m venv /opt/egret-dbt/venv \
 && /opt/egret-dbt/venv/bin/pip install --no-cache-dir -r /opt/egret-dbt/requirements.txt
COPY dbt-image/egret_dbt_server /opt/egret-dbt/egret_dbt_server
COPY dbt-image/packages /opt/egret-dbt/packages
COPY --from=demo-ca /certs/stub.crt /usr/local/share/ca-certificates/githost-stub.crt
RUN update-ca-certificates \
 && mkdir -p /var/lib/egret-dbt /var/lib/egret-dbt-jobs \
 && chown 10001:10001 /var/lib/egret-dbt /var/lib/egret-dbt-jobs
ENV PATH=/opt/egret-dbt/venv/bin:$PATH
# From here on a bare `python` is dbt's. Data App pods name the image's own (docker-compose.demo.yml).
RUN cd /tmp && /usr/local/bin/python -I -c "import egret_marimo"
USER 10001

# TLS in front of the demo Trino (DEMO/TEST ONLY): dbt-trino forces https when it sends a JWT, and the demo Trino is plain http.
FROM nginx:1.27-alpine AS trino-tls
COPY --from=demo-ca /certs /etc/nginx/certs
COPY deploy/demo/dbt/trino-tls.conf /etc/nginx/conf.d/default.conf

# GitHub-compatible git host stub for tests (deploy/demo/githost-stub).
FROM python:3.12.15-slim-bookworm AS githost-stub
RUN apt-get update && apt-get install -y --no-install-recommends git \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -r -u 10001 stub && mkdir /data && chown 10001:10001 /data
COPY deploy/demo/githost-stub/stub.py /stub/stub.py
COPY --from=demo-ca /certs /certs
USER 10001
EXPOSE 8099 8443
CMD ["python", "/stub/stub.py"]

# ---- Stage 2: slim runtime ----
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -r -u 10001 egret
COPY --from=builder /usr/local/bin/egret /usr/local/bin/egret
USER 10001
EXPOSE 8080
ENTRYPOINT ["egret"]
CMD ["serve"]
