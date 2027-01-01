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
REF='{ name: EGRET_DB_PASSWORD_URL, valueFrom: { secretKeyRef: { name: egret-secrets, key: postgres-password-url } } }'
URL='{ name: EGRET_DATABASE__URL, value: "postgres://egret:$(EGRET_DB_PASSWORD_URL)@postgres:5432/egret" }'
for d in "$(doc "$def" Deployment egret)" "$(doc "$def" Job egret-init)"; do
  has "$REF" "$d" || fail "database password must come from egret-secrets"
  has "$URL" "$d" || fail "database url shape"
  [ "$(grep -nF -- "$REF" <<<"$d" | cut -d: -f1)" -lt "$(grep -nF -- "$URL" <<<"$d" | cut -d: -f1)" ] || fail "EGRET_DB_PASSWORD_URL must precede the url"
done
has 'secretKeyRef: { name: egret-secrets, key: postgres-password }' "$(doc "$def" Deployment postgres)" || fail "postgres must read the password from egret-secrets"
[ "$(grep -cF 'pw-Render1' <<<"$def")" = "$(grep -cF 'pw-Render1' <<<"$(doc "$def" Secret egret-secrets)")" ] || fail "the password appears outside egret-secrets"
# a password set by hand may hold URL delimiters: Postgres gets it as it is, the URL an encoded copy
x=$(doc "$(tpl --set 'deps.postgres.password=p/#?%@:41 +x')" Secret egret-secrets)
has 'postgres-password: "p/#?%@:41 +x"' "$x" || fail "postgres must get the password as set: $x"
has 'postgres-password-url: "p%2F%23%3F%25%40%3A41%20%2Bx"' "$x" || fail "password not encoded for the URL: $x"
ext=$(bare "${EXTDB[@]}") || fail "an external database needs no bundled password: $ext"
! has 'postgres-password' "$ext" || fail "bundled password rendered with an external database"
echo "database password OK"

# --- other stores: who may connect ---
r=$(doc "$def" NetworkPolicy egret-rustfs-ingress)
[ -n "$r" ] || fail "no NetworkPolicy for the bundled object store"
has 'podSelector: { matchLabels: { app: rustfs } }' "$r" || fail "object store policy selects the wrong pods"
has '- { key: app, operator: In, values: [egret, egret-init, egret-rustfs-bucket] }' "$r" || fail "object store: backend, init job, bucket job"
has 'matchLabels: { kubernetes.io/metadata.name: egret-engines }' "$r" || fail "object store must admit the engines"
! has 'egret-tasks' "$r" || fail "task namespace admitted although tasks do not run in the cluster"
has 'labels: { app: egret-rustfs-bucket }' "$(doc "$def" Job egret-rustfs-bucket)" || fail "bucket job label"
TASKS=(--set workflow.containerRunner=kubernetes --set workflow.tasks.networkPolicy.podCidr=10.244.0.0/16
  --set workflow.tasks.networkPolicy.serviceCidr=10.96.0.0/12 --set 'workflow.tasks.networkPolicy.apiServerCidrs={172.18.0.2/32}')
has 'matchLabels: { kubernetes.io/metadata.name: egret-tasks }' "$(doc "$(tpl "${TASKS[@]}")" NetworkPolicy egret-rustfs-ingress)" || fail "object store must admit task pods"
x=$(doc "$(tpl --set 'deps.rustfs.networkPolicy.extraFrom[0].podSelector.matchLabels.app=reporting')" NetworkPolicy egret-rustfs-ingress)
has 'app: reporting' "$x" || fail "object store extraFrom missing"
[ -z "$(doc "$def" NetworkPolicy egret-valkey-ingress)" ] || fail "shared store policy rendered without the shared store"
v=$(doc "$(tpl --set sharedStore.enabled=true)" NetworkPolicy egret-valkey-ingress)
has 'podSelector: { matchLabels: { app: valkey } }' "$v" || fail "no NetworkPolicy for the bundled shared store"
has '- { key: app, operator: In, values: [egret] }' "$v" || fail "shared store: backend only"
! has 'namespaceSelector' "$v" || fail "shared store must not admit other namespaces by default"
[ -z "$(doc "$(tpl --set sharedStore.enabled=true --set sharedStore.url=redis://x:6379)" NetworkPolicy egret-valkey-ingress)" ] || fail "shared store policy with an external store"
for k in deps.rustfs.networkPolicy sharedStore.networkPolicy; do
  n=egret-rustfs-ingress; [ $k = sharedStore.networkPolicy ] && n=egret-valkey-ingress
  [ -z "$(doc "$(tpl --set sharedStore.enabled=true --set $k.enabled=false)" NetworkPolicy $n)" ] || fail "$n cannot be switched off"
  [ -n "$(doc "$(tpl --set sharedStore.enabled=true --set $k=null)" NetworkPolicy $n)" ] || fail "$n missing without the values key"
done
echo "other stores network OK"

# --- backend: stop before upgrade ---
! has 'strategy:' "$(doc "$def" Deployment egret)" || fail "the default rollout strategy must not change"
x=$(doc "$(tpl --set backend.stopBeforeUpgrade=true)" Deployment egret)
has 'strategy: { type: Recreate, rollingUpdate: null }' "$x" || fail "stopBeforeUpgrade must recreate the backend"
# `helm upgrade --reuse-values` from an older release has no such key
! has 'strategy:' "$(doc "$(tpl --set backend.stopBeforeUpgrade=null)" Deployment egret)" || fail "strategy without the values key"
echo "backend upgrade strategy OK"

echo "bundled deps render OK"
