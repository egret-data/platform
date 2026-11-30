# Workflow metrics query/aggregate — package #15b Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A read API over `workflow.metrics` (from #15a): query a run's metrics; list a flow's/task's metric names and the tasks with metrics; aggregate a metric over a time window — the six Kestra metric routes, egret-pathed + workspace-scoped. Plus a NaN/Inf guard at emit.

**Architecture:** A metrics read repository (`metrics/repo.rs`) over `workflow.metrics`, all workspace-scoped; an `Aggregation` enum + a `date_trunc` bucketed aggregate query with an auto-derived bucket; six axum routes in `routes.rs` with the sibling execution-read authz; and a non-finite-value drop+warn in `worker/metric.rs`.

**Tech Stack:** Rust, axum, sqlx/Postgres, `serde`, `chrono`. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-feat-workflow-metrics-query`, rebased `--onto origin/main 67ca35eb6` atop **main `1bc7174a2`** (#15a PR #926 merged); BASE **`6d37165a8`**. The PR targets `main`.
- **Routes nest as `/ws/{workspace}/workflows/metrics/…`** (Task 0: a bare `/ws/{workspace}/metrics/…` fails the `feature_route_coverage` gate — first segment after the workspace must be a classified feature, `workflows`). Authz = `WsContext(ctx)` extractor + `egret_core::authz::require(&*st.pdp, &ctx, WF_READ)` (`WF_READ="workflow:read"`, routes.rs:126). Each route registered (routes.rs:8460) + added to utoipa `#[openapi]` (routes.rs:8849) with a distinct `operation_id`; keep `egret-server/tests/feature_route_coverage.rs` green. Page: `MAX_PAGE_LIMIT=200`, `DEFAULT_PAGE_LIMIT=50`; the PageDto field is **`rows`** (not `items`).
- **Reads only — NO new migration.** Uses #15a's `workflow.metrics`. If a migration seems needed, STOP and reconsider.
- **Census-neutral:** no new task type; do NOT touch `spec/schema/property-treatment.json` / README / `measure.rs`. If the `property_treatment` golden changes, something is wrong — stop.
- **No SQL injection:** the aggregation function and the `date_trunc` bucket unit come from a fixed code-chosen allow-list (an `Aggregation` enum + a bucket enum), NEVER interpolated from the request. Query params (aggregation, dates) are parsed into typed values; a bad value is a 400.
- All routes are workspace-scoped with the SAME authz as the sibling execution/log read routes (Task 0 pins the extractor/guard).
- Conventional Commits; `Closes #N` only in the PR description (no GitHub issue for the roadmap package — omit it, as #922–#926 did).
- Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets or scratch.
- **Subagent git is blocked here** (rtk-hook + worktree guard): implementers do NOT run `git add`/`commit` — they leave changes in the working tree and report the exact stage-by-path list + commit message; the CONTROLLER commits with `/usr/bin/git`.
- Before any push: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` both clean.
- Scoped test runs include `--test worker --test routes --test execution_timestamps`. Read the real `test result:` line — never a `| tail`'d exit code. Do NOT use `timeout` (not on macOS).
- Any user-visible feature updates `egret-data/docs` bilingually — combined follow-up docs PR (out of scope for this plan's tasks; tracked).

---

## File Structure

- `crates/egret-workflow/src/metrics/mod.rs` + `crates/egret-workflow/src/metrics/repo.rs` *(new)* — the read repository + `MetricRow`, `MetricPage`, `Aggregation`, `MetricAggregations`. (Or a `repo.rs` section if Task 0 finds that more idiomatic.)
- `crates/egret-workflow/src/routes.rs` *(modify)* — 6 routes + DTOs + registration.
- `crates/egret-workflow/src/worker/metric.rs` *(modify, Task 3)* — non-finite drop+warn.
- `crates/egret-workflow/tests/routes.rs` (or `tests/worker.rs`) *(modify)* — repo + route tests.

---

## Task 0: Load-bearing measurement

**Files:**
- Read: `routes.rs` (a sibling paged read route — executions/logs — its extractor, authz guard, `/ws/{workspace}/` pattern, `…PageDto`, route registration ~:8460, the route-count/gate test), `repo.rs` (a paged query method ~:1497 + `Page` + `MAX_PAGE_LIMIT`/`DEFAULT_PAGE_LIMIT` + a count(*) pattern), `worker/metric.rs` (constructors) + `worker/handlers/sql.rs` (the one emitter's call sites), migration `0247_workflow_metrics.sql` (columns), and the Kestra sources (MetricController, AbstractJdbcMetricRepository, MetricAggregations) for aggregation specifics.
- Write: `.superpowers/sdd/2026-11-30-workflow-metrics-query/measurement.md`.

**No production code.** Pin each with `path:line`:

- [ ] **Route convention + authz.** The exact extractor + authz guard a sibling workspace-scoped GET read route uses (workspace extractor, permission check), the `…PageDto { items, total, limit, offset }` type, `Page { limit, offset }`, `MAX_PAGE_LIMIT`/`DEFAULT_PAGE_LIMIT`, how `.route(...)` registration works (routes.rs:8460), and the route-count/gate test that enumerates routes (so new routes don't break it). Record the egret path shape to use for the 6 metric routes.
- [ ] **Repo query pattern.** A sibling paged repo method to mirror (`repo.rs:1497`-style): the `sqlx::query_as`/`query_scalar` + `Page` LIMIT/OFFSET + `count(*)` shape; the `workflow` schema qualifier; row→struct mapping; how `Option<…>` filters are expressed (a `WHERE ($x IS NULL OR col = $x)` idiom vs a macro). Confirm `jsonb` tags + `double precision` value map to Rust cleanly.
- [ ] **Kestra aggregation specifics.** From MetricController + AbstractJdbcMetricRepository + MetricAggregations: the EXACT set of aggregation functions `aggregateByFlowId` accepts (sum/avg/min/max/…); the `groupBy` bucket-derivation rule (window span → minute/hour/day/month thresholds); the default window if `startDate` omitted; the `MetricAggregations`/`MetricAggregation` field shapes. Confirm Postgres `date_trunc($unit, timestamp)` + `GROUP BY 1` works on `workflow.metrics` (unit from a fixed allow-list).
- [ ] **NaN/Inf guard seam.** The `Metric::counter/gauge/timer` signatures in `worker/metric.rs` and the sql handler's call sites (worker/handlers/sql.rs) — so a drop+warn of a non-finite value is localized to the constructor/emit path and does not break the one current emitter. Confirm `f64::is_finite`.
- [ ] **Census-neutral + BASE.** Confirm no task type / `property-treatment.json` change. Record BASE (`git rev-parse HEAD`, expect `67ca35eb6`).

**Deliverable:** `measurement.md`; a recorded BASE.

---

## Task 1: Query repository + DTOs + the 4 read routes

**Files:**
- Create: `crates/egret-workflow/src/metrics/{mod.rs,repo.rs}` (or a `repo.rs` section per Task 0)
- Modify: `crates/egret-workflow/src/routes.rs` (4 routes + DTOs + registration), `crates/egret-workflow/src/lib.rs` or `mod.rs` (`pub mod metrics;` if a new module)
- Test: `crates/egret-workflow/tests/routes.rs` (or worker.rs)

**Interfaces:**
- Produces: `metrics::repo::{MetricRow, MetricPage, find_by_execution, flow_metric_names, task_metric_names, tasks_with_metrics}`; DTOs `MetricRowDto`, `MetricPageDto`; 4 routes.
- Consumes (Task 0): the paged-route extractor/authz, `Page`/`…PageDto`, the repo query pattern.

- [ ] **Step 1: Failing repo test.** Seed `workflow.metrics` rows across two executions + tasks (+ a second workspace). Assert `find_by_execution(ws, exec, None, None, page)` returns only that exec's rows (workspace-isolated), `total` correct; `find_by_execution(.., Some(task_id), ..)` filters by task; `Some(task_run_id)` filters by run. `flow_metric_names`/`task_metric_names` return distinct sorted names; `tasks_with_metrics` returns distinct task ids.

```rust
#[sqlx::test(migrations = "./migrations")]
async fn metrics_query_filters_and_isolates(pool: PgPool) {
    seed_metrics(&pool).await; // ws1: exec A (task x: 2, task y: 1), exec B (task x: 1); ws2: exec C (1)
    let p = find_by_execution(&pool, ws1, exec_a, None, None, Page{limit:50,offset:0}).await.unwrap();
    assert_eq!(p.total, 3);
    assert!(find_by_execution(&pool, ws1, exec_c /* ws2's */, None, None, pg).await.unwrap().items.is_empty());
    assert_eq!(find_by_execution(&pool, ws1, exec_a, Some("x"), None, pg).await.unwrap().total, 2);
    assert_eq!(flow_metric_names(&pool, ws1, "ns", "flow").await.unwrap(), vec!["m1","m2"]);
    assert_eq!(tasks_with_metrics(&pool, ws1, "ns", "flow").await.unwrap(), vec!["x","y"]);
}
```

- [ ] **Step 2: Run — fails** (no module). `cargo test -p egret-workflow --test <bin> metrics_query_filters_and_isolates` → FAIL.
- [ ] **Step 3: Implement the repo** (`metrics/repo.rs`): the four methods, each workspace-scoped (`WHERE workspace_id = $1 …`), `find_by_execution` ordered `timestamp DESC` with `Page` LIMIT/OFFSET + a `count(*)`; `Option` filters via `($x IS NULL OR col = $x)` (or Task 0's idiom). `MetricRow` maps the columns.
- [ ] **Step 4: Run — passes.**
- [ ] **Step 5: The 4 read routes + DTOs.** In routes.rs, add (prefix **`/ws/{workspace}/workflows/metrics/…`** — Task 0): `GET …/executions/{execution}` (query taskId?/taskRunId?/limit?/offset? → `MetricPageDto` with field **`rows`**), `…/names/{namespace}/{flow}`, `…/names/{namespace}/{flow}/{taskId}`, `…/tasks/{namespace}/{flow}` (→ `Vec<String>`). Each uses the `WsContext(ctx)` extractor + `authz::require(&*st.pdp,&ctx,WF_READ)`. Register (routes.rs:8460) AND add to the utoipa `#[openapi]` (routes.rs:8849) with distinct `operation_id`; keep `egret-server/tests/feature_route_coverage.rs` green (run it). A route test per endpoint (happy path + cross-workspace denied/empty).
- [ ] **Step 6: Run the route tests + clippy.** `cargo test -p egret-workflow --test routes metrics`; `cargo clippy -p egret-workflow --all-targets -- -D warnings`.
- [ ] **Step 7: Report for commit (do NOT git).** Leave staged-by-path; report the path list + message `"feat(workflow): metrics read repository + query routes"` + trailer.

---

## Task 2: Aggregation + the 2 aggregate routes

**Files:**
- Modify: `crates/egret-workflow/src/metrics/repo.rs` (`Aggregation`, `MetricAggregations`, `aggregate`), `crates/egret-workflow/src/routes.rs` (2 routes + `MetricAggregationsDto`)
- Test: `crates/egret-workflow/tests/routes.rs`

**Interfaces:**
- Consumes: `workflow.metrics`; Task 0's aggregation-function set + bucket rule.
- Produces: `Aggregation` enum (sum/avg/min/max per Task 0) with `fn sql(&self) -> &'static str`; `MetricAggregations { group_by, aggregations: Vec<MetricAggregation{name,value,date}> }`; `aggregate(...)`; 2 routes + `MetricAggregationsDto`.

- [ ] **Step 1: Failing aggregate test.** Seed one metric `m` with values at known timestamps spanning ≥2 buckets, within a window whose span picks a known bucket unit. **DENSE/gap-filled result (Task 0):** assert the series has ONE entry per bucket across the whole window (including empty buckets as `value: 0.0`), present buckets carry the aggregated value; `Avg`/`Min`/`Max` likewise; task-scoped (`Some(task)`) filters; an out-of-window value is excluded.

```rust
#[sqlx::test(migrations = "./migrations")]
async fn metrics_aggregate_dense_buckets_and_functions(pool: PgPool) {
    // window spans exactly 3 buckets (e.g. 3 hours, span picks "hour"); m: 10@bkt0, 20@bkt0, 5@bkt2
    seed_timed_metric(&pool).await;
    let a = aggregate(&pool, ws, "ns", "flow", None, "m", start, end, Aggregation::Sum).await.unwrap();
    assert_eq!(a.group_by, "hour");
    assert_eq!(a.aggregations.len(), 3);           // DENSE: one per bucket across the window
    assert_eq!(a.aggregations[0].value, 30.0);     // bucket 0 present
    assert_eq!(a.aggregations[1].value, 0.0);      // bucket 1 EMPTY -> gap-filled 0.0
    assert_eq!(a.aggregations[2].value, 5.0);      // bucket 2 present
    let avg = aggregate(&pool, ws, "ns", "flow", None, "m", start, end, Aggregation::Avg).await.unwrap();
    assert_eq!(avg.aggregations[0].value, 15.0);
}
```

- [ ] **Step 2: Run — fails.**
- [ ] **Step 3: Implement `aggregate`.** The §3.2 SQL: `date_trunc($bucket, timestamp)` + `<AGG>(value)` + `GROUP BY 1 ORDER BY 1`, workspace + ns + flow (+ optional task) + name + `timestamp >= start AND timestamp <= end` (**both inclusive**). `$bucket` auto-derived from `end-start` per Task 0's Kestra rule (**>365d month / >180d week / >1d day / >6h hour / else minute**; a code-chosen unit from a fixed allow-list — NOT from the request; the `group_by` = the unit string). `<AGG>` from `Aggregation::sql()` (sum/avg/min/max). Default window if omitted = **now−30d..now**. **Then GAP-FILL in Rust (Kestra `fillDate`):** floor `start` to the bucket, walk `+1 unit` to `end`, emit one `MetricAggregation { date, value, name }` per bucket — the SQL value where present, else `value: 0.0` (match Kestra's per-bucket `name`: `null` for empty). NO `execution_kind` filter (egret has no such column). Map → `MetricAggregations { group_by, aggregations }`.
- [ ] **Step 4: Run — passes.**
- [ ] **Step 5: The 2 aggregate routes + DTO.** `GET /ws/{workspace}/workflows/metrics/aggregates/{namespace}/{flow}/{metric}` and `…/{taskId}/{metric}` (query `startDate?`/`endDate?`/`aggregation?`), parsing `aggregation` into the enum (unknown → 400) and the dates into `DateTime` (unparseable → 400); defaults = `sum`, now−30d..now. `WsContext`+`WF_READ` authz; register + utoipa `#[openapi]` + distinct `operation_id`; keep `feature_route_coverage` green. Route tests (incl. a 400 for a bad aggregation).
- [ ] **Step 6: Clippy; report for commit.** Message `"feat(workflow): metrics aggregation routes (date-bucketed)"` + trailer. Leave staged-by-path.

