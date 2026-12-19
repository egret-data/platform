# B8 — Chart filter builder (KI-052) — design

Status: draft for PO review · Owner: Egret Lead · Plan row: `docs/en/plans/2026-12-16-r2-explore-plan.md` §B8

## Problem

KI-052: "There is no filter builder. Filters exist only as chips created by drilling into a value,
so a chart cannot be restricted to a fixed condition without a custom dataset."

## What already exists (no backend change needed)

- `QuerySpec.filters: Vec<Filter>` is persisted in the chart's `params.spec` and applied on every
  run (`crates/egret-bi/src/chartquery.rs`). `Filter { col, op, value }`,
  `FilterOp = eq | ne | gt | ge | lt | le | like | not_like | in | not_in | is_null | is_not_null`.
  The value is validated against the column's `type_generic` by `sql_literal` (numeric parsed,
  boolean normalised, anything else quoted/escaped). Unknown column is a 400.
- Dashboard filters reach a card through `CardRunBody.filters` and are **ANDed** onto the card's
  saved query (`routes.rs`).
- FE: `ChartExplore.tsx` keeps `filters: ChartFilter[]`, hydrates it from `p.spec.filters`, feeds it
  to `buildSpec`, saves it with the chart, and renders `FilterChips`. Drilling calls `addFilter`,
  which replaces every filter on the drilled column(s).

## Decision

Add an editor surface on the frontend that reads and writes the **same** `spec.filters` list.
No new storage, no new operator, **no OpenAPI change** — the contract is the existing
`QuerySpec.filters` / `ChartFilter` type. Options considered:

| Option | Verdict |
|---|---|
| A. Builder writes `spec.filters` (same list as drill chips) | **Chosen.** Zero backend work, drill chips become editable, one mental model. |
| B. Separate `params.fixed_filters` list, drill chips stay ephemeral | Needs backend merge rules and a migration of the meaning of saved drill chips. Not worth it. |
| C. Add `between` / `contains` operators server-side | Not needed: they compose from existing ops (below). Revisit only if SQL size matters. |

## UI

1. **"Filters" section** in the Data panel of the chart editor, under the dimension/metric
   controls: the chip list plus a **"+ Add filter"** button. Chips still also show above the
   preview as today.
2. **Add / edit popover** (same component for both): Column → Operator → Value → **Apply**
   (disabled until valid) / Cancel. Clicking a chip opens it prefilled; Apply replaces that chip
   (or that chip pair, for `between`).
3. **Column picker**: every dataset column from `pickableColumns` (physical + calculated). Metrics
   are not filterable here (that would be HAVING — out of scope).
4. **Chip label fix**: `FilterChips` today renders `= value` for every operator. It must render the
   operator label from the table below (e.g. `amount ≥ 100`, `country is one of DE, FR`,
   `name contains "acme"`, `created_at between 2026-01-01 and 2026-01-31`).
5. Changing filters marks the query stale exactly like any other control (existing `useChartRun`
   behaviour); nothing auto-runs.

## Operators per column type

Type is chosen in this order: `is_temporal` → temporal; else `type_generic` `numeric`, `boolean`;
everything else → string.

| Type | UI label | Stored as |
|---|---|---|
| string | is / is not | `eq` / `ne` |
| string | contains / does not contain | `like` / `not_like`, value `%v%` |
| string | starts with / ends with | `like`, value `v%` / `%v` |
| string | is one of / is not one of | `in` / `not_in`, value `string[]` (≥ 1) |
| numeric | = ≠ > ≥ < ≤ | `eq ne gt ge lt le`, value number |
| numeric | between (inclusive) | two filters on the col: `ge a` + `le b`, require `a ≤ b` |
| numeric | is one of / is not one of | `in` / `not_in`, value `number[]` |
| temporal | on | `ge d` + `lt (d + 1 day)` |
| temporal | before | `lt d` |
| temporal | after | `ge (d + 1 day)` |
| temporal | on or before | `lt (d + 1 day)` |
| temporal | on or after | `ge d` |
| temporal | between (both days inclusive) | `ge start` + `lt (end + 1 day)`, require `start ≤ end` |
| boolean | is true / is false | `eq true` / `eq false` |
| all | is empty / is not empty | `is_null` / `is_not_null`, no value |

Notes:
- Every day-based temporal operator is half-open over whole days, so a timestamp at 10:00 on day
  `d` is handled the same on DATE and timestamp columns: `on d` is `ge d` + `lt d+1`, `before d`
  is `lt d`, `after d` is `ge d+1`, `on or before d` is `lt d+1`, `on or after d` is `ge d`.
  `on` is therefore never `eq` (an `eq` on a timestamp matches only midnight), and `after` /
  `on or before` use the next-day bound rather than `gt d` / `le d` so the whole day `d` stays on
  the correct side of the boundary.
