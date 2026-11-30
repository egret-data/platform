# Workflow MAX_DURATION SLA enforcement — package #16 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Enforce a flow's MAX_DURATION SLA — a running execution past its deadline is settled per the SLA behavior (FAIL→FAILED, CANCEL→CANCELLED, NONE→nothing) — completing egret's SLA subsystem (ExecutionAssertion already enforced). Lift the MAX_DURATION `not_yet_enforced` warning to honoured.

**Architecture:** A `max_duration_violation` evaluator in `crate::sla` (mirroring `first_execution_changed_violation`); an indexed `sla_deadline` column set at execution start; a second pass in the existing `claim::wake` waker that settles due executions via the existing `Violation`/`state_for`/`sla_terminal` path, exactly-once (the #12b `scheduled_start` pattern); then validation + a census lift.

**Tech Stack:** Rust, sqlx/Postgres, `chrono`. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-feat-workflow-sla-maxduration`, off fresh `main` (`1bc7174a2`, with #15a). Independent of the metrics stack. The PR targets `main`.
- Migration **0248** (`sla_deadline timestamptz` + partial index). Task 0 confirms 0248 free vs main AND open PRs (shared namespace — #15b/#15c don't add migrations, but confirm).
- **Census move (once, in the reconcile task):** lifting MAX_DURATION `not_yet_enforced` → honoured changes `spec/schema/property-treatment.json` + README. The handler/monitor tasks (1-2) do NOT touch the census. Per the #14a lesson, the reconcile task runs the full gate set (`--test flow_schema --test publish --test plugins_gate --test scripts_gate`) in case the SLA treatment is referenced there.
- Reuse the existing violation path (`sla::Violation`, `sla::state_for`, `worker::claim::sla_terminal`) and the existing waker (`claim::wake`) — do NOT add a new scheduler. Exactly-once via the #12b `FOR NO KEY UPDATE` + `WHERE state='RUNNING'` pattern.
- Conventional Commits; `Closes #N` only in the PR description (no GitHub issue — omit, as #922–#926 did). Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets/scratch.
- **Subagent git is blocked here** (rtk-hook + worktree guard): implementers leave changes staged-by-path + report the path list + commit message; the CONTROLLER commits with `/usr/bin/git`.
- Before any push: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean. Executor/claim changes MUST run `--test worker` and `--test executor` (the oracle ratchet). Read the real `test result:` line. No `timeout` (not on macOS).
- Any user-visible feature updates `egret-data/docs` bilingually — combined follow-up docs PR (tracked, out of scope here).

---

## File Structure

- `crates/egret-workflow/src/sla.rs` *(modify)* — `max_duration_violation`.
- `migrations/0248_execution_sla_deadline.sql` *(new)* — `sla_deadline` column + partial index.
- `crates/egret-workflow/src/worker/claim.rs` *(modify)* — set `sla_deadline` at start; `due_sla_deadlines` + `enforce_sla_deadline`; hook both into `wake`.
- `crates/egret-workflow/src/spec/validate.rs` *(modify)* — `sla_max_duration_required`; lift `not_yet_enforced` for MAX_DURATION (census-affecting part is Task 3).
- `crates/egret-workflow/src/spec/schema/{property-treatment.json,README.md}` *(modify, Task 3 only)* — warned → honoured.
- `crates/egret-workflow/tests/worker.rs` (or `tests/executor.rs`) *(modify)* — evaluator + monitor tests.

---

## Task 0: Load-bearing measurement

**Files:** Read `sla.rs` (`first_execution_changed_violation`, `Violation`, `state_for`), `worker/claim.rs` (the execution start/RUNNING seam, `wake`:945, `due_deferred_starts`/`resume_deferred_start`, `settle`/`sla_terminal`), `trigger/duration.rs` (`parse_duration`), `spec/validate.rs` (`not_yet_enforced` narrowing + `sla_behavior_required`), `migrations/0246_execution_scheduled_start.sql` (the column+partial-index template), `spec/schema/property-treatment.json`+README (the SLA/Flow row). Write `.superpowers/sdd/2026-11-30-workflow-sla-maxduration/measurement.md`.

- [ ] **Start seam.** The exact site where an execution's start_date / RUNNING transition is set (the row INSERT or first settle — mirror #12b's `scheduled_start` set-site). Where the parsed flow + its `sla` list are available there. How to compute + bind `sla_deadline`.
- [ ] **sla.rs path.** `first_execution_changed_violation` signature; how `settle`/`sla_terminal` turn a `Violation` into a state transition + record `reason`; `state_for`. Pin everything to mirror for the deadline path.
- [ ] **Waker.** `wake`:945, `due_deferred_starts` (:991) + `resume_deferred_start` — the `FOR NO KEY UPDATE` exactly-once + partial-index scan + the per-item loop in `wake`. The template for `due_sla_deadlines`/`enforce_sla_deadline`.
- [ ] **Duration + elapsed.** `trigger::parse_duration` (TimeDelta); the elapsed→string format matching Kestra `truncatedTo(MILLIS)` for the reason.
- [ ] **Validation + census.** The `not_yet_enforced` narrowing site; `sla_behavior_required` (mirror for `sla_max_duration_required`); the census baseline + which cell(s) move when MAX_DURATION → honoured (the `Flow` row's `sla` treatment / a per-type row). Whether the SLA treatment appears in flow_schema/publish/scripts_gate/plugins_gate gate tests. Migration `0248` free. Record BASE (`git rev-parse HEAD`, expect 1bc7174a2).

**Deliverable:** `measurement.md`; a recorded BASE.

---

## Task 1: Evaluator + deadline column + set-at-start

**Files:** `crates/egret-workflow/src/sla.rs`, `migrations/0248_execution_sla_deadline.sql`, `crates/egret-workflow/src/worker/claim.rs` (set-at-start only), `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Produces: `sla::max_duration_violation(slas, start, now) -> Option<Violation>`; the `sla_deadline` column; deadline set at execution start.
- Consumes (Task 0): `Violation`/`SlaCommon`/`parse_duration`; the start seam.

- [ ] **Step 1: Evaluator unit test (fails).** `max_duration_violation`: a MAX_DURATION SLA with `duration PT1H`, `start` 2h ago, now → `Some(Violation{behavior, reason "execution duration of … exceed the maximum duration of PT1H."})`; within 1h → None; two SLAs → the first exceeded. (Pure fn, lib test.)
- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib max_duration_violation` → FAIL.
- [ ] **Step 3: Implement `max_duration_violation`** in sla.rs (mirror `first_execution_changed_violation`): iterate `Sla::MaxDuration`, parse `duration`, compare `now - start`, build the `Violation` with Kestra's reason string. Run — passes.
- [ ] **Step 4: Migration 0248.** `ALTER TABLE workflow.executions ADD COLUMN sla_deadline timestamptz;` + `CREATE INDEX workflow_executions_sla_deadline ON workflow.executions (sla_deadline) WHERE sla_deadline IS NOT NULL;` (mirror 0246).
- [ ] **Step 5: Set deadline at start (failing test first).** A `#[sqlx::test]`: start an execution of a flow with a MAX_DURATION SLA → assert `sla_deadline = start + duration`; a flow without → NULL; multiple SLAs → min. Then implement at the Task-0 start seam (parse the flow's slas, `min` of parsed durations, bind `sla_deadline`). Run — passes.
- [ ] **Step 6: Clippy + report for commit.** `cargo clippy -p egret-workflow --all-targets -- -D warnings`. Stage-by-path (sla.rs, migrations/0248…, claim.rs, tests) + message `"feat(workflow): MAX_DURATION SLA evaluator + execution sla_deadline column"` + trailer. (Do NOT git — controller commits.)

---

## Task 2: The monitor — enforce at the waker

**Files:** `crates/egret-workflow/src/worker/claim.rs` (`due_sla_deadlines`, `enforce_sla_deadline`, hook into `wake`), `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes: `max_duration_violation` (Task 1); the `sla_deadline` column; `wake`/`due_deferred_starts`/`sla_terminal` (Task 0).
- Produces: a second pass in `wake` that settles due executions to the SLA behavior's state, exactly-once.

- [ ] **Step 1: Failing integration test.** `#[sqlx::test]`: a RUNNING execution whose `sla_deadline` is in the past, flow SLA behavior FAIL → after `wake`, the execution is FAILED with the violation reason; two `wake` calls don't double-settle; behavior CANCEL → CANCELLED; behavior NONE → state unchanged + `sla_deadline` cleared; an execution within its deadline is untouched; a terminal execution is never re-settled.
- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --test worker sla_deadline` → FAIL.
- [ ] **Step 3: Implement.** `due_sla_deadlines(pool, limit)` → RUNNING execs with `sla_deadline <= now` (partial index), mirroring `due_deferred_starts`. `enforce_sla_deadline(pool, execution)`: `FOR NO KEY UPDATE` lock + re-check `state='RUNNING'`, parse the frozen source's slas, `max_duration_violation(slas, start, now)`; settle to `state_for(behavior)` via the existing `sla_terminal`/violation path (record `reason`); NONE → clear `sla_deadline`, no state change. Hook both into `wake` (:945) beside the deferred-start pass. Exactly-once per the #12b pattern.
- [ ] **Step 4: Run — passes.** Same command → PASS.
- [ ] **Step 5: Executor ratchet + clippy.** `cargo test -p egret-workflow --test worker --test executor` (claim change → run the oracle ratchet; bank any newly-matching golden per the #13 lesson). `cargo clippy -p egret-workflow --all-targets -- -D warnings`. Report for commit: message `"feat(workflow): enforce MAX_DURATION SLA in the execution waker"` + trailer.

---

## Task 3: Validation + census reconcile

**Files:** `crates/egret-workflow/src/spec/validate.rs`, `crates/egret-workflow/src/spec/schema/{property-treatment.json,README.md}`, `crates/egret-workflow/src/spec/schema/measure.rs` (if it names MAX_DURATION), tests.

**Interfaces:**
- Consumes: MAX_DURATION now enforced (Tasks 1-2).
- Produces: `sla_max_duration_required` validation; MAX_DURATION lifted warned → honoured.

- [ ] **Step 1: Validation (failing test first).** A MAX_DURATION SLA with no `duration` → refused `sla_max_duration_required` (mirror `sla_behavior_required`). Implement in validate.rs.
- [ ] **Step 2: Lift the warning.** Remove the `not_yet_enforced` narrowing for MAX_DURATION (it is now enforced). A flow with a MAX_DURATION SLA no longer warns.
- [ ] **Step 3: Regenerate census.** `EGRET_WRITE_PROPERTY_TREATMENT=1 cargo test -p egret-workflow --lib property_treatment`. Inspect: the MAX_DURATION/SLA cell moves warned → honoured. Recount `README.md` from the JSON (do not hand-adjust — the #13/#14a lesson). Update `measure.rs` if it asserts the old treatment.
- [ ] **Step 4: Full gates (census move — the #14a lesson).**

```bash
cargo test -p egret-workflow --lib property_treatment
cargo test -p egret-workflow --lib measure
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test flow_schema --test publish --test plugins_gate --test scripts_gate
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

Fix any gate that hard-codes the old MAX_DURATION/SLA treatment. Expected: all clean/PASS.

- [ ] **Step 5: Report for commit.** Message `"feat(workflow): require MAX_DURATION duration + lift to honoured (package #16)"` + trailer.

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0. §3.1 evaluator + §3.2 column/set-at-start → Task 1. §3.3 monitor → Task 2. §3.4 validation + census → Task 3. §4 decisions D1-D6 → Global Constraints + tasks. §6 testing → per-task tests.

**Placeholder scan:** the start seam, the waker exactly-once pattern, the `sla_terminal` application, and the census cell are named Task 0 items (measured against the already-ported #12b waker + the existing sla.rs path), not vague gaps. The evaluator + migration + monitor SQL are concrete.

**Type consistency:** `max_duration_violation`/`Violation`/`state_for`/`sla_terminal` are used identically across tasks and match `sla.rs`. The census moves ONLY in Task 3 (D6); the executor ratchet is run in Task 2 (claim change) and Task 3 (gates).
