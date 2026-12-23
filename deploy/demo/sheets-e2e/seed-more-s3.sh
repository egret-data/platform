#!/usr/bin/env bash
# E2E ONLY. Add the S3 fixture's extra rows (ids 1801..1920, all status 'paid', every region and
# month) for the "Refresh shows new totals" step, then print the new expected totals (the same
# JSON as totals-s3.sh). Idempotent: inserts only while the table holds just the base rows.
# seed-s3.sh rebuilds the base table again. Usage: deploy/demo/sheets-e2e/seed-more-s3.sh
. "$(dirname "$0")/lib-s3.sh"

ADMIN=$(admin_username)
load_delegator_password
have=$(trino_as "$ADMIN" "SELECT CAST(count(*) AS varchar) || '/' || CAST(coalesce(max(id), 0) AS varchar) FROM $S3_FQ" | tr -d '"') \
  || die "no $S3_FQ: run seed-s3.sh"
TOTAL=$((S3_BASE_ROWS + S3_MORE_ROWS))
case "$have" in
  "$S3_BASE_ROWS/$S3_BASE_ROWS")
    trino_as "$ADMIN" "INSERT INTO $S3_FQ
      SELECT id,
             CASE id % 9 WHEN 0 THEN 'east' WHEN 1 THEN 'east' WHEN 2 THEN 'west' WHEN 3 THEN 'west'
                         WHEN 4 THEN 'north' WHEN 5 THEN 'north' WHEN 6 THEN 'south' WHEN 7 THEN 'south' END,
             date_add('day', CAST((id * 7) % 365 AS integer), DATE '2026-01-01'),
             'paid',
             CAST((id * 53) % 40000 AS decimal(12,2)) / 100 + DECIMAL '100.10',
             'customer' || CAST(id % 97 AS varchar)
      FROM UNNEST(sequence($((S3_BASE_ROWS + 1)), $TOTAL)) AS t(id)" >/dev/null
    log "added $S3_MORE_ROWS rows to $S3_FQ" ;;
  "$TOTAL/$TOTAL") log "$S3_FQ already holds the extra rows" ;;
  *) die "$S3_FQ holds $have (count/max id): run seed-s3.sh first" ;;
esac
"$S3_DIR/totals-s3.sh"