---

## Task 3: NaN/Inf guard + full gates

**Files:**
- Modify: `crates/egret-workflow/src/worker/metric.rs` (non-finite drop+warn) + its one caller `worker/handlers/sql.rs` if the signature changes
- Test: `crates/egret-workflow/tests/worker.rs` (or a lib test in metric.rs)

**Interfaces:**
- Consumes: `Metric` constructors (Task 0 seam).
- Produces: a `Metric::finite(self) -> Option<Metric>` adapter (drops a non-finite `value` + `warn!`); the 2 sql emit sites filter through it. The `Metric::*` constructors (return `Self`) are UNCHANGED.

- [ ] **Step 1: Failing test.** **Task 0: `Metric::counter/gauge/timer` return `Self` (not `Option`) and have 3 existing unit tests — do NOT change their signatures.** Add `Metric::finite(self) -> Option<Metric>` (`None` + `warn!(name, value)` when `!self.value.is_finite()`, else `Some(self)`) and filter at the emit sites. Test the adapter:

```rust
#[test] fn non_finite_metric_is_dropped() {
    assert!(Metric::counter("x", f64::NAN, std::iter::empty()).finite().is_none());
    assert!(Metric::counter("x", f64::INFINITY, std::iter::empty()).finite().is_none());
    assert!(Metric::counter("x", 1.0, std::iter::empty()).finite().is_some());
}
```

