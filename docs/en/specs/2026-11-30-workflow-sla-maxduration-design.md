# Workflow MAX_DURATION SLA enforcement — package #16 design

**Status:** approved 2026-11-30. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#16** ("MAX_DURATION + checks"). egret already
ported the SLA data model and enforces the `ExecutionAssertion` SLA; #16 adds the one missing
enforcement — **MAX_DURATION** — completing the SLA subsystem.
**Base:** branches off fresh `main` (`1bc7174a2`, with #15a). Independent of the metrics stack
(#15b/#15c): #16 is executor/scheduler + a census lift, and #15b is census-neutral, so no conflict.

## 1. Goal

Enforce a flow's `MAX_DURATION` SLA: when a running execution exceeds the configured duration,
produce a `Violation` and settle the execution per the SLA `behavior` (FAIL → FAILED, CANCEL →
CANCELLED, NONE → nothing) — the same violation→behavior path egret already uses for
`ExecutionAssertion`. Lift the `not_yet_enforced` warning on MAX_DURATION to honoured.

## 2. Measurement

### 2.1 Kestra (`core/.../models/flows/sla/`)

- `SLA.java` (abstract) + `types/{MaxDurationSLA, ExecutionAssertionSLA}.java`; `Flow.sla: List<SLA>`.
- `MaxDurationSLA implements ExecutionMonitoringSLA`: field `Duration duration`. `evaluate(ctx,
  execution)`: `executionDuration = Duration.between(execution.state.startDate, now)`; if
  `executionDuration > duration` → `Optional.of(new Violation(id, behavior, labels, reason))` where
  `reason = "execution duration of {executionDuration} exceed the maximum duration of {duration}."`.
- `SLAMonitor { Instant deadline, … }` — a persisted per-execution monitor. A scheduled loop in the
  executor watches monitors; when `now ≥ deadline`, it evaluates the SLA → `processViolation` →
  `markAs(FAILED|CANCELLED)` (or nothing for NONE).

### 2.2 egret's current state (verified `path:line`)

- Data model complete: `models::Sla::{MaxDuration{duration: Option<String>}, ExecutionAssertion{
  assert_}}` + `SlaCommon{id, behavior, labels}` (`models/flow.rs:133,242-300`). `Flow.sla: Vec<Sla>`.
- `crate::sla` (`sla.rs`): `Violation { id, behavior, labels, reason }` (:199);
  `first_execution_changed_violation(...)` — the **ExecutionAssertion** evaluator (:230), already
  wired in `worker::claim::settle`; `state_for(behavior) -> Option<RunState>` (:290): `Fail→Failed`,
  `Cancel→Cancelled`, `None→None`. `worker::claim::sla_terminal` applies a violation's behavior.
- **MAX_DURATION is NOT evaluated** — "nothing in this crate evaluates one"; `spec::validate`'s
  `not_yet_enforced` warning is narrowed to exactly MAX_DURATION, and the census marks it **warned**.
- The duration parser exists: `trigger::duration::parse_duration(&str) -> Result<TimeDelta,
  DurationError>` (`trigger/duration.rs:85`, ISO-8601 → chrono `TimeDelta`).
- **The waker** (`worker::claim::wake`, `claim.rs:945`) already runs `due_deferred_starts` +
  `resume_deferred_start` (the #12b deferred-child-start mechanism) with a partial index
  `workflow_executions_scheduled_start` (migration 0246) and an exactly-once `FOR NO KEY UPDATE`
  serialisation. The MAX_DURATION monitor is a direct parallel — a second pass in the same waker.
- Last migration is `0247`; `0248` is free.

## 3. Architecture

### 3.1 Evaluator — `crate::sla::max_duration_violation`

```rust
/// Mirrors Kestra MaxDurationSLA.evaluate. For the FIRST MAX_DURATION SLA whose
/// duration is exceeded by (now - start), returns its Violation.
pub fn max_duration_violation(slas: &[Sla], start: DateTime<Utc>, now: DateTime<Utc>)
    -> Option<Violation>
```

For each `Sla::MaxDuration { common, duration }`: parse `duration` (`trigger::parse_duration`);
if `now - start > parsed` → `Violation { id: common.id, behavior: common.behavior,
labels: common.labels, reason: format!("execution duration of {elapsed} exceed the maximum
duration of {duration}.") }` (Kestra's exact wording; Task 0 pins the elapsed-format to match
`truncatedTo(MILLIS)`). Mirrors `first_execution_changed_violation`.

### 3.2 Storage + deadline-at-start — migration `0248_execution_sla_deadline.sql`

```sql
ALTER TABLE workflow.executions ADD COLUMN sla_deadline timestamptz;  -- nullable
CREATE INDEX workflow_executions_sla_deadline ON workflow.executions (sla_deadline)
    WHERE sla_deadline IS NOT NULL;   -- partial, like scheduled_start (0246)
```

**Set at execution start** (D1): when an execution begins (the start seam Task 0 pins — where state
becomes RUNNING / `start_date` is set), if its flow has ≥1 `MAX_DURATION` SLA, set
`sla_deadline = start + min(parsed durations)` (the earliest deadline governs). A flow with no
MAX_DURATION SLA leaves it NULL. (Mirrors #12b's `scheduled_start` set at spawn.)

### 3.3 Monitor — a second pass in `claim::wake`

In `worker::claim::wake` (claim.rs:945), beside the deferred-start pass, add:
- `due_sla_deadlines(pool, limit)` → `RUNNING` executions with `sla_deadline <= now` (uses the
  partial index), mirroring `due_deferred_starts`.
- `enforce_sla_deadline(pool, execution)` → re-parse the flow's SLAs from the execution's frozen
  source, call `max_duration_violation(slas, start, now)`, and settle the execution to
  `state_for(violation.behavior)` through the existing violation/`sla_terminal` path — **exactly
  once** (the same `FOR NO KEY UPDATE` + `WHERE state=RUNNING` serialisation as
  `resume_deferred_start`; a NONE behavior just clears the deadline without changing state). The
  violation's `reason` is recorded the way `first_execution_changed_violation`'s is.
- Clearing: on settle (terminal) the row leaves RUNNING so the partial-index scan no longer returns
  it; a NONE violation clears `sla_deadline` to avoid re-scanning.

### 3.4 Validation + census (reconcile)

- **Not-null check:** `spec::validate` adds `sla_max_duration_required` (a MAX_DURATION SLA with no
  `duration` is refused), the owed check (`models/flow.rs` notes it). The existing
  `sla_behavior_required` stays.
- **Lift the warning:** remove the `not_yet_enforced` narrowing for MAX_DURATION — it is now
  enforced — so the census treats MAX_DURATION as **honoured** instead of warned. This is a **census
  move** (warned → honoured): regenerate `property-treatment.json`, recount `README.md`. The move
  happens **once**, in the reconcile task.

## 4. Decisions

- **D1** The deadline is a new indexed `sla_deadline timestamptz` column (migration 0248), set at
  execution start = `start + min(MAX_DURATION durations)`; the waker scans `state='RUNNING' AND
  sla_deadline <= now`. (Chosen over an on-the-fly scan of all running executions — the column +
  partial index is efficient and mirrors #12b's `scheduled_start`.)
- **D2** Enforcement reuses the existing violation→behavior path (`Violation`, `state_for`,
  `sla_terminal`) and the existing waker (`claim::wake`) — a second pass, not a new scheduler.
  Exactly-once via the #12b `FOR NO KEY UPDATE` / `WHERE state=RUNNING` pattern.
- **D3** The earliest deadline governs when a flow has multiple MAX_DURATION SLAs (min of durations);
  on firing, `max_duration_violation` returns the first exceeded SLA's violation (Kestra evaluates
  each; the first exceeded decides the behavior — Task 0 confirms multi-SLA ordering).
- **D4** A `behavior: NONE` MAX_DURATION violation changes no state (matches `state_for(None)`),
  clears the deadline, and does not re-fire.
- **D5** `ExecutionAssertion` SLA is already enforced (not in scope). "checks" = the SLA check family
  (assertion done, max-duration this) + the owed validation checks.
- **D6** Census moves once (reconcile). The lift is warned → honoured for MAX_DURATION.

## 5. Task 0 — load-bearing measurement

1. **Start seam.** Where an execution's `start_date`/RUNNING transition is set (the row INSERT /
   first settle — mirror #12b's `scheduled_start` set-site), so `sla_deadline` is set there when the
   flow has MAX_DURATION SLAs. Where the flow's `sla` list is available at that point (parsed source).
2. **sla.rs path.** The exact `first_execution_changed_violation` signature + how `settle`/
   `sla_terminal` apply a `Violation` to the execution state — to mirror for the deadline path. The
   `Violation.reason` recording.
3. **Waker.** `claim::wake` (:945), `due_deferred_starts`/`resume_deferred_start`, the `FOR NO KEY
   UPDATE` exactly-once + the partial-index scan — the template for `due_sla_deadlines` /
   `enforce_sla_deadline`.
4. **Duration + elapsed format.** `trigger::parse_duration` (TimeDelta); the elapsed-string format to
   match Kestra's `truncatedTo(MILLIS)` in the reason.
5. **Validation + census.** The `not_yet_enforced` narrowing site + how to lift MAX_DURATION to
   honoured; the `sla_behavior_required` check to mirror for `sla_max_duration_required`; the census
   baseline + which cell(s) move (the `Flow`/SLA row's MAX_DURATION treatment). Migration `0248`
   free. Record BASE.

## 6. Testing

- **Evaluator:** `max_duration_violation` returns a violation when `now-start > duration`, with the
  right reason + behavior; none when within; picks the first exceeded of multiple SLAs.
- **Deadline-at-start:** an execution of a flow with a MAX_DURATION SLA gets `sla_deadline =
  start + duration`; a flow without one leaves it NULL; multiple SLAs → min.
- **Monitor (integration):** a RUNNING execution past its `sla_deadline` is settled to FAILED
  (behavior FAIL) / CANCELLED (CANCEL) by the waker, exactly once (two waker calls don't double-
  settle); NONE clears the deadline and leaves the state; an execution within its deadline is
  untouched; a terminal execution is never re-settled.
- **Validation:** a MAX_DURATION SLA with no `duration` is refused (`sla_max_duration_required`).
- **Census golden:** MAX_DURATION flips warned → honoured; `property_treatment` regenerated.
- Scoped runs include `--test worker --test routes --test execution_timestamps` + the gate binaries
  the census move touches (`--test flow_schema --test publish …` per the #14a lesson, if the SLA
  treatment appears in them).

## 7. Divergences (to document in egret-data/docs)

- The monitor runs in egret's existing worker waker (a poll), so enforcement fires within one waker
  interval of the deadline — like Kestra's scheduled SLA loop (both are poll-based, not instant).
- The deadline is the earliest of a flow's MAX_DURATION SLAs; each is still evaluated on firing to
  pick the violation, matching Kestra.
