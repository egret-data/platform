# Workflow MAX_DURATION SLA enforcement — package #16 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Enforce a flow's MAX_DURATION SLA — a running execution past its deadline is settled per the SLA behavior (FAIL→FAILED, CANCEL→CANCELLED, NONE→nothing) — completing egret's SLA subsystem (ExecutionAssertion already enforced). Lift the MAX_DURATION `not_yet_enforced` warning to honoured.

**Architecture:** A `max_duration_violation` evaluator in `crate::sla` (mirroring `first_execution_changed_violation`); an indexed `sla_deadline` column set at execution start; a second pass in the existing `claim::wake` waker that settles due executions via the existing `Violation`/`state_for`/`sla_terminal` path, exactly-once (the #12b `scheduled_start` pattern); then validation + a census lift.

**Tech Stack:** Rust, sqlx/Postgres, `chrono`. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-feat-workflow-sla-maxduration`, rebased onto `main` (`097da0012`, with #15a/b/c merged). BASE commit after spec+plan+measurement-correction. Independent of the metrics stack. The PR targets `main`.
- Migration **0248** — CONFIRMED FREE by Task 0 (highest is 0247; no open PRs). Shape mirrors 0246: `sla_deadline timestamptz` nullable + partial index `WHERE sla_deadline IS NOT NULL`.
- **Clock base = `created_at`** (Kestra `MaxDurationSLA` uses `state.getStartDate()` = CREATED instant; #12b resets `created_at = now()` at deferred-wake so a queued/deferred child is based on wake time, matching Kestra). Deadline = `created_at + min(parsed MaxDuration durations)`.
- **Reason is logged, not stored** — egret's existing SLA settlement (`sla_terminal`) drops `Violation::reason`; mirror that by `tracing::warn!`-ing the reason (precedent: claim.rs render-limit log). No new column, no second migration.
- **Set seam = first RUNNING entry in `begin`** (where `surface.flow()` + `surface.is_loop_iteration()` are already in hand beside `sla_terminal`), via a scoped `UPDATE ... SET sla_deadline = created_at + make_interval(secs => $n)`; loop iterations get NO deadline (flow SLA not inherited — existing test `no_flow_level_sla_is_inherited_by_a_loop_sub_execution`); clear `sla_deadline = NULL` on terminal entry. Single chokepoint covers all four INSERT paths.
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
- `crates/egret-workflow/src/spec/validate.rs` *(modify)* — `sla_duration_invalid` (parse-failure check; `sla_duration_required` already exists); lift `not_yet_enforced` for MAX_DURATION (census-affecting part is Task 3).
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
- Produces: `sla::max_duration_violation(slas: &[Sla], elapsed: TimeDelta) -> Option<Violation>`; `sla::java_duration_string(TimeDelta) -> String`; the `sla_deadline` column; deadline set at first RUNNING entry, cleared at terminal.
- Consumes (Task 0): `Violation { sla_id, behavior, labels, reason }` (sla.rs:198); `SlaCommon`/`sla_common` (validate.rs:2046); `Sla::MaxDuration { common, duration: Option<String> }` (models/flow.rs); `trigger::duration::parse_duration(&str) -> Result<TimeDelta, DurationError>` (trigger/duration.rs:85); `begin`/`persist`/`surface.flow()`/`surface.is_loop_iteration()` (render.rs:808/814), `Entered::of` (stamps.rs).

- [ ] **Step 1: Duration formatter unit test (fails).** `java_duration_string(TimeDelta)`: `PT0S` for zero; `TimeDelta::seconds(5400)` → `"PT1H30M"`; `TimeDelta::milliseconds(1)` → `"PT0.001S"`; `TimeDelta::milliseconds(1500)` → `"PT1.5S"`; `TimeDelta::seconds(86400)` → `"PT24H"` (days normalise to hours, like `kv/value.rs:1444 java_duration`); trailing-zero-trimmed fraction; omit `H`/`M` components that are zero (but always emit seconds unless whole thing is zero and there are hours/minutes). (Pure fn, lib test.)
- [ ] **Step 2: Evaluator unit test (fails).** `max_duration_violation(slas, elapsed)`: a `Sla::MaxDuration { duration: PT1H }` with `elapsed = TimeDelta::hours(2)` → `Some(Violation { sla_id: common.id, behavior: common.behavior, labels: common.labels, reason: "execution duration of PT2H exceed the maximum duration of PT1H." })` (reason uses `java_duration_string` for BOTH the elapsed and the parsed/normalised duration); `elapsed` within `PT1H` → `None`; two MaxDuration SLAs (PT30M, PT1H) with `elapsed = PT45M` → the PT30M one (first exceeded). A MaxDuration whose `duration` fails `parse_duration` (e.g. `PT1.5S`, `P400D`) → `None` (unevaluable; publish refuses it in Task 3). (Pure fn, lib test.)
- [ ] **Step 3: Run — fails.** `cargo test -p egret-workflow --lib "sla::" -- max_duration java_duration` → FAIL.
- [ ] **Step 4: Implement both fns** in sla.rs. `java_duration_string` as specified. `max_duration_violation`: `slas.iter().find_map(|s| match s { Sla::MaxDuration { common, duration } => { let d = parse_duration(duration.as_deref()?).ok()?; (elapsed >= d).then(|| Violation { sla_id: common.id.clone(), behavior: common.behavior, labels: common.labels.clone(), reason: format!("execution duration of {} exceed the maximum duration of {}.", java_duration_string(elapsed), java_duration_string(d)) }) }, _ => None })`. Do NOT alter `first_execution_changed_violation` (it must keep returning `None` for `MaxDuration` — the oracle corpus depends on it). Run — passes.
- [ ] **Step 5: Migration 0248.** `migrations/0248_execution_sla_deadline.sql`: `ALTER TABLE workflow.executions ADD COLUMN sla_deadline timestamptz;` + `CREATE INDEX workflow_executions_sla_deadline ON workflow.executions (sla_deadline) WHERE sla_deadline IS NOT NULL;` (mirror 0246).
- [ ] **Step 6: Set/clear deadline (failing test first).** A `#[sqlx::test]`: start (to RUNNING) an execution of a flow with a MAX_DURATION SLA `PT1H` → assert `sla_deadline = created_at + interval '1 hour'` (read both from the row); a flow with no MaxDuration SLA → `sla_deadline IS NULL`; two MaxDuration SLAs (PT1H, PT30M) → `created_at + 30min` (min); a loop sub-execution of a MaxDuration flow → `sla_deadline IS NULL` (not inherited); when the execution reaches a terminal state → `sla_deadline IS NULL` (cleared). Then implement in `begin`: when `surface.flow()` has ≥1 `Sla::MaxDuration`, `!surface.is_loop_iteration()`, and this transition is the first RUNNING entry (`Entered::of(...).running`), issue a scoped `UPDATE workflow.executions SET sla_deadline = created_at + make_interval(secs => $2) WHERE id = $1` with `secs` = min parsed duration in seconds; on terminal entry (`Entered::of(...).terminal`), `UPDATE ... SET sla_deadline = NULL WHERE id = $1`. Run — passes.
- [ ] **Step 7: Clippy + report for commit.** `cargo clippy -p egret-workflow --all-targets -- -D warnings`. Stage-by-path (`src/sla.rs`, `migrations/0248_execution_sla_deadline.sql`, `src/worker/claim.rs`, `tests/worker.rs`) + message `"feat(workflow): MAX_DURATION SLA evaluator + execution sla_deadline column"` + trailer. (Do NOT git — controller commits.)

---

## Task 2: The monitor — enforce at the waker

**Files:** `crates/egret-workflow/src/worker/claim.rs` (`due_sla_deadlines`, `enforce_sla_deadline`, hook into `wake`), `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes: `max_duration_violation` (Task 1); the `sla_deadline` column; `wake` (claim.rs:945), `due_deferred_starts`/`resume_deferred_start` (claim.rs:991/1035) as the template; `load` (claim.rs:5457, `FOR NO KEY UPDATE`), `settle` (claim.rs:3384), `state_for`/`SetExecutionState` apply, `sla_terminal`'s terminal/KILLING skips.
- Produces: a third pass in `wake` that settles due executions to the SLA behavior's state, exactly-once.

- [ ] **Step 1: Failing integration test.** `#[sqlx::test]` in `tests/worker.rs`: a RUNNING execution whose `sla_deadline` is in the past, flow SLA behavior FAIL → after `wake`, the execution is FAILED and `sla_deadline IS NULL`; a second `wake` is a no-op (no double-settle); behavior CANCEL → CANCELLED; behavior NONE → state unchanged AND `sla_deadline` cleared (won't rescan); an execution with `sla_deadline` in the future is untouched; a PAUSED execution past its `sla_deadline` with behavior FAIL → settled (non-terminal states fire, not just RUNNING); an already-terminal execution carrying a stale past `sla_deadline` is never re-settled (its deadline is just cleared).
- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --test worker sla_deadline` → FAIL.
- [ ] **Step 3: Implement.**
  - `due_sla_deadlines(exec, limit) -> Result<Vec<Uuid>>` mirroring `due_deferred_starts`: `SELECT id FROM workflow.executions WHERE sla_deadline IS NOT NULL AND sla_deadline <= now() ORDER BY sla_deadline LIMIT $1` (partial index; NO state filter — terminal rows are cleared harmlessly below, every non-terminal state fires).
  - `enforce_sla_deadline(pool, id) -> Result<bool>` mirroring `resume_deferred_start`: inside `transaction!`, a guarded claim `UPDATE workflow.executions SET sla_deadline = NULL WHERE id = $1 AND sla_deadline IS NOT NULL AND sla_deadline <= now()`; if `rows_affected() == 0` → `Ok(false)` (lost race / already handled). Else `load(conn, id, Stack::Fresh(gate))` → if the loaded state is terminal or `Killing`, return `Ok(false)` (deadline already cleared, nothing to settle — mirror `sla_terminal`'s skips). Else read `now()`/`created_at` in-txn (as `load` does), `elapsed = now - created_at`, parse the flow from `ctx` (same path `begin` uses), `max_duration_violation(&flow.sla, elapsed)`; on `Some(v)` with `state_for(v.behavior) == Some(t)`: `tracing::warn!(execution = %id, sla = %v.sla_id, reason = %v.reason, "MAX_DURATION SLA violated")`, then `let before = state.clone(); let mut s = state.clone(); apply(&mut s, &Command::SetExecutionState { state: t }); settle(conn, &ctx, &before, s, now, None)`; behavior NONE (`state_for` → None) → already cleared, return `Ok(true)` with no state change. Return `Ok(true)` when settled.
  - Hook a third pass into `wake` after the deferred-start pass (:966-979): `for id in due_sla_deadlines(pool, limit).await? { match enforce_sla_deadline(pool, id).await { Ok(true) => woken.push(id), Ok(false) => {}, Err(e) => { if first_err.is_none() { first_err = Some(e) } } } }`.
- [ ] **Step 4: Run — passes.** Same command → PASS.
- [ ] **Step 5: Executor ratchet + clippy.** `cargo test -p egret-workflow --test worker --test executor` (claim change → run the oracle ratchet; bank any newly-matching golden per the #13 lesson — read the real `test result:` line). `cargo clippy -p egret-workflow --all-targets -- -D warnings`. Report for commit: message `"feat(workflow): enforce MAX_DURATION SLA in the execution waker"` + trailer.

---

## Task 3: Validation + census reconcile

**Files:** `crates/egret-workflow/src/spec/validate.rs`, `crates/egret-workflow/src/spec/schema/{property-treatment.json,README.md}`, `crates/egret-workflow/src/spec/schema/measure.rs` (if it names MAX_DURATION), tests.

**Interfaces:**
- Consumes: MAX_DURATION now enforced (Tasks 1-2); `parse_duration` (trigger/duration.rs:85); `sla_common` (validate.rs:2046).
- Produces: `sla_duration_invalid` validation; MAX_DURATION lifted warned → honoured.

Note (Task 0 correction): `sla_duration_required` ALREADY EXISTS (validate.rs:1270, refuses a MaxDuration with no `duration`) — do NOT add `sla_max_duration_required`. The real gap is a NEW check that the present duration PARSES, so a `parse_duration`-refused value (`PT1.5S` fractional, `P400D` > 366d, non-positive) cannot become a silently-unenforced SLA.

- [ ] **Step 1: Validation (failing test first).** A `Sla::MaxDuration { duration: Some("PT1.5S") }` (and `Some("P400D")`) → refused with code `sla_duration_invalid` at path `sla[{i}].duration`; a valid `PT1H` → no error. Implement in `validate.rs` inside the existing `for (i, sla) in flow.sla.iter().enumerate()` loop (beside `sla_duration_required` :1270): for a `MaxDuration` with `Some(d)`, `if parse_duration(d).is_err() { push sla_duration_invalid }`.
- [ ] **Step 2: Lift the warning.** In `validate.rs`: flip the `FeaturePresence.sla` narrowing (:887 — the `flow.sla.iter().any(|s| matches!(s, Sla::MaxDuration { .. }))`) so MAX_DURATION no longer registers as not-yet-enforced; remove the `("sla", ...)` row from `NOT_YET_ENFORCED` (:180) AND the matching `("sla", features.sla)` tuple in `emit_not_yet_enforced` (:2947) — the array is sized to `NOT_YET_ENFORCED.len()` and `.expect(...)` panics on mismatch, so keep them consistent. Leave the `checks` entry. A flow with a MAX_DURATION SLA no longer warns.
- [ ] **Step 3: Regenerate census.** `EGRET_WRITE_PROPERTY_TREATMENT=1 cargo test -p egret-workflow --lib property_treatment`. Inspect: `property-treatment.json` `io.kestra.core.models.Flow` row `"sla"` flips `"warned"` → `"honoured"` (:22) — the ONLY cell that moves (the two SLA type rows are already all-honoured). Recount `README.md` from the JSON (do not hand-adjust — the #13/#14a lesson): line ~216 Result paragraph `1503 honoured, 3 warned` → `1504 honoured, 2 warned` (1830 properties / 106 rows / 243 ignored / 81 refused unchanged; prepend an "after package #16" entry, keep the history chain); line ~222 per-row table `| Flow | 15 | checks, quotas, sla | ...` → `| Flow | 16 | checks, quotas | ...` (same ignored/refused). Update the two validator tests Task 0 named: `the_not_yet_enforced_list_is_pinned_in_both_directions` (:3966) and the MAX_DURATION half of `an_execution_assertion_only_sla_does_not_warn_and_a_max_duration_does` (:4165) must flip from "warns" to "does not warn". Update `measure.rs` only if it asserts the old treatment.
- [ ] **Step 4: Full gates (census move — the #14a lesson).**

```bash
cargo test -p egret-workflow --lib property_treatment
cargo test -p egret-workflow --lib measure
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test flow_schema --test publish --test plugins_gate --test scripts_gate
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

Fix any gate that hard-codes the old MAX_DURATION/SLA treatment. Expected: all clean/PASS.

- [ ] **Step 5: Report for commit.** Message `"feat(workflow): validate MAX_DURATION duration + lift SLA to honoured (package #16)"` + trailer.

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0. §3.1 evaluator + §3.2 column/set-at-start → Task 1. §3.3 monitor → Task 2. §3.4 validation + census → Task 3. §4 decisions D1-D6 → Global Constraints + tasks. §6 testing → per-task tests.

**Placeholder scan:** the start seam, the waker exactly-once pattern, the `sla_terminal` application, and the census cell are named Task 0 items (measured against the already-ported #12b waker + the existing sla.rs path), not vague gaps. The evaluator + migration + monitor SQL are concrete.

**Type consistency:** `max_duration_violation`/`Violation`/`state_for`/`sla_terminal` are used identically across tasks and match `sla.rs`. The census moves ONLY in Task 3 (D6); the executor ratchet is run in Task 2 (claim change) and Task 3 (gates).
