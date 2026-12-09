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
#      and the BE, then `ALTER SYSTEM ADD BACKEND`. Create the Iceberg catalog the guard protects
#      (`CREATE EXTERNAL CATALOG <name> ...`).
#      The FE enforces Ranger only with `access_control = ranger` in fe.conf: the script below
#      writes it and restarts the FE (without it the FE checks nothing and the deny never bites).
#   2. Start the egret server on :8080 against DATABASE_URL; register the StarRocks engine with the
#      Ranger mechanism so the FE's plugin downloads from it.
#   3. Call RangerCiGuard::protect for catalog `$EGRET_WAP_CATALOG`, schema `<s>__r1` and the run-as
#      `wap_run` (drive a WAP deployment through `granting`, or call the guard from a scratch
#      test); wait until it returns Ok. Only then run the test: it creates `catalog.schema.t`.
#   4. CREATE USER wap_run / wap_other IDENTIFIED BY 'pw' on the FE.
#   5. Run the test below.
set -euo pipefail
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
: "${EGRET_TEST_STARROCKS_URL:=mysql://127.0.0.1:19330}"
export EGRET_TEST_STARROCKS_URL
export EGRET_WAP_CATALOG="${EGRET_WAP_CATALOG:?the Iceberg catalog the guard protected}"
export EGRET_WAP_DENY_SCHEMA="${EGRET_WAP_DENY_SCHEMA:?the __r<n> schema the guard protected}"
export EGRET_WAP_RUN_AS="${EGRET_WAP_RUN_AS:-wap_run}" EGRET_WAP_OTHER="${EGRET_WAP_OTHER:-wap_other}"
# Turn Ranger enforcement on in the FE (idempotent) and restart it; EGRET_WAP_FE is its container.
# The conf file is not at one path across images (`/opt/starrocks/fe/conf/fe.conf` in the stock FE
# image, `/data/deploy/starrocks/fe/conf/fe.conf` in the all-in-one one), so it is looked up inside
# the container; EGRET_WAP_FE_CONF overrides the search.
: "${EGRET_WAP_FE:=egret-wap-fe}"
FE_CONF="${EGRET_WAP_FE_CONF:-}"
if [ -z "$FE_CONF" ]; then
  FE_CONF="$(docker exec "$EGRET_WAP_FE" sh -c 'for f in /opt/starrocks/fe/conf/fe.conf /data/deploy/starrocks/fe/conf/fe.conf; do [ -f "$f" ] && { echo "$f"; exit 0; }; done; find / -path /proc -prune -o -name fe.conf -path "*fe/conf*" -print 2>/dev/null | head -n 1')"
fi
[ -n "$FE_CONF" ] || { echo "no fe.conf found in container $EGRET_WAP_FE; set EGRET_WAP_FE_CONF" >&2; exit 1; }
echo "fe.conf: $FE_CONF"
docker exec "$EGRET_WAP_FE" sh -c "grep -q '^access_control *= *ranger' '$FE_CONF' || echo 'access_control = ranger' >> '$FE_CONF'"
docker restart "$EGRET_WAP_FE" >/dev/null
# `mysql` runs inside the container (the host needs no client); the FE listens on 9030 there.
ready=0
for _ in $(seq 1 60); do
  if docker exec "$EGRET_WAP_FE" mysql -h 127.0.0.1 -P 9030 -u root -e 'select 1' >/dev/null 2>&1; then
    ready=1
    break
  fi
  sleep 2
done
[ "$ready" = 1 ] || { echo "the FE in $EGRET_WAP_FE did not answer on 9030 after the restart" >&2; exit 1; }
cargo test -p egret-engine-mgmt --test wap_deny_starrocks_live -- --ignored --nocapture
