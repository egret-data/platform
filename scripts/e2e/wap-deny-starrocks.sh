#!/usr/bin/env bash
# Reproduce the §17.3 deny test for write-audit-publish release schemas on a real StarRocks.
#
# NOT run in CI. Needs: docker, a Postgres test DB, the egret server (serves the Ranger policy
# the FE polls at :8080/ranger), `ghcr.io/egret-data/egret-starrocks-fe:4.1.7-egret.4` and
# `starrocks/be-ubuntu:4.1.7`.
#
# Steps (each is one command; the run-as user is `wap_run`, the other user `wap_other`):
#   1. docker network create egret-wap; start the fork FE (query 9030, ranger-starrocks-security.xml
#      pointing at http://host.docker.internal:8080/ranger, service name = the engine's authz service)
#      and the BE, then `ALTER SYSTEM ADD BACKEND`.
#   2. Start the egret server on :8080 against DATABASE_URL; register the StarRocks engine with the
#      Ranger mechanism so the FE's plugin downloads from it.
#   3. Call RangerCiGuard::protect for schema `<s>__r1` and the run-as `wap_run` (drive a WAP
#      deployment through `granting`, or call the guard from a scratch test); wait until it returns.
#   4. CREATE USER wap_run / wap_other IDENTIFIED BY 'pw' on the FE.
#   5. Run the test below.
set -euo pipefail
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
: "${EGRET_TEST_STARROCKS_URL:=mysql://127.0.0.1:19330}"
export EGRET_TEST_STARROCKS_URL
export EGRET_WAP_DENY_SCHEMA="${EGRET_WAP_DENY_SCHEMA:?the __r<n> schema the guard protected}"
export EGRET_WAP_RUN_AS="${EGRET_WAP_RUN_AS:-wap_run}" EGRET_WAP_OTHER="${EGRET_WAP_OTHER:-wap_other}"
cargo test -p egret-engine-mgmt --test wap_deny_starrocks_live -- --ignored --nocapture
