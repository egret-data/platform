# Egret Sheets rights fixture (E2E ONLY)

Seed and teardown for the R5 S1 rights e2e (Task E1): one table, three users, a row filter and a mask on
the demo stack. The Playwright half asserts what each user sees in a shared workbook against the
numbers below. Public demo credentials only; never run this against a real deployment.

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
