# Workflow metrics query/aggregate — package #15b design

**Status:** approved 2026-11-30. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#15b** — the read API of roadmap item #15
(metrics). #15a (emit + store + purge) is PR #926. **#15c** = UI. The per-handler **emission
sweep** (http/script/storage emit parity metrics) is carved to its own later package, not #15b.
**Base:** #15a (PR #926) is **merged** into `main` (`1bc7174a2`); #15b was rebased
`--onto origin/main 67ca35eb6` and sits atop main at BASE **`6d37165a8`** (the spec+plan commit).
The PR targets `main`.

## 1. Goal

Expose the metrics #15a stores: query a run's metrics, list a flow's/task's metric names and the
tasks that have metrics, and aggregate a metric over a time window — the six Kestra metric routes,
egret-pathed and workspace-scoped. Plus a NaN/Inf guard (an #15a follow-up) so a non-finite emit
can never poison an aggregate. No UI (that is #15c); no new per-handler emission (separate package).

## 2. Measurement (Kestra `96893b589`)

### 2.1 Repository (`MetricRepositoryInterface`)

- `findByExecutionId(tenant, executionId, Pageable)` — paged `MetricEntry`.
- `findByExecutionIdAndTaskId(tenant, executionId, taskId, Pageable)`.
- `findByExecutionIdAndTaskRunId(tenant, executionId, taskRunId, Pageable)`.
- `flowMetrics(tenant, namespace, flowId) -> List<String>` — distinct metric names for a flow.
- `taskMetrics(tenant, namespace, flowId, taskId) -> List<String>` — names for one task.
- `tasksWithMetrics(tenant, namespace, flowId) -> List<String>` — task ids that have metrics
  (incl. deleted/renamed tasks).
- `aggregateByFlowId(tenant, namespace, flowId, taskId?, metric, startDate, endDate, aggregation)
  -> MetricAggregations`.

### 2.2 Aggregation model

- `MetricAggregation { name: String, value: Double, date: Instant }`.
- `MetricAggregations { groupBy: String, aggregations: List<MetricAggregation> }`.
- `aggregateByFlowId` buckets rows by time (`groupBy` = the bucket unit) and applies an aggregation
  function over `value` per bucket within `[startDate, endDate]`. Task 0 pins Kestra's exact
  aggregation-function set (sum/avg/min/max and any others) and its **bucket-derivation rule** (how
  the window span chooses minute/hour/day/month for `groupBy`).

### 2.3 Controller (`MetricController`, `/api/v1/{tenant}/metrics`)

- `GET /{executionId}` (query `taskId?`, `taskRunId?`, `page`, `size`, `sort`) → paged rows,
  dispatching the three `findBy…` methods.
- `GET /names/{namespace}/{flowId}` → `flowMetrics`.
- `GET /names/{namespace}/{flowId}/{taskId}` → `taskMetrics`.
- `GET /tasks/{namespace}/{flowId}` → `tasksWithMetrics`.
- `GET /aggregates/{namespace}/{flowId}/{metric}` (query `startDate`, `endDate`, `aggregation`) →
  `MetricAggregations`.
- `GET /aggregates/{namespace}/{flowId}/{taskId}/{metric}` → task-scoped `MetricAggregations`.

### 2.4 egret's current state (verified `path:line`)

- `workflow.metrics` exists (migration 0247, from #15a): `id, workspace_id, execution_id,
  task_run_id, task_id, namespace, flow_key, type, name, value double precision, tags jsonb,
  timestamp timestamptz`, composite FK `(execution_id, workspace_id)` ON DELETE CASCADE, index
  `(workspace_id, execution_id)`. No read API.
- Routes live in `crates/egret-workflow/src/routes.rs` (axum), workspace-scoped under
  `/ws/{workspace}/…`, registered via `Router::new().route(…, get(handler))` (~routes.rs:8460).
  Paging: `repo::Page { limit, offset }` (`repo.rs:1357`), `MAX_PAGE_LIMIT`/`DEFAULT_PAGE_LIMIT`;
  paged responses are `…PageDto { items, total, limit, offset }` (`ExecutionPageDto` routes.rs:2041,
  `LogPageDto` :2835). Repo queries in `repo.rs` (sqlx → model + a `count(*)` for total).
- egret is **workspace-scoped**, not tenant-scoped; namespace + flow are the YAML `namespace` +
  `id` (= the `flow_key`/`namespace` columns on `workflow.metrics`).
- `worker/metric.rs` (#15a): `Metric::counter/gauge/timer`; `value: f64` — **no finiteness guard
  today** (a NaN/Inf Timer/Counter would persist, per #15a's final review).

## 3. Architecture

### 3.1 Metrics read repository — `crates/egret-workflow/src/metrics/repo.rs` (new module) or a `repo.rs` section

All methods bind `workspace_id = $1` (workspace isolation):

- `find_by_execution(pool, ws, execution, task_id: Option<&str>, task_run_id: Option<Uuid>, page)
  -> Result<MetricPage>` — one SELECT over `workflow.metrics` filtered by execution (+ optional
  `task_id`/`task_run_id`), ordered by `timestamp DESC`, `LIMIT/OFFSET` from `page`; a `count(*)`
  over the same filter for `total`. `MetricPage { items: Vec<MetricRow>, total: i64 }`.
- `flow_metric_names(pool, ws, namespace, flow_key) -> Vec<String>` — `SELECT DISTINCT name …
  WHERE ws + namespace + flow_key ORDER BY name`.
- `task_metric_names(pool, ws, namespace, flow_key, task_id) -> Vec<String>` — adds `task_id`.
- `tasks_with_metrics(pool, ws, namespace, flow_key) -> Vec<String>` — `SELECT DISTINCT task_id …
  ORDER BY task_id` (naturally includes deleted/renamed task ids, since the rows are frozen).
- `aggregate(pool, ws, namespace, flow_key, task_id: Option<&str>, metric, start, end,
  agg: Aggregation) -> MetricAggregations` — see §3.2.

`MetricRow` = the stored columns. The module owns a small `Aggregation` enum (sum/avg/min/max,
Task 0's exact set) with a `fn sql(&self) -> &str` mapping to the SQL function, chosen from a fixed
set (never interpolated from user text — the query param is parsed into the enum or rejected 400).

### 3.2 Aggregation (`aggregate`)

```sql
SELECT date_trunc($bucket, timestamp) AS date, <AGG>(value) AS value
FROM workflow.metrics
WHERE workspace_id = $1 AND namespace = $2 AND flow_key = $3
  AND ($taskId IS NULL OR task_id = $taskId)
  AND name = $metric
  AND timestamp >= $start AND timestamp <= $end   -- BOTH inclusive (Task 0)
GROUP BY 1 ORDER BY 1;
```

**Measurement corrections (Task 0 — Kestra `DateUtils` + `fillDate`):**
- Aggregation functions = exactly **{sum, avg, min, max}** (default **sum**; an unknown value → 400).
  `<AGG>` is the `Aggregation` enum's fixed SQL, bound by code path, never from the request.
- `$bucket` (the `groupBy`) is auto-derived from the span `end − start` by Kestra's exact rule (D2):
  **> 365d → month, > 180d → week, > 1d → day, > 6h → hour, else → minute**. `groupBy` is that unit
  lowercased (= the `date_trunc` arg, from a fixed allow-list — never the request).
- Default window if omitted: **start = now − 30d, end = now**. Both bounds **inclusive** (`<=`).
- **The result is a DENSE, gap-filled series — NOT the sparse SQL rows.** Kestra's `fillDate()`
  floors `start` to the bucket and walks `+1 unit` while `< end`, emitting one `MetricAggregation`
  per bucket: the aggregated value where the SQL has a row, else **`value: 0.0`** for an empty
  bucket. So Task 2 runs the SQL (sparse), then GAP-FILLS in Rust over the bucket sequence. Empty
  buckets carry `value: 0.0` (not omitted). Match Kestra's per-bucket `name` field exactly (Task 0:
  `name` is `null` for filled-empty buckets — confirm the present-bucket `name` during impl).
- egret has **no `execution_kind` column**, so DROP Kestra's `NORMAL_KIND_CONDITION` (it filtered
  on execution kind; egret has nothing to filter).
- Result → `MetricAggregations { group_by: <bucket>, aggregations: [ per-bucket {name, value, date} ] }`.

### 3.3 Routes (`routes.rs`, 6, under `/ws/{workspace}/`, gated at object level)

Mirror the Kestra six, under egret's prefix + its execution-read authz. **Measurement
corrections (Task 0):** the prefix is **`/ws/{workspace}/workflows/metrics/…`** (a bare
`/ws/{workspace}/metrics/…` fails the `feature_route_coverage` gate — the first segment after the
workspace must be a classified feature, here `workflows`). Authz = the `WsContext(ctx)` extractor +
an **object-level** `workflow:read` guard, as the sibling execution/log/flow read routes: the
execution route calls `require_exec` (guards the execution's flow); the five flow-scoped routes
resolve `(namespace, flow)` to the flow in the caller's workspace and call `require_flow` →
`require_object` (a flow / folder / workspace / object grant all reach it). A name that resolves to
no flow (never created, or purged while its metrics remain) has no object, so it falls back to the
workspace-level `workflow:read` — the same fallback `require_exec` makes — and answers an empty
result. The workspace binding in every SQL query stays as defense in depth. Each route is registered (routes.rs:8460)
AND added to the utoipa `#[openapi(paths/components)]` (routes.rs:8849) with a **distinct
`operation_id`**; the `feature_route_coverage` gate (`egret-server/tests/feature_route_coverage.rs`)
must stay green.

- `GET /ws/{workspace}/workflows/metrics/executions/{execution}` (query `taskId?`, `taskRunId?`,
  `limit?`, `offset?`) → `MetricPageDto`.
- `GET /ws/{workspace}/workflows/metrics/names/{namespace}/{flow}` → `Vec<String>`.
- `GET /ws/{workspace}/workflows/metrics/names/{namespace}/{flow}/{taskId}` → `Vec<String>`.
- `GET /ws/{workspace}/workflows/metrics/tasks/{namespace}/{flow}` → `Vec<String>`.
- `GET /ws/{workspace}/workflows/metrics/aggregates/{namespace}/{flow}/{metric}` (query
  `startDate?`, `endDate?`, `aggregation?`) → `MetricAggregationsDto`.
- `GET /ws/{workspace}/workflows/metrics/aggregates/{namespace}/{flow}/{taskId}/{metric}` →
  `MetricAggregationsDto`.

DTOs: `MetricRowDto` (row), `MetricPageDto { rows, total, limit, offset }` (**field is `rows`**,
matching egret's sibling PageDtos, Task 0 — not `items`),
`MetricAggregationsDto { group_by, aggregations: [{ name, value, date }] }`. `aggregation`/dates are
parsed into typed values (unknown aggregation / unparseable date → 400); all three are optional with
Kestra's defaults (aggregation `sum`, window now−30d..now). `Page` uses `MAX_PAGE_LIMIT = 200`,
`DEFAULT_PAGE_LIMIT = 50` (repo.rs:1366/1370).

### 3.4 NaN/Inf guard (the #15a follow-up, D3)

A NaN/Inf metric value is **dropped with a `warn!`** (D3) — never reaching `Outcome.metrics`,
never persisting — so aggregates (`avg`/`sum`) stay finite. Chosen over clamp-to-0 (dropping a bad
emit is less misleading than inventing a 0). **Measurement correction (Task 0):** the
`Metric::counter/gauge/timer` constructors return `Self` (not `Option`) and have 3 existing unit
tests. To avoid churning those, add a `Metric::finite(self) -> Option<Metric>` adapter (returns
`None` + `warn!(name, value)` when `!value.is_finite()`) and apply it at the **2 emit sites** in the
sql handler (`sql.rs:465/468`) — `if let Some(m) = Metric::counter(...).finite() { outcome.metrics.push(m) }`
— rather than changing the constructor signatures. (A future emitter uses the same adapter.)

### 3.5 Reconcile

Census-neutral (no task type). The read routes are new API surface — update the OpenAPI/route
registration and any route-count gate test. No `property-treatment.json` move.

## 4. Decisions

- **D1** #15b = read API only (query methods + aggregate + 6 routes) + the NaN/Inf guard. The
  per-handler emission sweep is a separate later package (orthogonal — it touches handlers, not the
  query layer; #15a already proved emission with the sql handler). UI is #15c.
- **D2** Aggregation `groupBy` bucket is **auto-derived from the window span** (Task 0's measured
  Kestra rule: >365d month / >180d week / >1d day / >6h hour / else minute), not a query param.
  Functions = {sum, avg, min, max} (default sum). The series is **dense/gap-filled** (empty buckets
  = `value: 0.0`), matching Kestra's `fillDate` — §3.2. Bounds inclusive; default window now−30d..now.
- **D3** A non-finite metric value is **dropped with a `warn!`** at emit (not clamped, not
  persisted) — via a `Metric::finite() -> Option<Metric>` adapter at the emit sites, leaving the
  `Metric::*` constructors (and their 3 unit tests) unchanged.
- **D4** All routes are workspace-scoped (SQL binding) AND gated at **object level**, like the
  sibling execution/log/flow read routes (`require_exec` / `require_flow` → `require_object`); `namespace`/`flow` map to the `namespace`/`flow_key` columns. Aggregation/date query
  params are parsed into typed values (enum/`DateTime`) and a bad value is a 400, never
  interpolated into SQL.
- **D5** Census-neutral — no task type, no `property-treatment.json` change.
- **D6** Reads only; no new migration (uses #15a's `workflow.metrics`). Pagination reuses
  `repo::Page` + the `…PageDto` convention.

## 5. Task 0 — load-bearing measurement

1. **Route convention + authz:** the exact axum extractor/guard the sibling execution/log read
   routes use for workspace scoping + auth (the `/ws/{workspace}/…` pattern, the workspace
   extractor, the permission check), so the 6 metric routes match. The `…PageDto`/`Page` paging
   types + `MAX_PAGE_LIMIT`/`DEFAULT_PAGE_LIMIT`. How routes register (routes.rs:8460) + the route
   gate/count test that must be updated.
2. **Repo query pattern:** a sibling paged repo method (e.g. execution list, `repo.rs:1497`) to
   mirror — the `query`/`query_as` + `count(*)` + `Page` shape; the `workflow` schema qualifier;
   how a row maps to a struct.
3. **Kestra aggregation specifics:** the exact aggregation-function set `aggregateByFlowId` accepts,
   the `groupBy` bucket-derivation rule (window span → minute/hour/day/month), `date_trunc`
   usage, and the default window if `startDate` omitted. Confirm `date_trunc` + `GROUP BY 1` is
   valid against the `workflow.metrics` schema.
4. **NaN/Inf guard seam:** the `Metric` constructor signatures (`worker/metric.rs`) and the sql
   handler's call sites, so dropping a non-finite value is localized and does not break the one
   current emitter. Confirm `f64::is_finite`.
5. **Census-neutral + BASE:** confirm no task type / `property-treatment.json` change. Record BASE
   (`git rev-parse HEAD`).

## 6. Testing

- **find_by_execution:** seed metrics across two executions + tasks; assert the paged rows filter
  by execution, by `taskId`, by `taskRunId`; `total` correct; workspace isolation (another ws's
  rows never returned).
- **names/tasks:** `flow_metric_names`/`task_metric_names` return distinct sorted names;
  `tasks_with_metrics` returns distinct task ids incl. a renamed/deleted-task row.
- **aggregate:** seed a metric with known values across time buckets; assert `sum`/`avg`/`min`/`max`
  produce the right per-bucket values; the `groupBy` bucket auto-derives from the window; an unknown
  `aggregation` → 400; an unparseable date → 400; empty window → empty aggregations.
- **NaN/Inf guard:** `Metric::timer(Duration)`/`counter`/`gauge` with a non-finite value is dropped
  (not in `Outcome.metrics`) + a warn is logged; a finite value is kept.
- **Routes:** each of the 6 returns the expected shape with object-level authz (a caller holding
  `workflow:read` on one flow only is refused the others); a cross-workspace request is denied/empty.
- **Census unchanged:** `property_treatment` golden still passes.
- Scoped runs include `--test worker --test routes --test execution_timestamps`.

## 7. Divergences (to document in egret-data/docs)

- Routes are `/ws/{workspace}/metrics/…` (workspace-scoped) rather than Kestra's
  `/api/v1/{tenant}/metrics/…` (tenant-scoped) — same shape, egret's addressing.
- A non-finite metric value is dropped at emit (never stored) — egret-native robustness; Kestra
  stores whatever is emitted.
- The emission sweep (http/script/storage parity metrics) is a separate package; in #15b only the
  sql handler (from #15a) emits, so flows that use other tasks will have fewer metrics than Kestra
  until that package lands.
