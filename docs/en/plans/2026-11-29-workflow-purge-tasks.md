# Workflow purge tasks (PurgeExecutions / PurgeStorage / PurgeFlows) — package #14a Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Honour three refused task types — `PurgeExecutions`, `PurgeStorage`, `PurgeFlows` — as `RunnableTask` handlers that purge executions/storage/flow-revisions and return deletion counts.

**Architecture:** Three new handlers under `worker/handlers/`, each registered with the standard new-task-type footprint, each wrapping existing egret delete/prune/filter primitives (no new deletion machinery). The census moves once, in the reconcile task.

**Tech Stack:** Rust, sqlx/Postgres, axum, `serde_json`, `chrono`. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-feat+workflow-purge-tasks`, rebased `--onto origin/main c77de6460` atop **`main`** (BASE `57ae8c7b9`; #13 PR #922 + #13b PR #923 are merged). The PR targets the default branch (`main`).
- **Migration-free** (confirmed by Task 0). All work is DML on existing tables + file store; no schema change. (PurgeFlows's keep-latest-N DELETE and PurgeStorage's file-store scan are *not* migrations.)
- **Census moves ONLY in Task 4.** Handler tasks (1-3) do not touch `spec/keys.rs`, `spec/schema/measure.rs`, `spec/schema/property-treatment.json`.
- Reuse existing primitives where they exist: `worker::delete::delete_execution`, `logs::repo::delete_for_execution`, `bulk::resolve_ids_by_query`, `execution_filter`/`ExecutionFilter`. **Task 0 proved two are missing:** PurgeStorage builds a new `FileStore`-listing scan (no SQL — file store only; `storage/prune.rs` does NOT have a namespace/flow + last-modified + dry-run scan), and PurgeFlows adds new keep-latest-N DML over `workflow.flow_versions` (D9 — `repo::purge` hard-deletes a trashed flow, which is a different operation). Both exceptions are explicitly permitted (the constraint allowed new SQL once Task 0 proved a primitive missing).
- **PurgeFlows semantics (D9, user decision 2026-11-30):** true Kestra parity — prune old `flow_versions` keeping the latest `keepAmount` (default 1), never deleting the live revision. NOT "purge trashed flows". Output `size: Long` = revisions deleted.
- `purgeMetric` is a **no-op** (egret has no metrics subsystem → #15); `metricsCount` is always 0.
- A **non-terminated** execution in range is **skipped** (a `DeleteRefused`), never an error.
- Every new task type is registered in all places of the new-task-type footprint (Task 0 enumerates them).
- Conventional Commits; `Closes #N` only in the PR description.
- Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets or scratch.
- Before any push: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` both clean (a `cargo check` alone does NOT run clippy).
- Scoped test runs include `--test worker --test routes --test execution_timestamps`.
- Any user-visible feature/config change updates `egret-data/docs` bilingually (Task 4).

---

## File Structure

- `crates/egret-workflow/src/worker/handlers/purge_executions.rs` *(new)* — PurgeExecutions handler: render filter, resolve ids, batch, map toggles onto delete primitives, sum counts.
- `crates/egret-workflow/src/worker/handlers/purge_storage.rs` *(new)* — PurgeStorage handler: own `FileStore`-listing scan by namespace/flow + last-modified window, dry-run or delete.
- `crates/egret-workflow/src/worker/handlers/purge_flows.rs` *(new)* — PurgeFlows handler: prune old `flow_versions` keeping latest `keepAmount` (keep-latest-N DML; never the live revision).
- `crates/egret-workflow/src/worker/handlers/mod.rs` + the registry/dispatch + schema allow-list *(modify)* — register the three types (the 7-place footprint from Task 0).
- `crates/egret-workflow/src/spec/schema/{property-treatment.json,README.md}` *(modify, Task 4 only)* — refused → honoured; recount.
- `crates/egret-workflow/tests/worker.rs` *(modify)* — integration tests per type.
- `egret-data/docs/.../*` *(modify, Task 4)* — bilingual docs.

---

## Task 0: Load-bearing measurement

**Files:**
- Read: `worker/delete.rs`, `logs/repo.rs`, `bulk.rs`, `routes.rs` (`execution_filter`, `ExecutionFilter`, bulk delete), `storage/prune.rs`, `repo.rs` (`purge`), `worker/handlers/mod.rs`, `worker/registry.rs`, `spec/registry.rs`, `spec/validate.rs`, `spec/schema/property-treatment.json`, and an existing handler (e.g. `worker/handlers/purge_logs.rs`) as the registration template.
- Write: `.superpowers/sdd/2026-11-29-workflow-purge-tasks/measurement.md`.

**No production code.** Pin each with `path:line`:

- [ ] **Delete primitives.** Exact signatures + workspace-scoping of `worker::delete::delete_execution`, `DeleteRequest { workspace, id, delete_storage }`, `Deleted { executions, files, detached, .. }`, `DeleteRefused` variants, and `logs::repo::delete_for_execution`. Record how a `DeleteRefused` (non-terminated) is distinguished so the handler can skip it.
- [ ] **Files-only primitive.** For `!purgeExecution && purgeStorage`, pin the primitive to delete an execution's files while keeping the row (`delete.rs:406 delete_prefix` — expose it if private, or record the exposed equivalent and the `FileStore`/prefix it needs).
- [ ] **Filter → ids.** `bulk::resolve_ids_by_query` signature; `execution_filter`/`ExecutionFilter` fields (namespace, flowId, start/end date range, states) and how a rendered date string becomes a filter bound. Confirm `endDate` is required and `startDate`/`states` optional.
- [ ] **Storage scan.** The `storage/prune.rs` primitive to enumerate execution storage files by namespace/flow in a last-modified window, and how a dry-run counts without deleting.
- [ ] **Flow revisions.** How soft-deleted flow revisions in a namespace are enumerated to feed `repo::purge(ws, id)`.
- [ ] **7-place footprint.** List every place a new runnable task type is registered, using an existing handler (e.g. `purge_logs`) as the template: handler module, `worker/handlers/mod.rs` dispatch, `worker/registry.rs`, `spec/registry.rs`, schema allow-list, census row, and any plugin-catalog entry. Record the exact edit each needs.
- [ ] **Census + migration.** Post-#13b census baseline; where `PurgeExecutions`/`PurgeStorage`/`PurgeFlows` appear today (expected: only `kestra-flow-schema.json`, refused as `unknown_task_type`); the refused → honoured lift; migration verdict (expect free). Record BASE (`git rev-parse HEAD`, expected `c77de6460`).

**Deliverable:** a findings file every later task acts on; a recorded BASE.

---

## Task 1: PurgeExecutions handler

**Files:**
- Create: `crates/egret-workflow/src/worker/handlers/purge_executions.rs`
- Modify: `crates/egret-workflow/src/worker/handlers/mod.rs` (declare + dispatch), the registry files from Task 0 **except** the census (census is Task 4). Register the type as honoured-runnable so the handler is reached; the census regeneration is Task 4.
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes (Task 0 signatures): `worker::delete::{delete_execution, DeleteRequest, Deleted, DeleteRefused}`; `logs::repo::delete_for_execution`; `bulk::resolve_ids_by_query`; `execution_filter`/`ExecutionFilter`; the files-only primitive; the handler-registration pattern.
- Produces: a `PurgeExecutions` task that, given `{namespace?, flowId?, startDate?, endDate, states?, purgeExecution=true, purgeLog=true, purgeMetric=true, purgeStorage=true, batchSize=100}`, deletes matching executions in batches and outputs `{ executionsCount, taskOutputsCount, logsCount, storagesCount, metricsCount }`.

- [ ] **Step 1: Write the failing test — full purge.** In `tests/worker.rs` (use the existing worker-test harness; match its helper names):

```rust
#[sqlx::test(migrations = "./migrations")]
async fn purge_executions_deletes_matching(pool: PgPool) {
    // Seed two ended executions in flow A (in the date window) and one in flow B
    // (outside the filter). Run a flow with a PurgeExecutions task:
    //   endDate: <after the two>, flowId: A, purge* all true.
    // Assert: the two A executions are gone, B remains, and
    //   output.executionsCount == 2, output.metricsCount == 0.
    let run = run_flow(&pool, PURGE_EXECUTIONS_FLOW).await;
    assert_eq!(output_int(&run, "purge", "executionsCount"), 2);
    assert_eq!(output_int(&run, "purge", "metricsCount"), 0);
    assert!(execution_exists(&pool, exec_b).await);
}
```

- [ ] **Step 2: Run it — fails.** `cargo test -p egret-workflow --test worker purge_executions_deletes_matching` → FAIL (type refused as `unknown_task_type`).

- [ ] **Step 3: Register the type + handler skeleton.** Add `purge_executions.rs` and register it in the Task-0 footprint places (not the census). Handler surface mirrors an existing handler (e.g. `purge_logs.rs`): a `run(ctx, spec) -> Result<Output>`. Deserialize the fields; render each `Property`.

- [ ] **Step 4: Implement the batch purge.**

```rust
// Pseudocode anchored on real primitives; match Task 0's exact signatures.
let filter = build_execution_filter(ns, flow_id, start_date, end_date, states)?;
let ids = bulk::resolve_ids_by_query(&executions, ws, &filter).await?;
let (mut execs, mut outs, mut logs_c, mut files_c) = (0u64, 0u64, 0u64, 0i64);
for chunk in ids.chunks(batch_size) {
    for &id in chunk {
        if purge_execution {
            match worker::delete::delete_execution(
                pool, fs.as_ref(),
                DeleteRequest { workspace: ws, id, delete_storage: purge_storage },
            ).await? {
                Ok(d) => { execs += d.executions; files_c += d.files; outs += /* task_runs removed, per Task 0 */; }
                Err(DeleteRefused::/* non-terminated */ ..) => { /* skip, not counted */ }
                Err(other) => return Err(/* genuine error */),
            }
        } else {
            if purge_log { logs_c += logs::repo::delete_for_execution(pool, ws, id).await?; }
            if purge_storage { files_c += delete_execution_files_only(fs, id).await?; }
        }
    }
}
// metricsCount always 0 (no metrics subsystem).
Ok(Output { executions_count: execs as i64, task_outputs_count: outs as i64,
            logs_count: logs_c as i64, storages_count: files_c, metrics_count: 0 })
