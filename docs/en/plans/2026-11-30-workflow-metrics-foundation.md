# Workflow metrics foundation — package #15a Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A workflow metrics subsystem: a task emits metrics (`Outcome.metrics`), they persist to a new `workflow.metrics` table, and PurgeExecutions deletes + counts them — closing the #14a `metricsCount = 0` deferral. The `sql` handler emits proof metrics. Query/aggregate/UI are #15b/#15c.

**Architecture:** A `Metric` model (`worker/metric.rs`); a `metrics: Vec<Metric>` field on `worker::Outcome` that handlers fill; a migration `0247_workflow_metrics`; persistence in the existing fenced `apply_outcome_on` transaction; purge wiring via a new `Deleted.metrics` count; and the `sql` handler as the proof emitter.

**Tech Stack:** Rust, sqlx/Postgres, axum, `serde`, `chrono`. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-feat-workflow-metrics`, rebased `--onto origin/main f45d0b5b0` atop **main `68a7e8602`** (#14b PR #925 merged); BASE **`dcf8a2a76`**. The PR targets `main`.
- Migration **0247** (new `workflow.metrics` table) — Task 0 confirmed free (local + origin/main + all fetched remote branches). The FK is **composite** `(execution_id, workspace_id) → workflow.executions(id, workspace_id) ON DELETE CASCADE` (matching sibling `execution_files`, migration 0166); the index is `workflow_metrics_ws_execution_idx`.
- **Census-neutral:** #15a adds no new task type, so `spec/schema/property-treatment.json`, its README, and `measure.rs` are NOT touched. If the `property_treatment` golden changes, something is wrong — stop.
- Conventional Commits; `Closes #N` only in the PR description (no GitHub issue for the roadmap package — omit it, as #922–#925 did).
- Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets or scratch.
- Before any push: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` both clean (a `cargo check` alone does NOT run clippy).
- Scoped test runs include `--test worker --test routes --test execution_timestamps`, plus the `sql` handler's integration test for Task 3. Read the real `test result:` line — never a `| tail`'d exit code. Do NOT use `timeout` (not on macOS).
- Any user-visible feature updates `egret-data/docs` bilingually — combined follow-up docs PR (out of scope for this plan's tasks; tracked).

---

## File Structure

- `crates/egret-workflow/src/worker/metric.rs` *(new)* — `Metric`, `MetricKind`, constructors.
- `crates/egret-workflow/src/worker/mod.rs` *(modify)* — `pub mod metric;`; add `metrics: Vec<Metric>` to `Outcome`.
- `migrations/0247_workflow_metrics.sql` *(new)* — the `workflow.metrics` table + index.
- `crates/egret-workflow/src/worker/claim.rs` *(modify)* — persist `outcome.metrics` in `apply_outcome_on`.
- `crates/egret-workflow/src/worker/delete.rs` *(modify)* — `Deleted.metrics` + count the cascaded metric rows.
- `crates/egret-workflow/src/worker/handlers/purge_executions.rs` *(modify)* — real `metricsCount` + `purgeMetric` toggle.
- `crates/egret-workflow/src/worker/handlers/sql.rs` *(modify, Task 3)* — emit `rows` + `query.duration`.
- `crates/egret-workflow/tests/worker.rs` *(modify)* — emit/persist/purge tests.

---

## Task 0: Load-bearing measurement

**Files:**
- Read: `worker/mod.rs` (`Outcome`), `worker/claim.rs:3144-3215` (`apply_outcome_on` binds), `worker/delete.rs:60-71,:250-306` (`Deleted` + the `files` count + family ids), `worker/handlers/purge_executions.rs` (the `metricsCount: 0` site + toggle paths), `worker/handlers/sql.rs` (row count + timing), the `migrations/` dir, an existing migration for table/index conventions, and how `index_task_files` builds its rows (the identity fields).
- Write: `.superpowers/sdd/2026-11-30-workflow-metrics-foundation/measurement.md`.

**No production code.** Pin each with `path:line`:

- [ ] **Outcome construction surface.** The exact `Outcome` field list. Count the construction sites across src + tests (grep `Outcome {` / `Outcome::`). Decide the lowest-churn way to add a `metrics` field: a `#[derive(Default)]` + `..Default::default()` already in use? a constructor/helper (`Outcome::succeeded`, `Outcome::failed_with`)? or struct-literal everywhere (then every site needs `metrics: vec![]`). Record which, and list the helper fns that must set it.
- [ ] **Persistence seam.** `apply_outcome_on`'s exact statement binding `outputs` (claim.rs:3183) and the `index_task_files` call (:3210); the identity values available there (workspace_id, execution_id, task_run_id, task_id, namespace, flow_key) and where each comes from. Confirm a multi-row metrics INSERT can run in the SAME transaction/`conn`.
- [ ] **Delete/count seam.** `delete_execution`'s family-id set; the `files` count query shape (delete.rs:255) to mirror; the `Deleted` struct + EVERY construction site (delete.rs:305 + any others); the metrics-only delete for `purgeMetric && !purgeExecution` (how the logs-only path is written in purge_executions.rs).
- [ ] **Migration.** Confirm `0247` is the next free number vs `main` AND open PRs (`git log origin/main -- migrations | head`; check PR #925's branch). The `workflow.executions` PK column name. Whether `gen_random_uuid()` / `jsonb` are already used in this schema (grep existing migrations). The project's index-naming convention.
- [ ] **sql handler.** Where `worker/handlers/sql.rs` knows the rows affected/returned and the statement wall-clock, so `rows` Counter + `query.duration` Timer can be emitted with no new query machinery. Its integration-test harness (does it need a live engine, or is there a mock/sqlite path?).
- [ ] **Census-neutral + BASE.** Confirm no task type is added, so `property-treatment.json` does not move. Record BASE (`git rev-parse HEAD`, expect `f45d0b5b0`).

**Deliverable:** `measurement.md`; a recorded BASE; the Outcome-field-addition strategy.

---

## Task 1: Metric model + Outcome field + storage + persist

**Files:**
- Create: `crates/egret-workflow/src/worker/metric.rs`, `migrations/0247_workflow_metrics.sql`
- Modify: `worker/mod.rs` (`pub mod metric;` + `Outcome.metrics`), `worker/claim.rs` (persist), every `Outcome` construction site that needs the new field (per Task 0)
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Produces: `worker::metric::{Metric, MetricKind}` with `Metric::counter/gauge/timer`; `Outcome.metrics: Vec<Metric>`; a `workflow.metrics` table; persistence of `outcome.metrics` in `apply_outcome_on`.
- Consumes (Task 0): the `Outcome` field-addition strategy; `apply_outcome_on`'s bind seam + identity fields.

- [ ] **Step 1: Write `metric.rs` + its unit tests.**

```rust
// MetricKind serializes to "counter"/"gauge"/"timer"; Metric::timer flattens Duration -> as_secs_f64().
#[test] fn timer_value_is_seconds() {
    let m = Metric::timer("query.duration", std::time::Duration::from_millis(1500), []);
    assert_eq!(m.kind, MetricKind::Timer);
    assert!((m.value - 1.5).abs() < 1e-9);
}
#[test] fn counter_keeps_value_and_tags() {
    let m = Metric::counter("rows", 42.0, [("engine".into(), "trino".into())]);
    assert_eq!(m.value, 42.0);
    assert_eq!(m.tags.get("engine").unwrap(), "trino");
}
```

- [ ] **Step 2: Run them — pass.** `cargo test -p egret-workflow --lib metric`.

- [ ] **Step 3: Add `metrics` to `Outcome` + the migration.** Add `pub metrics: Vec<Metric>` to `Outcome` (worker/mod.rs); update every construction site per Task 0 (prefer a `Default` or the shared constructors so emitting handlers opt in and the rest default to `vec![]`). Write `migrations/0247_workflow_metrics.sql` (the §3.3 table + index).

- [ ] **Step 4: Failing persist test.**

```rust
#[sqlx::test(migrations = "./migrations")]
async fn task_metrics_persist(pool: PgPool) {
    // Run a flow whose task returns an Outcome with two metrics (use a test handler or a
    // handler that emits). Assert workflow.metrics has 2 rows for the run with the right
    // execution_id/task_run_id/task_id/type/name/value/tags, and a timer stored as seconds.
    let run = run_flow(&pool, METRIC_EMIT_FLOW).await;
    let rows = metrics_of(&pool, run.execution_id).await;
    assert_eq!(rows.len(), 2);
    // assert one counter rows=.. and one timer in seconds
}
```

- [ ] **Step 5: Run it — fails** (no persistence yet): `cargo test -p egret-workflow --test worker task_metrics_persist` → FAIL.

- [ ] **Step 6: Persist in `apply_outcome_on`.** In the fenced transaction beside the `outputs` bind + `index_task_files`, insert one `workflow.metrics` row per `outcome.metrics` (a batched multi-row INSERT / UNNEST), using the run identity. **Task 0 correction:** `workspace_id`/`execution_id`/`task_run_id` (= `claimed.id`)/`task_id` are direct on `Claimed`, but `namespace`/`flow_key` are NOT scalar there — derive them from the flow source via `Surface::load(conn, &ctx).flow()` (`.namespace`/`.id`), the pattern at `claim.rs:3055/3061`. A no-metrics outcome inserts nothing.

- [ ] **Step 7: Run it — passes.** Same command → PASS. Add a cascade test (delete the execution row → its metrics are gone).

- [ ] **Step 8: Clippy + commit.**

```bash
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/metric.rs crates/egret-workflow/src/worker/mod.rs \
        migrations/0247_workflow_metrics.sql crates/egret-workflow/src/worker/claim.rs \
        <other Outcome-construction files per Task 0> crates/egret-workflow/tests/worker.rs
git commit -m "feat(workflow): metric model + Outcome.metrics + workflow.metrics storage

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 2: Purge-wiring — real metricsCount

**Files:**
- Modify: `worker/delete.rs` (`Deleted.metrics` + count), `worker/handlers/purge_executions.rs` (metricsCount + purgeMetric toggle + module doc)
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes: `workflow.metrics` (Task 1); the `Deleted` struct + `delete_execution` family ids (Task 0).
- Produces: `Deleted.metrics: i64`; a real `metricsCount` on PurgeExecutions; a metrics-only delete for `purgeMetric && !purgeExecution`.

- [ ] **Step 1: Failing test — purge counts metrics.**

```rust
#[sqlx::test(migrations = "./migrations")]
async fn purge_executions_counts_and_deletes_metrics(pool: PgPool) {
    // Seed two ended executions each with N metric rows (insert into workflow.metrics).
    // Run PurgeExecutions (purge all). Assert metricsCount == 2*N and the rows are gone.
    let run = run_flow(&pool, PURGE_ALL_FLOW).await;
    assert_eq!(output_int(&run, "purge", "metricsCount"), 2 * N);
    assert_eq!(metric_row_count(&pool).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn purge_metric_only_keeps_execution(pool: PgPool) {
    // purgeExecution:false, purgeMetric:true -> metrics gone, execution row kept, metricsCount == N.
}
```

- [ ] **Step 2: Run — fails** (metricsCount still 0). `cargo test -p egret-workflow --test worker purge_executions_counts_and_deletes_metrics` → FAIL.

- [ ] **Step 3: Implement.** Add `metrics: i64` to `Deleted` (Task 0: exactly ONE construction site, delete.rs:301 → 2 edits); `delete_execution` counts the family's `workflow.metrics` rows (mirror the `files` count at delete.rs:254-262) — they cascade on the row delete. **Task 0 correction:** `purgeMetric` is currently rendered-then-DISCARDED (purge_executions.rs:190) and the Spec has NO `purge_metric` field — ADD one (default true, like the other toggles) and read it. In purge_executions.rs: sum `d.metrics` into `metricsCount` (replace the `0` at :123, in `Counts::output` / the struct at :108), update the module-doc note (:39-41). **Cascade semantic (D8):** on `purgeExecution:true` the FK cascade ALWAYS deletes metrics — `purgeMetric` there gates only the COUNT; on `purgeExecution:false && purgeMetric:true` do a metrics-only delete (mirror logs-only) + count; `purgeMetric:false` on that path deletes/counts no metrics.

- [ ] **Step 4: Run — passes.** Same commands → PASS. Update the existing `purge_executions_*` `metricsCount == 0` assertion to the real count.

- [ ] **Step 5: Clippy + commit.**

```bash
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/delete.rs crates/egret-workflow/src/worker/handlers/purge_executions.rs \
        crates/egret-workflow/tests/worker.rs
git commit -m "feat(workflow): PurgeExecutions counts and deletes metrics (close #14a metricsCount loop)

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 3: Proof emitter — the sql handler

**Files:**
- Modify: `crates/egret-workflow/src/worker/handlers/sql.rs`
- Test: `crates/egret-workflow/tests/worker.rs` (or the sql handler's integration test)

**Interfaces:**
- Consumes: `Metric::counter`/`Metric::timer` (Task 1); the sql handler's row count + timing (Task 0).
- Produces: a `sql` task that emits a `rows` Counter + a `query.duration` Timer into its `Outcome.metrics`.

- [ ] **Step 1: Failing test.** A `sql` task run → assert it emits a `rows` counter (= the row count) and a `query.duration` timer. **Task 0:** the sql test harness uses a **stub `QueryExecPort`** (sql.rs:962, tests/sql_served.rs) — NO live engine — so assert on the emitted `Outcome.metrics` directly (not live-gated, no DB-persisted assertion needed here; persistence is already covered by Task 1).

- [ ] **Step 2: Run — fails.** FAIL (no metrics emitted).

- [ ] **Step 3: Implement.** In `sql.rs`: row count = `result.rows.len()` (sql.rs:449); **timing is NOT measured yet** — wrap the `execute_as_with_params` call (sql.rs:432-442) with `Instant::now()` / `.elapsed()`. Push `Metric::counter("rows", n, tags)` and `Metric::timer("query.duration", elapsed, tags)` onto the `Outcome.metrics` (tag with the engine/datasource where cheap).

- [ ] **Step 4: Run — passes.** Same command → PASS.

- [ ] **Step 5: Full gates + commit.**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
cargo test -p egret-workflow --lib property_treatment    # must still pass UNCHANGED (census-neutral)
git add crates/egret-workflow/src/worker/handlers/sql.rs crates/egret-workflow/tests/worker.rs
git commit -m "feat(workflow): sql handler emits rows + query.duration metrics (package #15a proof)

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0. §3.1 model + §3.2 Outcome field + §3.3 storage + §3.4 persist → Task 1. §3.5 purge-wiring → Task 2. §3.6 sql proof → Task 3. §4 decisions D1-D7 → Global Constraints + the tasks. §6 testing → per-task tests. §7 divergences → docs follow-up.

**Placeholder scan:** the persistence + delete seams are named by `path:line` and are Task 0's deliverable; the `metrics.rs` code + migration SQL are concrete. The one deferred detail (the exact set of `Outcome` construction sites; whether the sql test needs a live engine) is a named Task 0 item.

**Type consistency:** `Metric`/`MetricKind`, `Outcome.metrics: Vec<Metric>`, `Deleted.metrics: i64` are used identically across tasks. No census move (D5) — no `property-treatment.json` edit in any task, and Task 3 re-asserts the golden is unchanged.
