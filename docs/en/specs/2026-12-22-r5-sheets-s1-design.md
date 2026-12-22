# R5 Egret Sheets — S1: workbooks, data tabs, sharing

Date: 2026-12-22. Status: approved by the owner as part of the S0 go decision ("làm tự động", 2026-12-22).
Inputs: product design `2026-12-12-egret-sheets-product-design.md` (§6.1, §6.2, §6.5, §6.12, §8 row S1),
technical research `2026-12-21-r5-sheets-technical-research.md`, frontend research
`2026-12-21-r5-sheets-frontend-research.md`, S0 report `docs/en/reviews/2026-12-22-r5-sheets-s0-report.md`.

## 1. Goal and exit

A user opens a catalog table, dataset or saved query as a **workbook** with one or more **data tabs**, scrolls 100M
rows, sorts and filters on the engine, sees selection totals, copies cells to Excel/Google Sheets, and shares the
workbook. Every read runs as the viewer.

**Exit (product §8 S1):** a business user opens a shared live table with correct rights. The e2e proof: two users
with different row filters open the same shared workbook and each sees only their rows; a user without access to the
source sees the access-request message, not an empty grid.

## 2. In and out of scope

| In S1 | Not in S1 (phase) |
|---|---|
| Workbook create, rename, duplicate, trash, restore, delete; folders; autosave; version history + restore | Formulas, calculated columns, sheet tabs (S2) |
| Data tabs on catalog table, dataset, saved query, SQL statement | Pivots, charts (S3) |
| Window paging over the boundary index; go to row; first/last row | Scheduled refresh, import, export (S4) |
| Engine sort (one or more columns) and filters; row count follows them | Edit lease, live view, comments (S5) |
| Column hide, reorder, width, freeze, display label, number format | Input columns, write-back (Later) |
| Selection summary (count, sum, avg, min, max) on the engine | StarRocks engine (later phase, owner Q1) |
| Copy selection as TSV + HTML (cap 100,000 cells) | Paste into data tabs (data tabs are read-only) |
| Sharing Owner / Editor / Viewer; permissions; audit | Real-time co-editing |
| "Open in Sheets" from SQL Lab result, dataset, catalog table | |
| Admin: feature switch per workspace, limits | |

Concurrency in S1 is optimistic: saves carry `If-Match: <version>`; a stale save gets `409 version_conflict` and the
UI offers "Reload" (keeps the local copy in the version list as "Unsaved copy"). The edit lease arrives in S5.

## 3. Decisions (Lead, with reasons)

| # | Decision | Reason |
|---|---|---|
| S1-1 | New crate `egret-sheets` (routes, store, window service, index cache); no new formula crate in S1 | Formulas are S2; keeps S1 reviewable |
| S1-2 | Workbook document is one JSON column per version (`sheets.workbook_versions.doc`), ID-free like dashboard revisions (`migrations/0107`) | Restore = write the old doc as a new version; nothing to remap |
| S1-3 | Version retention: last 200 versions per workbook, pruned inline at insert; autosave coalesces saves within 60 s by the same user into one version | Autosave every 2 s would otherwise flood history |
| S1-4 | Seek SQL = bounded expanded-OR (S0 Task 3b), never `(a,b) > (x,y)` | S0 finding 1: row-value form scans 100M rows per jump |
| S1-5 | Boundary index step 10,000 keys, built lazily on the first jump past the first screen; cached in Postgres (`sheets.boundary_index`) keyed by (tab source hash, sort spec, filter hash, viewer principal, policy fingerprint, snapshot ids); entries older than 24 h are dropped by a daily job | S0: 21 s build at 100M; per-viewer because row filters change positions |
| S1-6 | Sorted views over 60 s: the window endpoint returns `202 { "building": true, "progress": 0..1 }` with `Retry-After`; `DELETE …/window-build` cancels | S0 finding 3 (135 s) |
| S1-7 | Tie-breaker: the source's declared unique key (catalog primary key / dataset key); otherwise all columns in order. Keyless tabs are read-only in S1 anyway | S0 finding 4 |
| S1-8 | Session pin: on open/refresh the server reads each source table's current Iceberg snapshot id and stores it in an opaque, HMAC-signed `session` token (workbook, tab, viewer, snapshot ids, expiry 8 h). Views and SQL sources are not pinned (`session` null, "Live data, read at …") | Tech research §6 |
| S1-9 | Filters and search are bound parameters (`execute_as_with_params`), never interpolated | Tech research §2 (chart SQL interpolates; do not copy) |
| S1-10 | Cancel: retry `DELETE /v1/query/{id}` every 250 ms until RUNNING or FAILED, max 10 s | S0 finding 5 |
| S1-11 | Frontend grid moves from the spike into `frontend/src/components/sheets/grid/` with the vendored Glide fork in `frontend/vendor/glide-data-grid/` (+ `PATCHES.md`); the input sink's `focusin` listener is scoped to the grid container | S0 finding 8 |
| S1-12 | Permissions `sheet:read`, `sheet:write`, `sheet:manage` (share management, like `app:manage`), `sheet:export` (reserved, enforced in S4) | Product §6.5; follows the Data Apps pattern (`migrations/0162`) |