```

- [ ] **Step 5: Run it — passes.** Same command → PASS.

- [ ] **Step 6: Add the toggle + skip tests.**

```rust
#[sqlx::test(migrations = "./migrations")]
async fn purge_executions_logs_only_keeps_execution(pool: PgPool) {
    // purgeExecution:false, purgeLog:true -> logs gone, execution row kept.
}

#[sqlx::test(migrations = "./migrations")]
async fn purge_executions_skips_running(pool: PgPool) {
    // A non-terminated execution in range is not deleted and not counted.
}
```

- [ ] **Step 7: Clippy + commit.**

```bash
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/handlers/purge_executions.rs \
        crates/egret-workflow/src/worker/handlers/mod.rs \
        crates/egret-workflow/src/worker/delete.rs \
        crates/egret-workflow/src/runtime.rs \
        crates/egret-workflow/src/spec/registry.rs \
        crates/egret-workflow/src/spec/keys.rs \
        crates/egret-workflow/tests/worker.rs crates/egret-workflow/tests/runtime.rs crates/egret-workflow/tests/served.rs
# Footprint per Task 0 §6 (authoritative): handlers/mod.rs; runtime.rs handlers_for(:851)+served_for(:1070-1110,+use); spec/registry.rs TASK_TYPES(:243); spec/keys.rs leaf_keys(:359); tests runtime.rs(:2720,:2807)+served.rs. delete.rs only if delete_prefix was lifted to pub(crate) for files-only. Census is Task 4.
git commit -m "feat(workflow): PurgeExecutions task — batch-delete executions by filter

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

