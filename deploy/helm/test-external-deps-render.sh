#!/usr/bin/env bash
# Render assertions for external Postgres/S3 (KI-150). Needs helm only (no cluster, no ruby).
set -euo pipefail
cd "$(dirname "$0")/egret"
fail() { echo "FAIL: $*" >&2; exit 1; }
DB=(--set postgresql.enabled=false --set externalDatabase.host=pg.example.com --set externalDatabase.existingSecret=pgsec)
S3=(--set rustfs.enabled=false --set externalS3.endpoint=https://s3.example.com --set externalS3.bucket=wh
    --set externalS3.existingSecret=s3sec)
tpl() { helm template egret . -n egret --set deps.postgres.password=egret "$@"; }
has() { grep -q -- "$1" <<<"$2"; }
# one rendered document by kind and name (first match)
doc() { awk -v k="$2" -v n="$3" 'BEGIN{RS="\n---\n"} $0 ~ "(^|\n)kind: " k "\n" && $0 ~ "(\n  name: |metadata: \\{ name: )" n "([,\n ]|$)" {print; exit}' <<<"$1"; }
backend() { doc "$1" Deployment egret; }
initjob() { doc "$1" Job egret-init; }
# line number of the first env entry named $2 in $1
envline() { grep -n -- "{ name: $2," <<<"$1" | head -1 | cut -d: -f1; }
cm() { awk '/^kind: ConfigMap/{p=1} p&&/^---/{exit} p' <<<"$1"; }  # first ConfigMap (egret-env)

# 1. default render: bundled, exactly as before. The three generated secrets differ per render, so mask them.
mask() { grep -v 'master-key:\|secret-key:\|catalog-auth-token:'; }
def=$(tpl)
has 'name: postgres$' "$def" || fail "default lacks bundled postgres"
has 'name: rustfs$' "$def" || fail "default lacks bundled rustfs"
has 'name: egret-rustfs-bucket' "$def" || fail "default lacks bucket job"
has 'postgres://egret:$(EGRET_DB_PASSWORD_URL)@postgres:5432/egret' "$def" || fail "default db url"
has 'EGRET_STORAGE__ENDPOINT: "http://rustfs:9000"' "$def" || fail "default s3 endpoint"
has 'storage-access-key: "egret"' "$def" || fail "default storage creds"
! has 'sslmode=' "$def" || fail "default renders external db env"
# default == explicit bundled switches
diff <(mask <<<"$def") <(mask <<<"$(tpl --set postgresql.enabled=true --set rustfs.enabled=true)") >/dev/null || fail "explicit bundled differs from default"
echo "default OK"

# 2. external DB only
out=$(tpl "${DB[@]}")
! has 'name: postgres$' "$out" || fail "bundled postgres rendered with external db"
! grep -q 'claimName: postgres-data' <<<"$out" || fail "postgres PVC rendered"
has 'name: rustfs$' "$out" || fail "rustfs missing in db-only"
has 'secretKeyRef: { name: "pgsec", key: "password" }' "$out" || fail "db password not a secretKeyRef"
has 'pg.example.com:5432/egret?sslmode=require' "$out" || fail "db url"
# the backend and the init Job both get the full DB env, password before URL (k8s expands $(VAR) only for earlier entries)
URL='value: "postgres://egret:$(EGRET_DB_PASSWORD)@pg.example.com:5432/egret?sslmode=require" }'
for d in "$(backend "$out")" "$(initjob "$out")"; do
  [ -n "$d" ] || fail "backend or init-job document not found"
  [ "$(grep -c -- '{ name: EGRET_DB_PASSWORD,' <<<"$d")" = 1 ] || fail "EGRET_DB_PASSWORD not exactly once per document"
  has "{ name: EGRET_DATABASE__URL, $URL" "$d" || fail "db url shape (password must be \$(EGRET_DB_PASSWORD))"
  p=$(envline "$d" EGRET_DB_PASSWORD); u=$(envline "$d" EGRET_DATABASE__URL)
  [ -n "$p" ] && [ -n "$u" ] && [ "$p" -lt "$u" ] || fail "EGRET_DB_PASSWORD must precede EGRET_DATABASE__URL"
done
! has 'postgres://[^"]*:[^$"][^"]*@' "$out" || fail "a literal password in a db url"
# custom secret key name is honoured
ck=$(tpl "${DB[@]}" --set externalDatabase.existingSecretPasswordKey=pw)
has 'secretKeyRef: { name: "pgsec", key: "pw" }' "$(initjob "$ck")" || fail "custom password key (init-job)"
has 'secretKeyRef: { name: "pgsec", key: "pw" }' "$(backend "$ck")" || fail "custom password key (backend)"
# user and database are URL-escaped
esc=$(tpl "${DB[@]}" --set 'externalDatabase.user=a@b:c' --set 'externalDatabase.database=my db/x')
has 'postgres://a%40b%3Ac:$(EGRET_DB_PASSWORD)@pg.example.com:5432/my%20db%2Fx?sslmode=require' "$(initjob "$esc")" || fail "user/database not url-escaped"
! has 'EGRET_DATABASE__URL: "postgres' "$(cm "$out")" || fail "db url in ConfigMap"
echo "external db OK"