- `%` and `_` typed by the user are SQL wildcards (there is no portable `ESCAPE`). Accept them and
  say so in the popover hint and the docs.

### Reading saved filters back into the editor (round-trip)

Parse in this order, per column:
1. Numeric col with exactly one `ge` and one `le` → `between`.
2. Temporal col with exactly one `ge` and one `lt` where both are `YYYY-MM-DD` dates → `between`
   (end = lt − 1 day), or `on` when that span is one day. Drilled month buckets
   (`ge 2026-01-01`, `lt 2026-02-01`) therefore show as `between 2026-01-01 and 2026-01-31`.
3. `like`/`not_like` with `%v%` → contains / does not contain; `v%` → starts with; `%v` → ends with.
   Any other pattern → read-only label `matches "<pattern>"` (editable as raw pattern).
4. Anything else maps 1:1 from the table. Pairs that don't match 1–2 (e.g. drilled hour bucket
   `lt 2026-01-01T13:00`, or a contradictory `ge`/`lt` pair with `end < start`) stay as separate
   chips, each editable on its own. A single `lt d` reads as `before d` and a single `ge d` as
   `on or after d`; `after d` (`ge d+1`) and `on or before d` (`lt d+1`) read back in the same
   canonical form (`on or after d+1` / `before d+1`) and re-apply to the same stored filter.
   Legacy `gt d` / `le d` still read as `after d` / `on or before d` and re-apply as `ge d+1` /
   `lt d+1`.

## Interaction rules

- **Drill vs builder.** Drill keeps its current rule (replace all filters on the drilled column).
  "+ Add filter" **appends** (AND), even on a column that already has filters. Editing replaces
  only the edited chip / pair.
- **Dashboards.** Saved chart filters are fixed: dashboard filters are ANDed on top and cannot
  loosen them (unchanged backend behaviour). The docs must say this.
- **Column removed from the dataset.** A saved filter on a missing column is shown as an error chip
  (destructive border, tooltip "Column no longer in dataset — remove this filter") and can only be
  removed. The run still returns the backend 400; the chip explains why.
- **Dataset change.** Switching dataset already clears filters (line ~507) — keep it.
- Booleans/NULLs: `is one of` never contains null; `is empty` is the way to match NULL.

## Validation (FE, before Apply)

Value required for every operator except is empty / is not empty; numeric must parse to a finite
number; `in` lists ≥ 1 non-blank item, trimmed, duplicates dropped; between bounds ordered;
temporal values a valid `YYYY-MM-DD`. A saved `in` list keeps its array items verbatim (commas
inside an item survive edit and Apply); only a typed list splits on commas. Numeric filter values
above 2^53 are rounded by the browser. The backend 400 stays the backstop.

## Out of scope

Metric (HAVING) filters, OR groups, relative dates ("last 30 days"), dashboard-level overrides of
chart filters, filter on a column not in the dataset. Each can be a follow-up issue.

## Tests the implementation must have

- Unit (pure module, e.g. `frontend/src/components/chart/filterBuilder.ts`): `toFilters(ui)` and
  `fromFilters(filters, columns)` for every row of the operator table, plus the round-trip cases
  1–4 above, including: drilled month bucket → between; drilled hour bucket → two chips;
  `like "a%b"` → matches; `between` with a > b rejected; `in` with `" , DE, DE "` → `["DE"]`;
  timestamp `on` → ge/lt pair; `5e999` rejected.
- Component (vitest + RTL, typing with `userEvent.type` character by character): add a numeric
  `between`, see two chips' worth of filters in the built spec as one chip; edit a drilled chip;
  error chip for a missing column; Apply disabled while invalid; chip labels per operator.
- Mutations the author must kill (plus ≥ 2 of their own): temporal between stored with `le`
  instead of `lt end+1`; contains stored without the leading `%`; add-filter replacing instead of
  appending; chip label reverting to `= value` for `in`.
- Playwright/e2e: optional; if added, one flow (add filter → run → save → reload → chip present).

## Docs (egret-data/docs)

- `platform/explore/charts/index.md`: a "Filters" section — builder, operator table, wildcard note,
  how they combine with drill and dashboard filters. Fresh screenshot of the popover and chips.
- `platform/known-issues.md`: mark KI-052 resolved (follow the page's convention).

## Delivery

One platform PR (FE only) + one docs PR. Frontend DS implements; QA reviews against this spec.
