# R2 baseline — Explore (SQL Lab, Datasets, Charts, Dashboards)

- Date: 2026-12-16 · Author: QA
- Stack: project `egret-qa`, port 18080, branch `batch/r15-all-2026-12-16` @ `13b7e0615` (PR #1224 was still OPEN, so main was not used). Trino 483 only; **no StarRocks on this stack** (not needed for these KI).
- KI source: egret-data/docs `platform/known-issues.md` @ 5087edd.
- Method: **API** = live request against the stack as `admin@egret.local` (public demo credentials). **Static** = code read of the same branch, not a runtime check. No UI/browser pass was done for this file, so static-only rows are not proof.
- Test data created on the scratch stack: dashboard folders `"  "`, `QAFinance`, `qafinance`; dataset `orders` column `qa_double`; 2 no-op PUTs on "Sales overview".

| KI | Sev | Verdict | Evidence |
|---|---|---|---|
| KI-048 | S2 | still open (mitigated) | Static: `BoxplotRowLimitNotice.tsx` exists (#1080). Quartiles still computed in the browser; no server-side quartiles. Not run on a >10k dataset. Suggest **S2 → S3**: the notice makes it no longer misleading; the remaining gap is a capacity limit. |
| KI-052 | S3 | still open | Static: `FilterChips` is used only in `ChartExplore.tsx` and `DashboardView.tsx`; no filter-builder component exists. |
| KI-070 | S3 | cannot confirm | Static: `DrillMenu.tsx:87` has "See these records" with range logic, but whether dashboard filters are passed was not traced and not run. Needs a UI pass. |
| KI-073 | S3 | cannot confirm | Static: `routes/print/PrintObject.tsx` now renders `card.title` (line 59) and a page `<h1>`, so the "chart name instead of card title" part may be fixed. Text/heading/link cards and tabs not checked. No PDF was rendered. Needs a render. |
| KI-076 | S3 | still open | API: `POST /folders/dashboards {"name":"  "}` → 200 `{"id":"555be7ac-…","name":"  "}`; `QAFinance` and `qafinance` both → 200 (distinct ids). |
| KI-077 | S3 | likely still open | Static: `DashboardActionsMenu.tsx:66` has Subscribe (list row). The page menu is a separate `DashboardActionsMenu.view.tsx`, and grep for subscribe/cache/embed/share in it finds nothing. Not seen in the UI. |
| KI-174 | S3 | still open | API: "Sales overview" revisions 2 → 4 after two identical `PUT /dashboards/{id}` (both 200). |
| KI-090 | S3 | cannot confirm | Static: no alias handling found in `components/sqllab/SqlEditor.tsx`. Monaco completion not exercised. Needs a UI pass. |
| KI-097 | S3 | still open | Static: `semantic_type` consumers are email, url, image, currency (`columnDefaults.ts`) and latitude/longitude (`viz/map.tsx`). category and country have none. |
| KI-104 | S3 | still open | API: add `qa_double = totalprice * 2` → ok; add `qa_chain = qa_double + 1` → **502** `engine: line 1:8: Column 'qa_double' cannot be resolved`. Note it is a 502 with a raw engine message, not a 4xx. |
| KI-106 | S3 | still open | API: `POST /datasets/{id}/data {"limit":2}` after adding `qa_double` returns 9 columns (`orderkey` … `comment`); `qa_double` missing. |
| KI-107 | S3 | still open | Static: `MetricsTab.tsx:144` toggles certification with `details: m.certification_details` (reuses stored value); no input for details. |
| KI-108 | S3 | still open | API: `GET /datasets/{id}/usage` on `orders` returns 3 charts only; no dashboards field. Static: `UsageTab.tsx` text says "charts". |

## Summary
- 13 KI: **8 still open** (052, 076, 097, 104, 106, 107, 108, 174), **1 open/mitigated** (048), **1 likely open** (077), **3 cannot confirm without a UI/render pass** (070, 073, 090). None gone.
- Severity proposals: KI-048 S2 → S3. Nothing else changes.
- Extra: KI-104 returns 502 for a user formula error; a 4xx would be correct.
- Not done: browser verification for 070, 073, 077, 090, and a box plot on a >10k dataset. Closures proposed: none.