- [ ] **Step 2: Run — fails.**
- [ ] **Step 3: Implement** `Metric::finite()` (drop + `warn!(name, value)`), and update the **2 sql emit sites (`sql.rs:465/468`)** to `if let Some(m) = Metric::counter(...).finite() { outcome.metrics.push(m); }` so finite metrics still emit (the sql Task-1-era emit test must still pass). The 3 existing `metric.rs` ctor tests stay unchanged (no signature change).
- [ ] **Step 4: Run — passes.**
- [ ] **Step 5: Full gates.**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
cargo test -p egret-workflow --lib property_treatment   # MUST pass UNCHANGED (census-neutral)
cargo test -p egret-workflow --lib worker::handlers::sql # the emitter still emits finite metrics
```

- [ ] **Step 6: Report for commit.** Message `"feat(workflow): drop non-finite metric values at emit (package #15b)"` + trailer. Leave staged-by-path.

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0. §3.1 query repo + §3.3 (4 read routes) → Task 1. §3.2 aggregation + §3.3 (2 aggregate routes) → Task 2. §3.4 NaN/Inf guard → Task 3. §4 decisions D1-D6 → Global Constraints + tasks. §6 testing → per-task tests. §7 divergences → docs follow-up.

**Placeholder scan:** the repo/route/aggregate seams are named by `path:line` and are Task 0's deliverable; the SQL + test code are concrete. The deferred specifics (exact Kestra aggregation set + bucket thresholds + the egret authz extractor + the Metric constructor's return shape) are named Task 0 items, not vague gaps.

**Type consistency:** `MetricRow`/`MetricPage`/`Aggregation`/`MetricAggregations` are used identically across Tasks 1-2; `MetricPageDto`/`MetricAggregationsDto` are the route shapes. No census move (D5) — no `property-treatment.json` edit in any task; Task 3 re-asserts the golden unchanged. No new migration (D6).
