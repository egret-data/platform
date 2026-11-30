# Workflow metrics foundation — package #15a design

**Status:** approved 2026-11-30. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#15a** — the first of roadmap item #15
(metrics). #15a = model + emit + store + persist + close the PurgeExecutions metrics loop.
**#15b** = query / aggregate repository + routes; **#15c** = UI. Each is a separate spec/plan.
**Base:** #14b (PR #925) is in CI; #15a touches `worker/mod.rs` (the `Outcome` struct) which #14b
also touched, so #15a **stacks off #14b HEAD `f45d0b5b0`** and rebases `--onto origin/main` once
#925 merges. The PR targets `main` (retargets as the stack settles).

## 1. Goal

Give egret workflows a metrics subsystem: a `RunnableTask` can **emit** metrics during its run,
they are **stored** per task-run, and PurgeExecutions **deletes and counts** them — closing the
`purgeMetric` no-op / `metricsCount = 0` deferral that #14a's PurgeExecutions carries. The query /
aggregate API and the UI are out of scope (#15b/#15c).

## 2. Measurement (Kestra `96893b589`)

### 2.1 Metric model

- `AbstractMetricEntry<T>` (`core/.../models/executions/metrics/AbstractMetricEntry.java`):
  `name` (String, required), `description` (String, nullable), `tags` (`Map<String,String>`),
  `timestamp` (`Instant`, defaults to now), `type` (the discriminator: `counter`/`gauge`/`timer`).
- `Counter extends AbstractMetricEntry<Double>` — `value: Double`, `TYPE = "counter"`,
  `Counter.of(name, value, tags...)`.
- `Gauge extends AbstractMetricEntry<Double>` — `value: Double`, `TYPE = "gauge"`.
- `Timer extends AbstractMetricEntry<Duration>` — `value: Duration`, `TYPE = "timer"`,
  `Timer.of(name, duration, tags...)`.
- `tags` are passed as an even-length `String[]` of `key, value, key, value…` and stored as a map.

### 2.2 Emit API

- `RunContext.metric(AbstractMetricEntry<T>) -> RunContext` (`RunContext.java:152`) appends to the
  context's metric list; `RunContext.metrics() -> List<AbstractMetricEntry<?>>` (`:150`) reads it.
  A `RunnableTask` calls `runContext.metric(Counter.of(...))` anywhere inside `run()`; the metrics
  are collected on the context and flushed with the task result.

### 2.3 Persisted form (`MetricEntry`)

`MetricEntry` columns: `tenantId, namespace, flowId, taskId, executionId, taskRunId, type, name,
value (Double), timestamp (Instant), tags (Map<String,String>)`. A `Timer`'s `Duration` value is
flattened to a `Double` by `computeValue(metricEntry)` (seconds). One row per emitted metric.

### 2.4 Purge

`MetricRepositoryInterface.purge(List<Execution>) -> Integer` deletes a set of executions' metric
rows and returns the count. PurgeExecutions sets `output.metricsCount = purgeResult.getMetricsCount()`
(`PurgeExecutions.java:154`); its `purgeMetric` toggle (`:103`, default true) gates whether metrics
are purged.

### 2.5 egret's current state (verified `path:line`)

- No metrics anywhere: no model, no table, no emit API. `worker::Outcome` (`worker/mod.rs:396`)
  carries `state, outputs, message, files` — no metrics.
- #14a PurgeExecutions hardcodes `"metricsCount": 0` (`worker/handlers/purge_executions.rs:123`)
  with a module-doc note "egret has no metrics subsystem" (`:39`); the `Deleted` struct
  (`worker/delete.rs:60`) counts `executions`/`files`/`detached`, no metrics.
- `apply_outcome_on` (`worker/claim.rs:3144`) persists an outcome in one fenced transaction:
  binds `outputs` (`:3183`) and indexes `files` (`crate::storage::index_task_files`, `:3210`).
  This is the seam metrics persistence joins.
- Last migration is `0246`; `0247` is free (#13–#14b were migration-free).

## 3. Architecture

### 3.1 Metric model — `crates/egret-workflow/src/worker/metric.rs` (new)

```rust
pub enum MetricKind { Counter, Gauge, Timer }   // serializes "counter"/"gauge"/"timer"

pub struct Metric {
    pub kind: MetricKind,
    pub name: String,
    pub value: f64,                 // Counter/Gauge: as given; Timer: Duration -> seconds f64
    pub tags: std::collections::BTreeMap<String, String>,
    pub timestamp: chrono::DateTime<chrono::Utc>,   // defaults to now at construction
}

impl Metric {
    pub fn counter(name: impl Into<String>, value: f64, tags: ...) -> Self;
    pub fn gauge(name: impl Into<String>, value: f64, tags: ...) -> Self;
    pub fn timer(name: impl Into<String>, value: std::time::Duration, tags: ...) -> Self; // -> as_secs_f64()
}
```

`tags` take an iterator of `(String, String)` pairs (egret-native; the Java even-array is a Java
ergonomics detail, not a wire contract). Timer flattens to seconds-`f64` to match Kestra's
`computeValue`.

### 3.2 Emit API — `Outcome.metrics: Vec<Metric>` (D1)

Add `pub metrics: Vec<Metric>` to `worker::Outcome` (`worker/mod.rs:396`). A handler builds a local
`Vec<Metric>` during `run()` and sets it on the `Outcome` it returns — mirroring `outputs`/`files`,
and covering success *and* failure outcomes (a task that emits then fails keeps its metrics). Every
existing handler's `Outcome` construction gets `metrics: vec![]` (or `Default`); only emitting
handlers fill it. (Chosen over a `TaskInput` metric sink for simplicity; a sink can be added later
if mid-run incremental emission is ever needed — §4 D1.)

### 3.3 Storage — migration `0247_workflow_metrics.sql` (new)

```sql
CREATE TABLE workflow.metrics (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id  uuid NOT NULL,
    execution_id  uuid NOT NULL REFERENCES workflow.executions(id) ON DELETE CASCADE,
    task_run_id   uuid NOT NULL,
    task_id       text NOT NULL,
    namespace     text NOT NULL,
    flow_key      text NOT NULL,
    type          text NOT NULL,          -- counter|gauge|timer
    name          text NOT NULL,
    value         double precision NOT NULL,
    tags          jsonb NOT NULL DEFAULT '{}'::jsonb,
    timestamp     timestamptz NOT NULL
);
CREATE INDEX metrics_ws_execution ON workflow.metrics (workspace_id, execution_id);
```

`ON DELETE CASCADE` on `execution_id` means deleting an execution row removes its metrics (the
purge path, §3.5). The `(workspace_id, execution_id)` index serves the cascade count and #15b's
by-execution query. Task 0 confirms the exact `executions` PK column and existing table conventions.

### 3.4 Persist — `apply_outcome_on` (`worker/claim.rs:3144`)

In the same fenced transaction that binds `outputs` and indexes `files`, insert one
`workflow.metrics` row per `outcome.metrics` entry, using the run's identity (`workspace_id`,
`execution_id`, `task_run_id`, `task_id`, `namespace`, `flow_key` — the same values the file index
uses). A run with no metrics inserts nothing (the common case). A multi-row insert (UNNEST or a
batched `INSERT … VALUES`) keeps it one statement.

### 3.5 Purge-wiring (closes the #14a loop)

- Add `pub metrics: i64` to the `Deleted` struct (`worker/delete.rs:60`). `delete_execution` counts
  the metric rows it is about to cascade-delete for the family (a `SELECT count(*)` over the
  family's `execution_id`s, like the `files` count at `delete.rs:255`) and returns it.
- **PurgeExecutions** (`worker/handlers/purge_executions.rs`): replace the hardcoded
  `metricsCount: 0` with the summed `d.metrics` across deleted families. Update the module-doc note
  (`:39`). The `purgeExecution:false && purgeMetric:true` path deletes metrics only for the matched
  executions (a metrics-only delete, mirroring the logs-only path) and counts them. `purgeMetric:false`
  deletes no metrics.
- Update the PurgeExecutions tests: the existing `metricsCount == 0` assertion becomes a real count
  (seed metrics on the purged executions, assert the count); add the metrics-only toggle test.

### 3.6 Proof emitter — the `sql` handler (D2)

Wire egret's `sql` handler (`worker/handlers/sql.rs`, package #4) to emit two parity-shaped metrics
on a successful query: a `Counter` `rows` (= row count returned/affected) and a `Timer`
`query.duration` (= wall-clock of the statement), tagged with the engine/datasource where cheap.
This proves emit → persist → purge end to end against an existing integration-tested handler. The
broader per-handler emission sweep (http response size, script line counts, storage file sizes) is
#15b, not #15a.

## 4. Decisions

- **D1** Emit via `Outcome.metrics: Vec<Metric>` (not a `TaskInput` sink). Simplest, mirrors
  `outputs`/`files`, persisted in the existing fenced transaction, covers failure outcomes. A sink
  for mid-run incremental emission is a future option, not needed now.
- **D2** Proof emitter = the `sql` handler (`rows` Counter + `query.duration` Timer). One real,
  already-tested handler proves the pipeline; the full per-handler sweep is #15b.
- **D3** Timer values are stored as seconds-`f64` (Kestra flattens `Duration`→`Double`).
- **D4** `workflow.metrics.execution_id` is `ON DELETE CASCADE`; the purge count is taken from the
  rows `delete_execution` cascades (added to `Deleted.metrics`), so PurgeExecutions reports a real
  `metricsCount`.
- **D5** No new task *type* → the property-treatment census does **not** move (#15a is census-neutral,
  unlike #14a/#14b). No `property-treatment.json` / README / `measure.rs` edit.
- **D6** Migration `0247` (new table). Not migration-free — Task 0 confirms the number is still free
  at implementation time and renumbers above main + open PRs if needed (migration numbers are a
  shared namespace).
- **D7** Query / aggregate (`findByExecution/Task/TaskRun`, `flowMetrics`, `aggregateByFlowId`) and
  the UI are #15b / #15c — #15a stores metrics but exposes no read API yet.

## 5. Task 0 — load-bearing measurement

1. **Outcome + persistence seam:** confirm the `Outcome` field list and that every handler + test
   constructs `Outcome` through a path that a new `metrics` field can default on (how many
   construction sites, is there a constructor/helper, or is it struct-literal everywhere — this
   decides whether a `#[derive(Default)]`/builder or an edit-every-site change is needed). Pin
   `apply_outcome_on`'s exact bind sites for outputs/files and the identity fields available there
   (workspace/execution/task_run/task_id/namespace/flow_key).
2. **Delete/count seam:** `delete_execution`'s family-id computation and the `files` count query
   (`delete.rs:255`) to mirror for a metrics count; the `Deleted` struct and all its construction
   sites; the metrics-only delete for the `purgeMetric && !purgeExecution` path.
3. **Migration:** confirm `0247` is free (vs main AND open PRs); the `workflow.executions` PK column
   name + the project's table/index conventions (gen_random_uuid availability, jsonb usage).
4. **sql handler:** where the `sql` handler knows its row count + timing, so the two metrics can be
   emitted without new query machinery; its existing integration-test harness.
5. **Census:** confirm #15a adds no task type and the census does not move (no property-treatment
   edit). Record BASE (`git rev-parse HEAD`).

## 6. Testing

- **Emit + persist:** a flow with a task that emits metrics → the `workflow.metrics` rows land with
  the right identity/type/name/value/tags/timestamp (unit/integration via the worker harness).
- **Timer flattening:** a `Metric::timer(Duration)` persists `value` as the expected seconds-`f64`.
- **Purge count:** seed metrics on executions, run PurgeExecutions → the metric rows are gone and
  `metricsCount` equals the number deleted; `purgeMetric:false` leaves them; `purgeExecution:false &
  purgeMetric:true` deletes metrics only and counts them.
- **Cascade:** deleting an execution row removes its metrics (the FK cascade).
- **sql proof:** a `sql` task run emits `rows` + `query.duration`, visible in `workflow.metrics`.
- **Census unchanged:** `property_treatment` golden still passes with no edit.
- Scoped runs include `--test worker --test routes --test execution_timestamps` (+ the sql handler's
  integration test).

## 7. Divergences (to document in egret-data/docs)

- Metrics are stored but not yet queryable via an API or UI (#15b/#15c) — Kestra exposes metrics in
  the UI; egret #15a only persists + purges them.
- Timer values are seconds-`f64` (as Kestra's persisted `Double`), not a `Duration` type.
- The emit API is `Outcome.metrics` (set at return) rather than a mid-run `runContext.metric()`
  sink; observable persisted result is the same.
- #15a emits parity metrics from the `sql` handler only; other handlers do not emit yet (#15b sweep).