(Stage exactly the Task-0 footprint files touched, minus the census.)

---

## Task 2: PurgeStorage handler

**Files:**
- Create: `crates/egret-workflow/src/worker/handlers/purge_storage.rs`
- Modify: the footprint files (not census)
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes: `FileStore` listing + `storage::prune::own_prefix` (`prune.rs:524`, `pub(crate)`) and `parse_last_modified` (`prune.rs:780`, **private — expose to `pub(crate)` as part of this task**). There is **no** reusable `prune.rs` scan (Task 0 finding 1).
- Produces: a `PurgeStorage` task `{namespace?, flowId?, startDate?, endDate(required), dryRun=true}` that scans execution storage files in the last-modified window and deletes them (unless dry-run). `flowId` requires `namespace`. Output `{ scannedCount, purgedCount, deletedFilesCount }` (Kestra `PurgeStorage.java:149-167`); `deletedFilesCount == 0` when `dryRun`.

- [ ] **Step 1: Failing test — dry-run vs real.**

```rust
#[sqlx::test(migrations = "./migrations")]
async fn purge_storage_dry_run_then_delete(pool: PgPool) {
    // Seed storage files with known last-modified times (in and out of the window).
    // dryRun:true -> reports a non-zero purgedCount, deletedFilesCount == 0, files still exist.
    let dry = run_flow(&pool, PURGE_STORAGE_DRYRUN_FLOW).await;
    assert!(output_int(&dry, "purge", "purgedCount") > 0);
    assert_eq!(output_int(&dry, "purge", "deletedFilesCount"), 0);
    assert!(storage_file_exists(&pool, some_file).await);
    // dryRun:false -> files in the window are gone; files outside survive.
    let real = run_flow(&pool, PURGE_STORAGE_FLOW).await;
    assert!(output_int(&real, "purge", "deletedFilesCount") > 0);
    assert!(!storage_file_exists(&pool, in_window_file).await);
    assert!(storage_file_exists(&pool, out_of_window_file).await);
}
```

