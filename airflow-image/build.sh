#!/usr/bin/env bash
# Builds egret-airflow on this machine. The image is not published (see README.md).
#   airflow-image/build.sh [IMAGE]          default: egret-airflow:3.4.1
# BUILD_MEMORY=6g limits the memory of the build steps (needs a buildx with --resource).
set -euo pipefail

image=${1:-egret-airflow:3.4.1}
base=egret-airflow-base:3.4.1
here=$(cd "$(dirname "$0")" && pwd)

# Airflow's Dockerfile at tag 3.4.1 and its constraints at tag constraints-3.4.1: by commit, checked by hash.
airflow_commit=d598b0dce41b5718769a4162c76da183246ab84b
dockerfile_sha256=57d2c020bbe7acc9992d3b9add2f6dc2e5507ff20076f423c6e59dca9b21d7e0
constraints_commit=0db7415e05dd06d5a91a177f7f9c8b0fdebd6040
constraints_sha256=dbd0a9fe315eab527fe1bca014421bb03e046dc4e8b007e45ed067565f1a3c8e
# The hardened Python image that the official 3.4.1-python3.12 image was built from.
python_image=ghcr.io/apache/airflow/base/python:3.12.16-debian13-dev@sha256:696f343916948987f54df49ca17540090e455018d0f66a7d7f0d3fbcfeccf6c7

# Airflow's Dockerfile names its build frontend by tag; this pins it, to the same one as our Dockerfile.
frontend=docker/dockerfile:1.4@sha256:9ba7531bd80fb0a858632727cf7a112fbfd19b17e94c4e84ced81e24ef1a0dbc

# Airflow's default list without freetds-bin and tdsodbc (FreeTDS).
runtime_apt_deps="libffi8 libldap2 libssl3t64 netcat-openbsd apt-transport-https apt-utils curl dumb-init \
git gnupg iputils-ping krb5-user ldap-utils libev4 libgeos-dev libsasl2-2 libsasl2-modules libxmlsec1 \
libxmlsec1-openssl locales openssh-client rsync sasl2-bin sqlite3 sudo unixodbc wget"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/base/docker-context-files"

fetch() { # url sha256 file
    curl -fsSL --retry 3 "$1" -o "$3" || { echo "egret-airflow: cannot fetch $1" >&2; exit 1; }
    echo "$2  $3" | sha256sum --check --quiet || { echo "egret-airflow: wrong hash for $1" >&2; exit 1; }
}
raw=https://raw.githubusercontent.com/apache/airflow
fetch "$raw/$airflow_commit/Dockerfile" "$dockerfile_sha256" "$work/base/Dockerfile"
fetch "$raw/$constraints_commit/constraints-3.12.txt" "$constraints_sha256" \
    "$work/base/docker-context-files/constraints.txt"

# Docker CLI and uv have no switch upstream. The patch must apply exactly, or the build stops.
patch --directory="$work/base" --strip=1 --fuzz=0 --no-backup-if-mismatch <"$here/upstream.patch"

limit=()
[ -n "${BUILD_MEMORY:-}" ] && limit=(--resource "memory=$BUILD_MEMORY")

docker buildx build --load "${limit[@]}" --tag "$base" \
    --build-arg BUILDKIT_SYNTAX="$frontend" \
    --build-arg BASE_IMAGE="$python_image" \
    --build-arg AIRFLOW_VERSION=3.4.1 \
    --build-arg AIRFLOW_PYTHON_VERSION=3.12.16 \
    --build-arg AIRFLOW_EXTRAS= \
    --build-arg INSTALL_MSSQL_CLIENT=false \
    --build-arg INSTALL_MYSQL_CLIENT=false \
    --build-arg RUNTIME_APT_DEPS="$runtime_apt_deps" \
    --build-arg DOCKER_CONTEXT_FILES=docker-context-files \
    --build-arg AIRFLOW_CONSTRAINTS_LOCATION=/docker-context-files/constraints.txt \
    --build-arg COMMIT_SHA="$airflow_commit" \
    "$work/base"

docker buildx build --load "${limit[@]}" --tag "$image" \
    --build-arg BASE_IMAGE="$base" \
    --build-context constraints="$work/base/docker-context-files" \
    "$here"

echo "egret-airflow: built $image"
