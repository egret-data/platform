#!/usr/bin/env bash
# Render assertions for the bundled Postgres and stores. Needs helm only (no cluster).
set -euo pipefail
cd "$(dirname "$0")/egret"
fail() { echo "FAIL: $*" >&2; exit 1; }
# the bundled database needs a password under `helm template` (nothing to look up)
tpl() { helm template egret . -n egret --set deps.postgres.password=pw-Render1 "$@"; }
bare() { helm template egret . -n egret "$@" 2>&1; }
has() { grep -qF -- "$1" <<<"$2"; }
# one rendered document by kind and name (first match)
doc() { awk -v k="$2" -v n="$3" 'BEGIN{RS="\n---\n"} $0 ~ "(^|\n)kind: " k "\n" && $0 ~ "(\n  name: |metadata: \\{ name: )" n "([,\n ]|$)" {print; exit}' <<<"$1"; }
EXTDB=(--set postgresql.enabled=false --set externalDatabase.host=pg.example.com --set externalDatabase.existingSecret=pgsec)
PEER='deps.postgres.networkPolicy.extraFrom[0].podSelector.matchLabels.app=reporting'

# --- database: who may connect ---
def=$(tpl)
p=$(doc "$def" NetworkPolicy egret-postgres-ingress)
[ -n "$p" ] || fail "no NetworkPolicy for the bundled database"
has 'podSelector: { matchLabels: { app: postgres } }' "$p" || fail "database policy selects the wrong pods"
has 'policyTypes: [Ingress]' "$p" || fail "database policy must restrict ingress only"
has '- { key: app, operator: In, values: [egret, egret-init] }' "$p" || fail "database policy must admit the backend and the init job"
has '- { protocol: TCP, port: 5432 }' "$p" || fail "database policy port"
! has 'namespaceSelector' "$p" || fail "database policy must not admit other namespaces by default"
# the labels the policy names are the ones the pods carry
has 'labels: { app: egret }' "$(doc "$def" Deployment egret)" || has 'app: egret' "$(doc "$def" Deployment egret)" || fail "backend label"
has 'labels: { app: egret-init }' "$(doc "$def" Job egret-init)" || fail "init job label"
x=$(doc "$(tpl --set "$PEER")" NetworkPolicy egret-postgres-ingress)
has 'app: reporting' "$x" || fail "extraFrom peer missing"
[ -z "$(doc "$(tpl --set deps.postgres.networkPolicy.enabled=false)" NetworkPolicy egret-postgres-ingress)" ] || fail "database policy cannot be switched off"
# `helm upgrade --reuse-values` from an older release has no such key: the default applies
[ -n "$(doc "$(tpl --set deps.postgres.networkPolicy=null)" NetworkPolicy egret-postgres-ingress)" ] || fail "database policy missing without the values key"
[ -z "$(doc "$(tpl "${EXTDB[@]}")" NetworkPolicy egret-postgres-ingress)" ] || fail "database policy rendered with an external database"
echo "database network OK"

# --- database: the password ---
if out=$(bare); then fail "helm template without a password must be refused"; fi
has 'set deps.postgres.password' "$out" || fail "the refusal must name the value to set: $out"
has "uses 'egret'" "$out" || fail "the refusal must say what an existing installation uses"
has 'postgres-password: "pw-Render1"' "$(doc "$def" Secret egret-secrets)" || fail "password not in egret-secrets"
REF='{ name: EGRET_DB_PASSWORD, valueFrom: { secretKeyRef: { name: egret-secrets, key: postgres-password } } }'
URL='{ name: EGRET_DATABASE__URL, value: "postgres://egret:$(EGRET_DB_PASSWORD)@postgres:5432/egret" }'
for d in "$(doc "$def" Deployment egret)" "$(doc "$def" Job egret-init)"; do
  has "$REF" "$d" || fail "database password must come from egret-secrets"
  has "$URL" "$d" || fail "database url shape"
  [ "$(grep -nF -- "$REF" <<<"$d" | cut -d: -f1)" -lt "$(grep -nF -- "$URL" <<<"$d" | cut -d: -f1)" ] || fail "EGRET_DB_PASSWORD must precede the url"
done
has 'secretKeyRef: { name: egret-secrets, key: postgres-password }' "$(doc "$def" Deployment postgres)" || fail "postgres must read the password from egret-secrets"
[ "$(grep -cF 'pw-Render1' <<<"$def")" = 1 ] || fail "the password appears outside egret-secrets"
ext=$(bare "${EXTDB[@]}") || fail "an external database needs no bundled password: $ext"
! has 'postgres-password' "$ext" || fail "bundled password rendered with an external database"
echo "database password OK"

echo "bundled deps render OK"