- [ ] **Step 2: Run it — fails.** `cargo test -p egret-workflow --test worker purge_storage_dry_run_then_delete` → FAIL.

- [ ] **Step 3: Register + implement.** Register the type (Task-0 footprint, not census). Implement `run`: build the store prefix for the namespace/flow (reuse `own_prefix` / the `FileStore` prefix machinery), list objects under it, filter by `parse_last_modified` within `[startDate, endDate]`, count `scannedCount` (subtrees scanned) and `purgedCount` (executions/subtrees with ≥1 matching file). When `dryRun` (default **true**), stop there with `deletedFilesCount = 0`; otherwise delete the matching objects via `fs.store.delete_prefix`/object delete and set `deletedFilesCount`. Enforce `endDate` non-null and `flowId ⇒ namespace` like `purge_logs.rs:184-187` / Kestra `PurgeStorage.java:121-123`.

- [ ] **Step 4: Run it — passes.** Same command → PASS.

- [ ] **Step 5: Clippy + commit.**

```bash
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/handlers/purge_storage.rs \
        crates/egret-workflow/src/worker/handlers/mod.rs \
        crates/egret-workflow/src/storage/prune.rs \
        crates/egret-workflow/src/runtime.rs \
        crates/egret-workflow/src/spec/registry.rs \
        crates/egret-workflow/src/spec/keys.rs \
        crates/egret-workflow/tests/worker.rs crates/egret-workflow/tests/runtime.rs crates/egret-workflow/tests/served.rs
# (prune.rs only if parse_last_modified was exposed; runtime.rs = handlers_for + served_for; keys.rs = leaf_keys arm; runtime/served tests = registered-type lists — per Task 0 §6)
git commit -m "feat(workflow): PurgeStorage task — delete execution files by last-modified window

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 3: PurgeFlows handler

**Files:**
- Create: `crates/egret-workflow/src/worker/handlers/purge_flows.rs`
- Modify: the footprint files (not census)
- Test: `crates/egret-workflow/tests/worker.rs`

**IMPORTANT — semantics corrected by D9 (user decision 2026-11-30).** PurgeFlows is **NOT** "purge trashed flows". It prunes **old revision history**: for each flow matched by the namespace filter (+ optional `flowId`), delete rows in `workflow.flow_versions` beyond the newest `keepAmount` (default 1), **never** the live/current revision. `repo::purge` (hard-delete trashed flow) is the wrong primitive; this needs new keep-latest-N DML (permitted — Task 0 proved no `deleteRevisions` primitive exists).

**Pre-step — pin the `flow_versions` schema (no code).** Read the `workflow.flow_versions` table definition (migrations) + `FlowRepo::insert_version` (`repo.rs:818`) and `list_versions` to record: the revision-ordering column (e.g. `revision` / `created_at` / a serial), the `flow_id` FK, and how the **live/current** revision is identified (a `flows.current_version`/`live_revision` pointer, or "max revision", or a boolean). The keep-latest-N DELETE must be anchored on these exact columns and MUST exclude the live revision even if it is not in the newest N by number. Add the finding to `measurement.md`.

**Interfaces:**
- Consumes: `FlowRepo::list(ws, &ListFilter{namespace, ..})` (`repo.rs:546`) to enumerate flows in the namespace (exact match; note the Kestra-prefix divergence); the `flow_versions` schema (pre-step).
- Produces: a `PurgeFlows` task `{namespace?, flowId?, keepAmount=1}` that prunes old revisions and outputs `{ size }` (`Long`) — the total number of revisions deleted (Kestra `PurgeFlows.java:131-138`).

- [ ] **Step 1: Failing test — prune keeps latest N and the live revision.**

```rust
#[sqlx::test(migrations = "./migrations")]
async fn purge_flows_prunes_old_revisions_keeping_latest(pool: PgPool) {
    // Seed one flow with 4 revisions (rev 1..4), rev 4 live; plus another flow
    // in a different namespace with 3 revisions (must be untouched by the ns filter).
    // Run PurgeFlows { namespace: A, keepAmount: 1 }.
    let run = run_flow(&pool, PURGE_FLOWS_FLOW).await;
    assert_eq!(output_int(&run, "purge", "size"), 3);      // revs 1,2,3 deleted
    assert_eq!(revision_count(&pool, flow_a).await, 1);     // only the live rev 4 remains
    assert!(revision_exists(&pool, flow_a, 4).await);       // live revision survives
    assert_eq!(revision_count(&pool, flow_b).await, 3);     // other namespace untouched
}

