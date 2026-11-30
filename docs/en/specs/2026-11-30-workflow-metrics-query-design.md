# Workflow metrics query/aggregate — package #15b design

**Status:** approved 2026-11-30. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#15b** — the read API of roadmap item #15
(metrics). #15a (emit + store + purge) is PR #926. **#15c** = UI. The per-handler **emission
sweep** (http/script/storage emit parity metrics) is carved to its own later package, not #15b.
**Base:** #15b reads the `workflow.metrics` table that #15a created (migration 0247), which is NOT
yet on `main` (PR #926 in CI), so #15b **stacks off #15a HEAD `67ca35eb6`** and rebases
`--onto origin/main` once #926 merges. The PR targets `main`.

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
  AND timestamp >= $start AND timestamp < $end
GROUP BY 1 ORDER BY 1;
```

- `<AGG>` comes from the `Aggregation` enum's fixed SQL (`sum`/`avg`/`min`/`max`) — bound by
  code path, not string-concatenated from the request.
- `$bucket` (the `groupBy`) is **auto-derived from the window span** `[start, end]`, mirroring
  Kestra's rule (D2) — Task 0 pins the exact thresholds (e.g. ≤ a day → hour; ≤ a month → day;
  else month). `date_trunc`'s unit is one of a fixed allow-list of strings, chosen by code.
- Result → `MetricAggregations { group_by: <bucket>, aggregations: [{ name: <metric>, value, date }] }`.
- Empty window → `{ group_by, aggregations: [] }`.

### 3.3 Routes (`routes.rs`, 6, workspace-scoped under `/ws/{workspace}/`)

Mirror the Kestra six, under egret's prefix + its execution-read authz (Task 0 pins the exact
guard/extractor the sibling execution/log routes use):

- `GET /ws/{workspace}/metrics/executions/{execution}` (query `taskId?`, `taskRunId?`, `limit?`,
  `offset?`) → `MetricPageDto`.
- `GET /ws/{workspace}/metrics/names/{namespace}/{flow}` → `Vec<String>`.
- `GET /ws/{workspace}/metrics/names/{namespace}/{flow}/{taskId}` → `Vec<String>`.
- `GET /ws/{workspace}/metrics/tasks/{namespace}/{flow}` → `Vec<String>`.
- `GET /ws/{workspace}/metrics/aggregates/{namespace}/{flow}/{metric}` (query `startDate`,
  `endDate`, `aggregation`) → `MetricAggregationsDto`.
- `GET /ws/{workspace}/metrics/aggregates/{namespace}/{flow}/{taskId}/{metric}` →
  `MetricAggregationsDto`.

DTOs: `MetricRowDto` (row), `MetricPageDto { items, total, limit, offset }`,
`MetricAggregationsDto { group_by, aggregations: [{ name, value, date }] }`. `aggregation` and the
dates are validated (unknown aggregation / unparseable date → 400); `endDate` required, `startDate`
optional (default a sensible window, Task 0 checks Kestra's default). The exact egret path shape is
Task 0's to confirm against sibling routes; the above mirrors Kestra under the `/ws/{workspace}/`
prefix.

### 3.4 NaN/Inf guard (the #15a follow-up, D3)

In `worker/metric.rs`, the `Metric` constructors **drop a non-finite value with a `warn!`** (D3):
if `value.is_finite()` is false, the constructor returns `None` (or the emit helper skips it and
logs), so a NaN/Inf Counter/Gauge/Timer never reaches `Outcome.metrics` and never persists —
keeping aggregates (`avg`/`sum`) finite. Chosen over clamp-to-0 (dropping a bad emit is less
misleading than inventing a 0). This changes the constructor signature or adds a checked path;
Task 0 pins how the sql handler (the one current emitter) calls them so the change is localized.

### 3.5 Reconcile

Census-neutral (no task type). The read routes are new API surface — update the OpenAPI/route
registration and any route-count gate test. No `property-treatment.json` move.

## 4. Decisions

- **D1** #15b = read API only (query methods + aggregate + 6 routes) + the NaN/Inf guard. The
  per-handler emission sweep is a separate later package (orthogonal — it touches handlers, not the
  query layer; #15a already proved emission with the sql handler). UI is #15c.
- **D2** Aggregation `groupBy` bucket is **auto-derived from the window span** (mirroring Kestra),
  not an explicit query param. Task 0 pins Kestra's exact thresholds + aggregation-function set.
- **D3** A non-finite metric value is **dropped with a `warn!`** at construction/emit (not clamped,
  not persisted) — so aggregates stay finite.
- **D4** All routes are workspace-scoped with the same authz as the sibling execution/log read
  routes; `namespace`/`flow` map to the `namespace`/`flow_key` columns. Aggregation/date query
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
- **Routes:** each of the 6 returns the expected shape with workspace authz; a cross-workspace
  request is denied/empty.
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
