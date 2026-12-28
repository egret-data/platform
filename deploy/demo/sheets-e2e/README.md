# Egret Sheets rights fixture (E2E ONLY)

Seed and teardown for the R5 S1 rights e2e (Task E1): one table, three users, a row filter and a mask on
the demo stack. The Playwright half asserts what each user sees in a shared workbook against the
numbers below. Public demo credentials only; never run this against a real deployment.

These fixtures run on the demo stack. For tests with tables, pivots, extracts, rules and comments on a stack of their
own, see `deploy/sheets-e2e`.

## Run

With the demo stack up and seeded (`just demo-up`):

```sh
just demo-sheets-e2e-seed       # ~2 min the first time (engine start + 1M-row load); seconds after that
just demo-sheets-e2e-counts     # re-check what each user sees (direct Trino query as that user)
just demo-sheets-e2e-teardown   # remove everything the seed made
```

Both seed and teardown are idempotent. Teardown removes the rules, grants, table, users and the
engine. The schema `demo_warehouse.sheets_e2e` can stay behind: Lakekeeper keeps dropped tables in a
7-day recycle bin, so the namespace is not empty yet (`just demo-reset` clears it). Re-seeding reuses it.

The seed ends by running the counts check (it waits up to 150 s for the engine's Ranger plugin, which
polls every 30 s) and fails if any number is off.

## What the seed makes

| Object | Value |
|---|---|
| Engine | `sheets-e2e`: Trino 483, one 2 GiB node, impersonation delegation, its own Ranger profile; primary catalog `demo_warehouse`; assigned to workspace `default`, so SQL Lab shows database `sheets-e2e` |
| Table | `demo_warehouse.sheets_e2e.orders`, 1,000,000 rows: `id bigint NOT NULL` (key, unique, 1..1,000,000), `region varchar`, `amount decimal(12,2)`, `customer_email varchar`, `order_date date` |
| Regions | by `id % 10`: 0-2 `east` (300,000), 3-4 `west` (200,000), 5-7 `north`, 8-9 `south` |
| Users | `sheet_east@egret.local`, `sheet_west@egret.local`, `sheet_none@egret.local`, password `Sheets-e2e-1!`, workspace members as `ws_editor`. Log in by **email**: usernames are minted and never reused, so they are `sheet_east` the first time and `sheet_east-2`, `sheet_east-3`, … after each teardown. The seed and counts print the current ones |
| Row filter | rule `sheets-e2e-filter-region`: `region = CASE current_user WHEN '<east username>' THEN 'east' WHEN '<west username>' THEN 'west' ELSE '-' END`; the admin is exempt. A rule left over with other usernames is replaced |
| Mask | rule `sheets-e2e-mask-email-east`: `MASK_SHOW_LAST_4` on `customer_email`; the admin and the west user are exempt, so it applies to the east user |
| Grants | allow read on the table and on `information_schema` for the east and west users; **deny** read on the table for the none user |

## Expected (measured 2026-12-22 on the demo stack, via Trino and via `POST /api/ws/default/queries`)

| User | `SELECT count(*)` | `customer_email` of `id = 1` / `id = 3` |
|---|---|---|
| `admin` (owner) | 1,000,000 | clear |
| `sheet_east@egret.local` | 300,000, all `region = 'east'` | masked: `customer1@example.com` → `XXXXXXXXXXXXXXXXX.com` |
| `sheet_west@egret.local` | 200,000, all `region = 'west'` | clear: `customer3@example.com` |
| `sheet_none@egret.local` | Access Denied (`Cannot select from columns […] in table or view orders`) | — |

## Why it is built this way

- **One row-filter rule, keyed on the user.** Egret refuses a second row-filter rule on the same table
  (`409 rule_overlap`: Ranger cannot order two row filters on one resource), so the two users get
  different filters from one rule.
- **Mask exemptions are listed, not subtracted.** A mask or row-filter rule's exempt set refuses
  `exclude` (Ranger has no exception block there), so the mask names who is exempt.
- **The none user gets a deny.** The demo warehouse already lets every workspace member read all of
  `demo_warehouse`, so having no grant is not enough.
- **`ws_editor`, not a custom role.** It carries `catalog:read` and `query:run` now, and
  `sheet:read/write/export` once the sheets migration (0303) is applied; the role API refuses
  `catalog:read` on a custom role. Until 0303 is applied the seed prints a NOTE.
- **Key column.** `id` is `NOT NULL` and unique. How Sheets reads the declared key (spec S1-7) is not on
  `main` yet. If it ends up needing a catalog key or a dataset key, add that here.
- **Narrow and small.** Five columns on one 2 GiB node (about 300 MB of query memory). Wide tie-breakers ran
  out of memory on the demo Trino during S1.

## S3: pivots and charts (R5 S3 Task E1)

### Contract with the Playwright specs