## 4. Storage (migration `0303_sheets.sql`)

```sql
CREATE SCHEMA IF NOT EXISTS sheets;

CREATE TABLE sheets.workbooks (
  id           uuid PRIMARY KEY,
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name         text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
  folder_id    uuid NULL,
  created_by   uuid NOT NULL,           -- owner
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  version      bigint NOT NULL DEFAULT 1,  -- current version number, used for If-Match
  deleted_at   timestamptz NULL
);
CREATE INDEX ON sheets.workbooks (workspace_id) WHERE deleted_at IS NULL;

CREATE TABLE sheets.workbook_versions (
  workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  version     bigint NOT NULL,
  doc         jsonb NOT NULL,
  author      uuid NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  label       text NULL,                 -- "Restored from v12", "Unsaved copy"
  PRIMARY KEY (workbook_id, version)
);

CREATE TABLE sheets.boundary_index (
  cache_key  text PRIMARY KEY,           -- sha256 of S1-5 inputs
  workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  step       integer NOT NULL,
  total      bigint NOT NULL,
  keys       jsonb NOT NULL,             -- [[k1, k2, …], …] one entry per step
  built_at   timestamptz NOT NULL DEFAULT now()
);
```

Role defaults (same file): `sheet:read` → ws_viewer, ws_editor, ws_admin; `sheet:write` → ws_editor, ws_admin;
`sheet:manage` → ws_admin (owners and Editor grantees manage shares through the object grant check, as for apps);
`sheet:export` → ws_editor, ws_admin.

Kind `sheet` → `sheets.workbooks` is added everywhere `"app"` is listed: `crates/egret-bi/src/shares.rs`
(`object_table`, `manage_action`, read action), `crates/egret-auth/src/effective.rs:290`,
`crates/egret-workspace/src/rbac.rs`, `crates/egret-workspace/src/access_views.rs`, folder kinds, Shared objects list.

## 5. Workbook document (JSON, version 1)

```jsonc
{
  "schema": 1,
  "tabs": [
    {
      "key": "t1",                         // stable within the document, [a-z0-9]{1,16}
      "name": "Orders",
      "kind": "data",
      "source": { "type": "table", "database_id": "uuid", "catalog": "iceberg", "schema": "sales", "table": "orders" },
      //   or { "type": "dataset", "dataset_id": "uuid" }
      //   or { "type": "saved_query", "query_id": "uuid" }
      //   or { "type": "sql", "database_id": "uuid", "sql": "SELECT …" }   // read-only check as SQL Lab
      "columns": [ { "id": "l_orderkey", "label": null, "hidden": false, "width": 120,
                     "format": { "kind": "number", "decimals": 0, "thousands": true } } ],
      "order": ["l_orderkey", "l_comment"],   // display order; missing source columns appended
      "frozen": { "columns": 1 },
      "sort": [ { "column": "l_shipdate", "dir": "desc" } ],
      "filters": [ { "column": "l_returnflag", "op": "in", "values": ["R", "A"] } ]
    }
  ],
  "active_tab": "t1"
}
```

Filter ops: `eq, ne, lt, le, gt, ge, in, not_in, contains, starts_with, is_null, not_null, between`. Number formats:
`general, number{decimals,thousands}, percent{decimals}, currency{code,decimals}, date{pattern}, text`.
Document limits: 20 tabs, 500 columns per tab, 1 MB serialized. The server validates the document with one function
(`egret_sheets::doc::validate`) on every save.

## 6. API (OpenAPI; frozen by Backend Task B1 before Frontend starts on API code)

All under `/api/v1/ws/{ws}/sheets`. Errors use the existing problem shape with `code`.

| Method + path | Permission / object check | Body → response |
|---|---|---|
| `GET /` | `sheet:read`; lists workbooks the caller can read | `?q&folder_id&trash=false` → `{ items: [WorkbookSummary] }` |
| `POST /` | `sheet:write` | `{ name, folder_id?, doc }` → `201 Workbook` |
| `GET /{id}` | read on object | → `Workbook` (`ETag: "<version>"`) |
| `PUT /{id}` | write on object; `If-Match` required | `{ name?, doc }` → `Workbook`; `409 version_conflict`, `428` without If-Match |
| `POST /{id}/duplicate` | read on object + `sheet:write` | `{ name }` → `201 Workbook` (caller is owner; shares not copied) |
| `POST /{id}/trash`, `POST /{id}/restore` | owner or `sheet:manage` | → `204` |
| `DELETE /{id}` | owner or `sheet:manage`; only when trashed | → `204` |
| `GET /{id}/versions` | read on object | → `{ items: [{ version, author, created_at, label }] }` |
| `GET /{id}/versions/{v}` | read on object | → `{ version, doc }` |
| `POST /{id}/versions/{v}/restore` | write on object | → `Workbook` (new version, label "Restored from v{v}") |
| `POST /{id}/tabs/{tab}/open` | read on object; source read as viewer | → `{ session, columns: [ColumnMeta], data_as_of, pinned: bool }`; `403 source_forbidden { object }` |
| `POST /{id}/tabs/{tab}/window` | read on object | §4.1 S0 contract (`offset, limit≤500, session`) → `WindowResponse` or `202 { building, progress }` |
| `DELETE /{id}/tabs/{tab}/window-build` | read on object | → `204` |
| `POST /{id}/tabs/{tab}/count` | read on object | `{ session }` → `{ total, exact }` |
| `POST /{id}/tabs/{tab}/summary` | read on object | `{ session, column, rows: {from,to} \| "all" }` → `{ count, sum, avg, min, max }` (decimal strings; null for non-numeric) |
| `POST /{id}/tabs/{tab}/edge` | read on object | `{ session, column, from_row, dir: "down"\|"up" }` → `{ row }` (Ctrl+Arrow) |
| `POST /{id}/tabs/{tab}/refresh` | read on object | → same as `open` (new session) |
| `PUT/GET/DELETE /ws/{ws}/objects/sheet/{id}/grants` | existing share routes | unchanged shape |