#[sqlx::test(migrations = "./migrations")]
async fn purge_flows_keep_amount_two_and_small_flow_untouched(pool: PgPool) {
    // keepAmount:2 on a 4-revision flow -> deletes 2, keeps newest 2 (incl. live).
    // A flow with <= keepAmount revisions -> size contribution 0, nothing deleted.
}
```

- [ ] **Step 2: Run it — fails.** `cargo test -p egret-workflow --test worker purge_flows_prunes_old_revisions_keeping_latest` → FAIL (type refused).

- [ ] **Step 3: Register + implement.** Register the type (Task-0 footprint, not census). Implement `run`: enumerate the namespace's flows; for each, run a keep-latest-N DELETE over `flow_versions` — delete rows whose revision is below the newest `keepAmount`, **excluding the live revision** (anchor on the pre-step columns; e.g. `DELETE … WHERE flow_id = $1 AND id <> <live> AND revision NOT IN (SELECT revision … ORDER BY revision DESC LIMIT $keep)`), workspace-scoped. Sum the rows deleted into `size`. Default `keepAmount = 1`.

- [ ] **Step 4: Run it — passes.** Same command → PASS.

- [ ] **Step 5: Clippy + commit.**

```bash
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/handlers/purge_flows.rs \
        crates/egret-workflow/src/worker/handlers/mod.rs \
        crates/egret-workflow/src/repo.rs \
        crates/egret-workflow/src/runtime.rs \
        crates/egret-workflow/src/spec/registry.rs \
        crates/egret-workflow/src/spec/keys.rs \
        crates/egret-workflow/tests/worker.rs crates/egret-workflow/tests/runtime.rs crates/egret-workflow/tests/served.rs
# (repo.rs = the keep-latest-N DELETE; runtime.rs = handlers_for + served_for; keys.rs = leaf_keys arm; runtime/served tests = registered-type lists — per Task 0 §6)
git commit -m "feat(workflow): PurgeFlows task — prune old flow revisions, keeping latest keepAmount

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 4: Reconcile — census, README, docs