| Item | Value |
|---|---|
| Users | `s3_east@egret.local`, `s3_west@egret.local`; log in by **email** (usernames are minted: `s3_east`, then `s3_east-2`, … after a teardown) |
| Password | env `SHEETS_S3_PASSWORD`, default `Sheets-s3-e2e-1!` (DEMO ONLY, public); the scripts and the specs must use the same value |
| Ids file | env `SHEETS_S3_FIXTURE`, default `/tmp/egret-sheets-s3-e2e.json`, written by `seed-s3.sh`, removed by `teardown-s3.sh` |
| Workbook | `Sheets S3 e2e: orders pivot`, made by the admin, readable and editable by both users (workspace `ws_editor` carries `sheet:*`): tab `t1` data "Orders" (the table), `t2` pivot "Revenue by region" (Rows region, Columns order_date by month, Values `sum:amount`, tab filter `status = paid`), `t3` bar chart "Revenue chart" on the pivot (region × `sum:amount`) |
| Dashboard | `Sheets S3 e2e: revenue`, one `sheet_chart` card showing `t3` |
| Table | `demo_warehouse.sheets_e2e_s3.s3_orders` (Iceberg) on engine `sheets-e2e-s3`, workspace database `sheets-e2e-s3` |

Ids file:

```json
{ "base_url": "http://egret.localtest.me:8080", "workspace": "default", "database_id": "<uuid>",
  "table": "demo_warehouse.sheets_e2e_s3.s3_orders",
  "workbook_id": "<uuid>", "workbook_name": "Sheets S3 e2e: orders pivot",
  "tabs": { "data": "t1", "pivot": "t2", "chart": "t3" },
  "dashboard_id": "<uuid>", "dashboard_name": "Sheets S3 e2e: revenue", "card_id": "<uuid>",
  "password_env": "SHEETS_S3_PASSWORD",
  "users": [ { "email": "s3_east@egret.local", "username": "s3_east", "regions": ["east", "north"] },
             { "email": "s3_west@egret.local", "username": "s3_west", "regions": ["west", "south", "(blank)"] } ] }
```

`totals-s3.sh` and `seed-more-s3.sh` print one JSON object on stdout (logs on stderr). Totals are
exact decimals **as strings**; a NULL region is keyed `"(blank)"` (the pivot's label); months are `YYYY-MM`:

```json
{ "table": "demo_warehouse.sheets_e2e_s3.s3_orders", "measure": "sum(amount)", "filter": { "status": "paid" },
  "users": {
    "s3_east@egret.local": { "username": "s3_east", "grand_total": "123456.78", "paid_rows": 480,
      "by_region": { "east": "…", "north": "…" },
      "by_month": { "2026-01": "…", "…": "…" },
      "cells": { "east": { "2026-01": "…" }, "north": { "…": "…" } } },
    "s3_west@egret.local": { "…": "same shape; regions (blank), south, west" } } }
```

### Run

```sh
deploy/demo/sheets-e2e/seed-s3.sh             # engine (first time ~1 min), table, users, rule, workbook, dashboard; ends with totals-s3.sh --wait, then --check
deploy/demo/sheets-e2e/totals-s3.sh            # expected totals per user (direct SQL as that user); --check also compares viz/run and the dashboard card
deploy/demo/sheets-e2e/seed-more-s3.sh         # +120 paid rows (every region and month); prints the new totals
deploy/demo/sheets-e2e/check-no-values-s3.sh [saved-totals.json ...]   # no total stored in sheets.* or analytics.dashboard_cards
deploy/demo/sheets-e2e/teardown-s3.sh          # dashboards, workbooks (fixture names or made by an S3 user), rule, grants, table, users, engine
```

All are idempotent. `seed-s3.sh` rebuilds the table when it holds anything but the 1,800 base rows (so it
undoes `seed-more-s3.sh`) and resets the workbook's doc to the seeded one. Spec order: `seed-s3.sh` →
`totals-s3.sh` → UI checks → `seed-more-s3.sh` → Refresh → `check-no-values-s3.sh` → `teardown-s3.sh`.

`seed-s3.sh` fails when `totals-s3.sh --check` finds the API disagreeing with direct SQL. While a known
server bug makes a check fail (for example the t3 chart and its card returning 400 "This chart cannot be
calculated."), `SHEETS_S3_ALLOW_CHECK_FAIL=1` prints the FAIL lines and carries on, keeping the fixture as
the spec defines it.

### Data and rights

- 1,800 rows, ids 1..1800: region by `id % 9` (0-1 east, 2-3 west, 4-5 north, 6-7 south, 8 NULL), status
  by `id % 5` (0-2 paid, 3 pending, 4 refunded), `order_date` over all 12 months of 2026, `amount
  decimal(12,2)`, `customer`. `seed-more-s3.sh` adds ids 1801..1920, all paid.
- One row-filter rule `sheets-e2e-s3-filter-region` keyed on `current_user`: s3_east sees east + north,
  s3_west sees west + south + the NULL-region rows; the admin is exempt. Allow-read grants on the table and
  `information_schema` for both users.
- Its own engine, so the S3 fixture neither needs nor disturbs the S1 one; teardown removes the engine.
  The schema can stay behind (Lakekeeper's 7-day recycle bin), as for S1.

## S3 perf: 10M rows (L1)

`seed-10m-s3.sh` makes its own engine `sheets-perf-s3`, table
`demo_warehouse.sheets_perf_s3.s3_perf_10m` (10M rows generated in the engine) and workbook
"Sheets S3 perf: 10M orders"; it never touches the e2e fixtures. `perf-s3.sh [warm|cold|both] [N]`
drives the API as the admin and writes raw samples and a summary to `/tmp/egret-lead-share/r5-s3`
(the cold mode restarts the perf engine's container before each round). `seed-10m-s3.sh
--teardown` removes all of it. Results: `docs/en/reviews/2026-12-23-r5-sheets-s3-perf.md`.
