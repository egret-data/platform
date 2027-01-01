#!/usr/bin/env bash
# Render assertions for the bundled Postgres and stores. Needs helm only (no cluster).
set -euo pipefail
cd "$(dirname "$0")/egret"
fail() { echo "FAIL: $*" >&2; exit 1; }
tpl() { helm template egret . -n egret "$@"; }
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

echo "bundled deps render OK"