**Files:**
- Modify: `crates/egret-workflow/src/spec/schema/property-treatment.json` (regenerated)
- Modify: `crates/egret-workflow/src/spec/schema/README.md` (recounted)
- Modify: `crates/egret-workflow/src/spec/schema/measure.rs` if a `not_honoured`/refused assertion names these types
- Modify: `egret-data/docs/.../*` (bilingual)

**Interfaces:**
- Consumes: Task 0's census baseline and the footprint; the three types now registered + handled by Tasks 1-3.

- [ ] **Step 1: Regenerate the census golden.**

```bash
EGRET_WRITE_PROPERTY_TREATMENT=1 cargo test -p egret-workflow --lib property_treatment
```

Inspect the diff: `PurgeExecutions`/`PurgeStorage`/`PurgeFlows` appear as honoured rows (not `unknown_task_type`). Record the new totals.

- [ ] **Step 2: Update any refused/not_honoured assertion.** If `measure.rs` asserts these types are refused/unknown, update it to honoured.

- [ ] **Step 3: Recount the README.** Update `spec/schema/README.md`'s Result line and per-row counts **from the regenerated JSON** (recount, do not hand-adjust — the #13 lesson: stale rows drift). Verify the arithmetic and that the three new rows are present.

- [ ] **Step 4: Run the golden + measurement tests.**

```bash
cargo test -p egret-workflow --lib property_treatment measure
```

Expected: PASS.

- [ ] **Step 5: Bilingual docs.** In `egret-data/docs` (Platform › Workflows › Tasks), document the three types, their fields, outputs, and the divergences: purgeMetric no-op / metricsCount 0; taskOutputsCount = task_runs; namespace ACL → workspace boundary; partial-toggle (purgeExecution:false) paths; **PurgeStorage** dryRun default true + its own file-store last-modified scan; **PurgeFlows** = revision-history prune keeping latest `keepAmount` (NOT trashed-flow deletion), output `size`; namespace matching is **exact** (Kestra uses a prefix); PurgeExecutions window is `created_at` half-open (Kestra end-date inclusive). Update EN and VI per the docs-bilingual convention.

- [ ] **Step 6: Full gates.**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
cargo test -p egret-workflow --lib property_treatment measure
```

Expected: all clean/PASS.

- [ ] **Step 7: Commit.**

```bash
git add crates/egret-workflow/src/spec/schema/property-treatment.json \
        crates/egret-workflow/src/spec/schema/README.md \
        crates/egret-workflow/src/spec/schema/measure.rs
git commit -m "feat(workflow): purge tasks — lift to honoured + reconcile census (package #14a)

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
git add egret-data/docs
git commit -m "docs(workflow): document PurgeExecutions/PurgeStorage/PurgeFlows (package #14a)

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0. §3.1 PurgeExecutions → Task 1. §3.2 PurgeStorage → Task 2. §3.3 PurgeFlows → Task 3. §3.4 authorization → the workspace-scoped primitives used in Tasks 1-3 + Task 4 docs. §3.5 reconcile → Task 4. §4 decisions D1-D8 → Global Constraints + the respective tasks. §6 testing → per-task integration tests + Task 4 golden. §7 divergences → Task 4 docs.

**Placeholder scan:** the handler bodies reference real primitives by name (found in the source); the exact signatures are Task 0's deliverable and the pseudocode is anchored to them. No "handle errors"/"TBD"/"write tests for the above". The one genuinely deferred detail (files-only primitive, exact Output field names) is a named Task 0 item, not a vague gap.

**Type consistency:** `DeleteRequest { workspace, id, delete_storage }`, `Deleted { executions, files, .. }`, `DeleteRefused`, `bulk::resolve_ids_by_query`, `execution_filter`/`ExecutionFilter`, `logs::repo::delete_for_execution`, `repo::purge(ws, id)` are used identically across tasks and match the signatures recorded in §2.4. Output field names (`executionsCount`/`taskOutputsCount`/`logsCount`/`storagesCount`/`metricsCount`) match §2.1.
