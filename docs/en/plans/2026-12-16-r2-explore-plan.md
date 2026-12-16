# R2 area 1 — Explore (SQL Lab, datasets, charts, dashboards): detailed plan

Parent: `2026-12-16-r2-polish-plan.md`. Author: Egret Lead, 2026-12-16. Routing: code goes to the DeepSeek bots only (user rule 2026-12-15 21:32, restated
2026-12-16); rows that would go to Sonnet under `docs/en/guides/bot-task-routing.md` get a tighter brief and a
QA mutation pass instead; QA reviews every PR; DS bots add ≥2 mutations of their own;
2 failed rework rounds on a DS PR move it to Sonnet. Estimates are in PRs.

## Answers to the PO's open questions (defaults taken)

1. Sign-off roles for Explore: **DA + biz user first-class**; DE/DG/developer walked once, findings
   triaged but do not block sign-off unless S1/S2.
2. Workflows KI whose screen is removed: **closed by removal**, with the removing PR in the Status note.
   The baseline shows no row qualifies today: the Workflows screens moved to Pipelines → Legacy
   workflows (#1207, #1215) and the API is still there. Each Workflows row is therefore triaged as a fix,
   a move to Pipelines, or a close with proof (QA proposes closing KI-113, 115, 118, 124).
3. Install/ops S3 rows: **deferred to R3**. That section is not an R2 area, so it does not block any
   R2 sign-off. S2 security rows (KI-360 and the rest) stay accepted risk until R3.

## Open KI recount (docs `platform/known-issues.md` @ 5087edd, 2026-12-16)

| Area | S2 | S3 | Ids |
|---|---|---|---|
| Explore: Charts | 1 | 1 | KI-048 (S2), KI-052 |
| Explore: Dashboards | 0 | 5 | KI-070, KI-073, KI-076, KI-077, KI-174 |
| Explore: SQL Lab and Datasets | 0 | 6 | KI-090, KI-097, KI-104, KI-106, KI-107, KI-108 |
| Workflows | 5 | 11 | KI-113–116, 118, 124, 188, 363–371 |
| Governance / Control plane / WS settings | 1 | 5 | KI-015 (S2, top table), KI-133, 134, 202, 208, 210 |
| Data API, Alerts, Apps | 2 | 10 | KI-028, 029, 035, 037, 041, 156 (S2), 170, 172, 178, 179 (S2), 181, 186 |
| dbt Studio | 0 | 3 | KI-377, 378, 380 |
| Install/ops (R3) | 4 | 9 | KI-137–139, 143, 150, 151, 155, 218, 232, 258, 266, 321, 360 |

The PO's counts match. One addition: KI-015 (Data Lineage placeholder, S2) is listed in the top table,
outside the section tables.

## Baseline (QA, fresh stack, 2026-12-16)

`docs/en/reviews/2026-12-16-r2-baseline-explore.md` checks the 13 rows on stack `egret-qa` (branch
`batch/r15-all-2026-12-16` @ 13b7e0615), mostly through the API:
- None of the 13 is gone.
- 8 are still open: 052, 076, 097, 104, 106, 107, 108, 174.
- KI-048 is still open but mitigated. QA proposes S2 → S3; the Lead agrees, and B1 still fixes it.
- KI-077 is likely still open.
- 3 need a UI or render pass: 070, 073, 090.
- New: KI-104 answers **502** with the raw engine message for a user formula error. B2 fixes it to a
  4xx.

The other areas' baselines are in the same folder and feed those areas' plans.

## Phase A — Audit (1 report PR, docs only)

- **A1 Audit** (Egret QA + Egret Frontend DS): walk SQL Lab, Datasets, Charts and Dashboards as DA,
  biz user (Viewer) and a non-admin member. Use both themes at 1440/768/390 px, on a fresh stack from main.
  - Output: `docs/en/reviews/2026-12-xx-r2-explore-audit.md`. New findings become KI rows with id,
    severity and steps. Confirm in the UI the 4 rows the baseline could not settle (070, 073,
    077, 090) and the box plot on a >10k-row dataset; the baseline settles the rest.
  - Split: FE DS does layout, responsive and theme checks with screenshots. QA does flows, permissions
    and the data correctness of every chart type against SQL.
  - Edge cases: an empty dataset; a 10k-row result; unicode/long column names; a deleted source table
    behind a chart; a Viewer opening an editor URL directly; a dashboard with every card type and tabs.
  - Done when: the report lists every screen walked per role, plus the triage table (new and existing
    KI → batch below). The PO signs it off before any new-finding batch starts.

Batches B1–B6 fix rows already known, so they may start in parallel with A1. They are re-checked in
sign-off.

## Phase B — Fix batches (one PR each, plus a docs PR when user-visible)

| Batch | KI | Bot | Why | Est. |
|---|---|---|---|---|
| B1 Box plot quartiles in the query | KI-048 (S2) | Backend DS 2 | SQL generation per dialect (QA mutation focus) | 1 PR + docs |
| B2 Calculated columns | KI-104, KI-106 | Backend DS 2 | expression expansion, SQL | 1 PR + docs |
| B3 Folder name rules | KI-076 | Backend DS | migration (case-insensitive unique) | 1 PR |
| B4 Dashboard no-op revision | KI-174 | Backend DS | mechanical | 1 PR |
| B5 Dashboard UI | KI-070, KI-073, KI-077 | Frontend DS (+ Backend DS if KI-070 needs filters in the API) | mechanical UI | 1–2 PR + docs |
| B6 Dataset UI | KI-097, KI-107, KI-108 | Frontend DS | mechanical UI | 1 PR + docs |
| B7 SQL Lab alias autocomplete | KI-090 | Frontend DS | contained parser in the editor | 1 PR + docs |
| B8 Chart filter builder | KI-052 | Frontend DS, Lead spec first | new editor surface, contract | spec + 1–2 PR + docs |
| B9+ Audit findings | from A1 | per routing | — | after PO signs A1 |

### B1 — KI-048 quartiles computed by the query

- `egret-bi` chart query builder: for `boxplot`, emit per-category `min`, `q1`, `median`, `q3`, `max`
  (and outliers over the 1.5×IQR fences, capped by Row limit). Postgres uses `percentile_cont`; Trino
  uses `approx_percentile`; StarRocks uses `percentile_approx`. Document that Trino/StarRocks are
  approximate.
- FE `boxplot.ts` takes the aggregated shape. Keep the browser path only for an old cached result,
  and remove the "first N rows" notice when the server aggregates.
- Edge cases: a category with 1 row; all-NULL measure; NULL category; 0 rows; >10k rows (the whole
  table must count); a measure that is a calculated column; ties at the quartiles; a mixed-sign decimal.
- Mutations: swap q1/q3; drop the NULL filter; compute on the limited rows (revert to row cap).
- Tests: per-dialect SQL snapshot plus an integration test on Postgres comparing to known quartiles.

### B2 — KI-104 / KI-106 calculated columns

- A formula error answers 422 `calculated_column_invalid` with the column named, never 502 with the
  raw engine text (baseline finding).
- Validate and compile a calculated column/metric by expanding referenced calculated columns
  (topological order, cycle → `calculated_column_cycle` 422, depth ≤ 8). Preview includes calculated
  columns.
- Edge cases: A→B→A cycle; self-reference; a reference to a deleted calc column; a name shadowing a
  source column; quoting/case of names; a metric over a calc over a calc.
- Mutations: no cycle check; expansion without parentheses (`a+b` * 2 precedence); preview drops the
  last calc column.

### B3 — KI-076 folder names

- API trims names and refuses blank (`folder_name_blank` 422). Uniqueness is case-insensitive per
  parent, enforced by a unique index on `lower(name)`.
- Migration: rename existing case-duplicates by suffixing ` (2)`, then add the index. The down
  migration drops the index.
- Edge cases: whitespace-only; Unicode case (`É`/`é`); an existing duplicate pair in data; a rename to
  the same name in a different case of itself (allowed); a concurrent create.
- Mutations: no trim; case-sensitive index; migration without dedupe (fails on seeded duplicates).

### B4 — KI-174 no-op revision

- `PUT /dashboards/{id}` compares the normalised body with the current state; if equal, it returns 200
  and adds no revision.
- Edge cases: key order differs; a layout float `1.0` vs `1`; only `updated_at` differs; a real change
  after a no-op.
- Mutations: compare raw JSON strings; always skip the revision.

### B5 — Dashboard UI

- KI-070: "See these records" passes the active dashboard filters and cross-filters.
- KI-077: the page ⋯ menu gets Subscribe (the same dialog as the list).
- KI-073: the print page renders text, heading and link cards, card titles and overrides, and tabs
  (all tabs, in order).
- Edge cases: a filter with no value; a date-range filter; a filter not linked to the clicked chart; an
  empty tab; a Viewer without subscribe permission (item hidden).
- Mutations: filters dropped on drill; the print page skips tab 2+; subscribe shown to Viewer.

### B6 — Dataset UI

- KI-097: Category/Country roles get a consumer: Country → map region; Category → default dimension
  ordering in the chart editor. If no consumer is worth building, remove the roles from the picker
  (decide in the PR; default: remove from the picker and keep the API value).
- KI-107: certification details field in the Metrics tab.
- KI-108: Usage lists dashboards via their charts.
- Mutations: usage counts a dashboard twice; certification text not saved.

### B7 — KI-090 alias autocomplete

- Resolve `FROM t alias` / `JOIN t AS alias` in the current statement; fetch columns for tables that
  are not expanded.
- Edge cases: a quoted alias; a schema-qualified table; a subquery alias (no suggestions, no crash);
  multiple statements; an alias equal to a table name.

### B8 — KI-052 filter builder

- Lead writes a short spec first (chart-level fixed filters stored in chart params; operators per
  type; interaction with dashboard filters). Settle the openapi contract, then FE.

## Order and bot load

1. Now (R1.5 still has priority): A1 (QA after the R1.5 PASS check; FE DS when it is free) ∥ B4 (Backend
   DS after #1173/#1190) ∥ B6/B7 (Frontend DS).
2. After #1213 lands: B1 → B2 (Backend DS 2), B3 after B4 (Backend DS); one Rust build at a time.
3. B5 after B4. B8 after the B8 spec is approved.
4. B9+ after the PO signs A1.
5. Sign-off: QA re-walks on a fresh stack; Lead moves rows to Resolved; PO signs.

One PR on CI at a time. While CI runs, the next batch is already assigned.