# 3. external S3 only
out=$(tpl "${S3[@]}")
! has 'name: rustfs$' "$out" || fail "bundled rustfs rendered"
! grep -q 'claimName: rustfs-data' <<<"$out" || fail "rustfs PVC rendered"
! has 'egret-rustfs-bucket' "$out" || fail "bucket job rendered"
has 'name: postgres$' "$out" || fail "postgres missing in s3-only"
has 'EGRET_STORAGE__ENDPOINT: "https://s3.example.com"' "$out" || fail "s3 endpoint"
has 'EGRET_CATALOG__WAREHOUSE: "s3://wh"' "$out" || fail "warehouse"
for d in "$(backend "$out")" "$(initjob "$out")"; do
  [ -n "$d" ] || fail "backend or init-job document not found"
  has '{ name: EGRET_STORAGE__ACCESS_KEY, valueFrom: { secretKeyRef: { name: "s3sec", key: "access-key" } } }' "$d" || fail "s3 access key ref"
  has '{ name: EGRET_STORAGE__SECRET_KEY, valueFrom: { secretKeyRef: { name: "s3sec", key: "secret-key" } } }' "$d" || fail "s3 secret key must use secretKeyKey"
done
! has 'storage-access-key' "$out" || fail "bundled storage creds still in egret-secrets"
echo "external s3 OK"

# 4. both, plus the URL-from-secret mode and the NetworkPolicy exception
out=$(tpl "${DB[@]}" "${S3[@]}")
! has 'name: postgres$\|name: rustfs$\|egret-rustfs-bucket' "$out" || fail "bundled resource rendered in both-external"
url=$(tpl "${S3[@]}" --set postgresql.enabled=false --set externalDatabase.existingSecret=pgsec --set externalDatabase.existingSecretUrlKey=url)
has 'EGRET_DATABASE__URL, valueFrom: { secretKeyRef: { name: "pgsec", key: "url" } }' "$url" || fail "url mode"
np=$(tpl "${DB[@]}" "${S3[@]}" --set workflow.containerRunner=kubernetes --set workflow.tasks.networkPolicy.podCidr=10.244.0.0/16 \
  --set workflow.tasks.networkPolicy.serviceCidr=10.96.0.0/12 --set 'workflow.tasks.networkPolicy.apiServerCidrs={172.18.0.2/32}' \
  --set 'externalDatabase.networkPolicy.cidrs={203.0.113.7/32}')
has '203.0.113.7/32' "$np" || fail "external db CIDR not excepted for task pods"
echo "both OK"

# 5. missing required values fail with a clear message
chk() { local want=$1; shift; local o; o=$(tpl "$@" 2>&1 || true); has "$want" "$o" || fail "expected '$want' for: $*"; }
chk 'externalDatabase.existingSecret' --set postgresql.enabled=false --set externalDatabase.host=h
chk 'externalDatabase.host' --set postgresql.enabled=false --set externalDatabase.existingSecret=s
chk 'existingSecretPasswordKey' --set postgresql.enabled=false --set externalDatabase.host=h --set externalDatabase.existingSecret=s --set externalDatabase.existingSecretPasswordKey=
chk 'externalS3.endpoint' --set rustfs.enabled=false
chk 'externalS3.bucket' --set rustfs.enabled=false --set externalS3.endpoint=e
chk 'externalS3.existingSecret' --set rustfs.enabled=false --set externalS3.endpoint=e --set externalS3.bucket=b
chk 'externalS3.accessKeyKey' --set rustfs.enabled=false --set externalS3.endpoint=e --set externalS3.bucket=b --set externalS3.existingSecret=s --set externalS3.accessKeyKey=
chk 'external database' --set deps.enabled=false   # the old README path no longer renders a dangling config
echo "validation OK"

# 6. no credential value in any ConfigMap or in egret-secrets when external
full=$(tpl "${DB[@]}" "${S3[@]}")
sec=$(doc "$full" Secret egret-secrets)
[ -n "$sec" ] || fail "egret-secrets document not found"
! has 'egretsecret' "$(cm "$full")" || fail "secret in ConfigMap"
! has 'egretsecret' "$sec" || fail "bundled root password in egret-secrets"
! has 'storage-' "$sec" || fail "storage creds in egret-secrets"
echo "no-secret-in-configmap OK"

# 7. the format of workbooks: the server's default unless a value names one, also with values from before the key was there
! has 'EGRET_SHEETS__DOC_SCHEMA' "$def" || fail "default names a workbook format"
has 'EGRET_SHEETS__DOC_SCHEMA: "1"' "$(tpl --set sheets.docSchema=1)" || fail "sheets.docSchema is not passed on"
! has 'EGRET_SHEETS__DOC_SCHEMA' "$(tpl --set sheets=null)" || fail "values without sheets"
echo "sheets format OK"

helm lint . >/dev/null; helm lint . "${DB[@]}" "${S3[@]}" >/dev/null
echo "external deps render OK"