`ColumnMeta = { id, title, type: "n"|"s"|"b"|"d"|"ts", key: bool, masked: bool }`. Window cells follow the S0 tags
(`n` decimal string, `d` `YYYY-MM-DD`, `ts` RFC 3339, `e` error). The tab's doc (sort, filters) is read from the
**saved** version named by the session, so the frontend saves before it reopens after a sort/filter change.

Audit events (`AuditSink::emit`, `mutation_for`): `sheet.open`, `sheet.refresh`, `sheet.create`, `sheet.update`
(version only, no doc), `sheet.duplicate`, `sheet.trash`, `sheet.restore`, `sheet.delete`, `sheet.version_restore`,
`sheet.share_change` (existing grant audit with kind `sheet`). Each carries workbook id and version.

Admin (workspace settings): `sheets.enabled` (default false until S1 ships, then true), `sheets.max_tabs` (20),
`sheets.window_max_rows` (500), `sheets.copy_max_cells` (100,000). Disabled feature → `503 sheets_not_enabled`.

## 7. Frontend

- Routes: `/ws/:ws/explore/sheets` (list), `/ws/:ws/explore/sheets/:id` (workbook). Nav entry in Explore after
  Dashboards, gated by `sheet:read` and the feature switch.
- Components under `frontend/src/components/sheets/`: `grid/` (Glide fork wrapper, `ServerWindowSource` implementing
  the S0 `CellSource`, input sink, keymap, clipboard), `chrome/` (formula bar read-only in S1, name box, tab strip,
  status bar with selection summary), `menus/ColumnMenu.tsx`, `dialogs/OpenSourceDialog.tsx`, `VersionHistory.tsx`.
- Visual bar (S0 spec §6.2, owner 2026-12-21: "phải đẹp"): Google-Sheets-like theme from the spike (21 px rows,
  `#dadce0` gridlines, A/B/C + field name headers with type icons, one accent on the active column, numbers and dates
  right-aligned, dark mode). New in S1: status bar, tab strip, column menu, "Data as of" chip. Every screen gets light
  and dark screenshots at 100% and 125% in the docs PR, and the PR includes one side-by-side screenshot next to
  Google Sheets taken by the Lead.
- Open in Sheets: button on SQL Lab result (`sql` source), dataset detail (`dataset`), catalog table page (`table`).
  It creates a workbook named after the source and opens it.
- Access message: `403 source_forbidden` shows "You do not have access to *{object}*. Ask for access" with the
  existing Access requests flow.
- Autosave: debounce 1.5 s after the last change; title shows Saved / Saving… / Not saved: reconnecting. Undo/redo
  covers doc changes in the session (column, sort, filter, rename).

## 8. Quality targets (S1 acceptance)

| Target | Pass |
|---|---|
| First screen of a 100M-row table through the API | < 2 s cold |
| Jump to row 50,000,000 (index warm) | < 2 s; landing exact |
| Sort + jump to last row | right rows; count = `SELECT count(*)` with the same filter (product §6.2 AC) |
| Grid scroll in the product build | p95 frame ≤ 16.7 ms Chromium, 0 long task > 50 ms at 1× |
| Row filters | two users, different Ranger/Cedar row filters, same shared workbook: each sees only their rows (e2e) |
| Masked column | viewer with a mask sees masked values in window, summary and copy |
| Autosave | reopen after closing the tab shows every change made > 2 s before closing |
| Version restore | creates a new version; nothing overwritten |
| Audit | every §6 event present with workbook id and version |
| Looks | QA visual review of light/dark × 100/125 screenshots, plus the Google Sheets side-by-side |

## 9. Risks

- Policy fingerprint: the evaluator must give a stable hash of the effective row filters/masks per viewer and table.
  If it cannot, the index cache is keyed per viewer with a 10-minute TTL instead (Backend Task B5 decides and records).
- IronCalc wasm is not used in S1 (no sheet tabs), so its production-build copy is deferred to S2.
- Ports and RAM: the 100M-row table exists only on the spike engine; S1 e2e uses a 1M-row seeded Iceberg table on the
  demo stack, and the 100M checks run once on the spike engine before the S1 report.
