//! `sla:` — Kestra's flow-level service-level agreements, **one of the two
//! kinds evaluated and the other refused by name**.
//!
//! kestra: `core/src/main/java/io/kestra/core/models/flows/sla/` (`SLA`,
//! `ExecutionChangedSLA`, `ExecutionMonitoringSLA`, `Violation`,
//! `types/{ExecutionAssertionSLA,MaxDurationSLA}`),
//! `executor/src/main/java/io/kestra/executor/SLAService.java`, and
//! `ExecutorService.{handleExecutionChangedSLA,processViolation}`.
//!
//! W1 ported `sla:` as a data shape ([`crate::models::Sla`]) and wrote that
//! *"evaluating an SLA against a running execution is W3/W8"*. This is that,
//! for exactly one of the two subtypes.
//!
//! # The two subtypes are two different mechanisms in the artifact, not two
//! cases of one
//!
//! That is the fact the rest of this module rests on, and it is read off the
//! `implements` clause rather than off the names:
//!
//! | subtype | interface | who evaluates it | when |
//! |---|---|---|---|
//! | `EXECUTION_ASSERTION` | `ExecutionChangedSLA` | `ExecutorService.handleExecutionChangedSLA`, on the executor's own message path | **every execution state change**, ahead of `process` (`ExecutionEventMessageHandler.java:244`) |
//! | `MAX_DURATION` | `ExecutionMonitoringSLA` | `DefaultExecutor.executionSLAMonitorLoop`, a **separate scheduled loop** (`DefaultExecutor.java:347`) | when a stored `SLAMonitor.deadline` expires against `Instant.now()` |
//!
//! `SLAService.evaluateExecutionChangedSLA` filters on
//! `ExecutionChangedSLA.class::isInstance`, so the message path **cannot** see
//! a `MAX_DURATION` at all; and the monitor loop reads one `SLA` by id and
//! never evaluates an assertion. Two constructs under one YAML key, and only
//! the first of them is a function of the execution's own state.
//!
//! # `MAX_DURATION` is refused by name, and the refusal is a MEASUREMENT
//!
//! **Five golden entries are held by a `MAX_DURATION` and not one of them can
//! be banked by any implementation — GIVEN THIS HARNESS.** The qualifier is
//! fix round 1's: the reason is a property of `oracle-exec/driver.rs` rather
//! than of egret, and a harness that stopped capping its `Sleep` would move
//! them, so *"permanently unbankable"* was the wrong word (that belongs to
//! `valids/loop-until-restart`, whose GOLDEN is the irreproducible part). The
//! five:
//!
//! * `valids/sla-max-duration-fail` (`PT0.5S` over a `Sleep: PT2S`),
//! * `valids/sla-subflow` (`PT1S` over `PT10S`),
//! * `valids/flow-concurrency-sla-fail-child` (`PT3S` over `PT10M`),
//! * `valids/sla-parent-flow` and `valids/flow-concurrency-sla-fail-parent`,
//!   which declare no `sla:` themselves and are held by the one in the child
//!   they call.
//!
//! `MaxDurationSLA.evaluate` is
//! `Duration.between(execution.getState().getStartDate(), Instant.now())
//! .compareTo(duration) > 0`, so it needs an **interval during which the
//! execution is non-terminal and longer than the bound**. The driver's registry
//! is built with `worker::handlers::sleep::Sleep::capped(Duration::ZERO)`,
//! which validates the duration exactly as the product handler does and then
//! waits `min(duration, ZERO)`; `Sleep::run` is synchronous inside one
//! `worker::tick` and writes **no** `TaskRun::not_before`. So the only task any
//! of these five flows has reaches its terminal inside the tick that started
//! it, and that interval does not exist.
//!
//! **The clock does move, and the refusal has to survive a reader who knows
//! that.** `driver::pass_time` rewinds `executions.created_at` by
//! `shortfall + 1` and calls `worker::resume`, so a deadline really does
//! elapse — **but only a deadline that was registered**. Its query is
//! `WHERE r.not_before_ms IS NOT NULL AND r.not_before_ms > (now - created_at)`,
//! and a capped `Sleep` registers none, so for these five flows `pass_time`
//! returns `Ok(false)` the first time it is asked and the driver's loop breaks.
//! The window is not *entered late* and it is not *missed*: there is nothing in
//! this harness that can advance an execution's clock while one of its runs is
//! in flight, because no run of these flows is ever in flight across a step.
//! `tests/executor.rs::the_max_duration_window_does_not_exist_in_this_harness`
//! is that sentence as a running program, with a control that reports a
//! non-zero count for a flow which *does* register a deadline.
//!
//! **That paragraph is about the four DECLARERS, and fix round 1 narrowed it.**
//! The two `*-parent` entries declare no `sla:`, are not in that test's
//! population, and *"no run of these flows is ever in flight across a step"* is
//! **false** for them — a `Subflow` run necessarily spans steps, which is how
//! it waits for its child. Their mechanism is different and stronger:
//! `pass_time`'s `WITH RECURSIVE` joins `e.parent_execution_id`, and a subflow
//! child is linked by `trigger_execution_id` (migration 0138's
//! `workflow_executions_one_link_kind` forbids both), so **the clock-advance
//! walk cannot reach the child at all** — true even if the child registered a
//! deadline. `the_two_sla_parents_are_held_by_a_child_that_ran_and_succeeded`
//! runs that exact CTE.
//!
//! This is `oracle-exec/README.md`'s **fifth** blindness mechanism — *the
//! harness compresses time* — with **effect 3** on the second axis that file
//! records: a golden entry exists, the ratchet speaks and is right about
//! Kestra, and the irreproducibility lives in the **harness**, so an
//! over-acceptance here is visible in one direction and the repair is a harness
//! change. (Fix round 1: effect is an axis in its own right, not a property of
//! mechanism 5 — mechanism 4 lands on effect 1, and what this file once called
//! a sixth mechanism is effect 2.) So no `MAX_DURATION` evaluator is written here: an
//! implementation nothing can score is the shape this programme has already
//! paid for three times, and a monitor loop keyed on wall-clock time is
//! something [`crate::executor::advance`] — pure over `(plan, state, now)`,
//! no I/O and no clock — cannot host in any case.
//!
//! # An SLA that cannot be evaluated is VIOLATED, and the checkout says the
//! opposite
//!
//! **W8 Task 6 shipped the opposite of this and defended it with an
//! assertion**; fix round 1 measured the artifact and inverted both. The
//! checkout at `96893b589a` reads
//!
//! ```java
//! } catch (Exception e) {
//!     runContext.logger().error("Ignoring SLA '{}' because of the error: {}", …);
//!     return Optional.<Violation> empty();
//! }
//! ```
//!
//! and **the running artifact does not**. Disassembled from `/app/kestra` in
//! `kestra/kestra@sha256:28f59bf1…` (`javap -p -c -v
//! io/kestra/executor/SLAService.class`), `lambda$evaluateExecutionChangedSLA$0`
//! has exception table `from 0 to 6 target 7 Class java/lang/Exception`, and
//! the handler at 7 logs
//!
//! ```text
//! SLA '{}' could not be evaluated and is treated as violated: {}
//! ```
//!
//! then builds `new Violation(sla.getId(), sla.getBehavior(), sla.getLabels(),
//! <concat>)` and `areturn`s `Optional.of(…)` at 69–72. **There is no
//! `Optional.empty()` anywhere on that path** — the method's only other
//! `areturn` is the success path at 6. The `<concat>` is bootstrap method #5,
//! recipe `SLA could not be evaluated: \u0001` over `e.getMessage()`, which is
//! the [`Violation::reason`] this module now builds verbatim.
//!
//! This is the third time on this programme that **the artifact is not the
//! checkout** (after `Sleep`'s `@DurationMin` type-use annotation and `Pause`'s
//! `behavior:`), and it is the first time the difference was a *behavioural
//! inversion* rather than a missing constraint.
//!
//! **Why it matters more than its size:** `assert: "{{ undefined }}"` with
//! `behavior: FAIL` is FAILED by the artifact. Skipping it runs the flow to
//! completion — over-acceptance, and the ratchet cannot see it, because no
//! corpus `sla:` names anything that does not resolve.
//!
//! **The absent `assert:` goes the same way, and fix round 2 MEASURED which
//! road** — W8 Task 6 fix round 1 wrote *"which road it takes is unmeasured"*
//! with the disassembler already open, which made it a derivation that did not
//! need to be one.
//!
//! `@NotNull @NotEmpty` in Java and unchecked by `spec::validate`, so it is
//! reachable from a source that never went through publish — which the oracle's
//! driver is. `ExecutionAssertionSLA.evaluate` calls
//! `runContext.render(this.get_assert())` on a null, and the chain is
//! **road 1, null-in-null-out, no throw**, disassembled from the pin:
//!
//! * `DefaultRunContext.render(String)` → `VariableRenderer.render(String, Map)`
//!   → `render(String, Map, boolean)`;
//! * that overload opens `0: aload_1; 1: ifnonnull 6; 4: aconst_null;
//!   5: areturn` — **a null argument returns null and raises nothing**;
//! * `TruthUtils.isTruthy(null)` is `false` (`aload_0; ifnull 23` → `iconst_0`);
//! * so `evaluate` takes its violation arm and the artifact's `reason` is
//!   bootstrap #0's `assertion is false: \u0001.` over a null `get_assert()` —
//!   **`"assertion is false: null."`**, *not* the catch's
//!   `SLA could not be evaluated: …`.
//!
//! **egret emits the catch's wording here and the artifact emits the
//! assertion's — a measured divergence, and the only one this module knowingly
//! carries.** It is record-only because nothing can observe it:
//! `worker::claim::sla_terminal` keeps `Violation::behavior` and discards
//! `reason`, so the two strings produce the identical execution state. A future
//! task that makes a `reason` observable — a log line, an execution label —
//! owes this string an alignment.
//!
//! # What is NOT ported from `processViolation`, named rather than implied
//!
//! * **`violation.labels()`.** `processViolation` appends the violated SLA's
//!   labels to the execution's. `workflow.executions` has no labels column and
//!   nothing in the golden compares labels, so a `behavior: NONE` violation —
//!   `valids/sla-execution-condition`'s second SLA is exactly that — is a
//!   complete no-op here. It is reachable only when it is the FIRST violation,
//!   which for that flow it never is.
//! * **`markAs`'s task-run half.** Kestra also pushes the new state onto
//!   `execution.findLastNotTerminated()` and emits an `ExecutionKilledExecution`
//!   with `isOnKillCascade`. Both golden entries this module banks violate at
//!   `CREATED` with **zero** task runs (`"runs": []`), so nothing in the
//!   corpus can see either half, and the kill queue is a subsystem egret does
//!   not have. An execution that cancels with a run still going therefore
//!   leaves that run where it was — recorded as a divergence rather than
//!   guessed at.

use crate::executor::RunState;
use crate::models::{Flow, Label, Property, Sla, SlaBehavior};
use crate::trigger::duration::parse_duration;
use chrono::TimeDelta;

/// `io.kestra.core.models.flows.sla.Violation` — `(slaId, behavior, labels,
/// reason)`.
///
/// The `reason` is carried even though nothing compares it: it is the string
/// `SLAService` logs, and a violation that could not say why it fired would be
/// unusable from a product log.
///
/// `PartialEq` and not `Eq`: `models::Label` is `PartialEq` only, and widening
/// a W1 model to satisfy a derive in W8 would be this crate's tail wagging its
/// own dog.
#[derive(Debug, Clone, PartialEq)]
pub struct Violation {
    pub sla_id: String,
    pub behavior: Option<SlaBehavior>,
    pub labels: Vec<Label>,
    pub reason: String,
}

/// **The first `ExecutionChangedSLA` violation this flow has, or none.**
///
/// `SLAService.evaluateExecutionChangedSLA` collects every violation and
/// `ExecutorService.handleExecutionChangedSLA` then takes
/// `violations.getFirst()` — *"For now, we only consider the first violation to
/// be capable of updating the execution. Other violations would only be
/// logged."* Since nothing here logs, collecting the rest would be building a
/// list to throw away, and **short-circuiting is observably the same thing**:
/// the later ones cannot affect the execution.
///
/// `render` is the caller's renderer for one `Property<String>`, returning
/// `Err(message)` for a render that will not resolve. **That is a VIOLATION,
/// not a skip** — see this module's *An SLA that cannot be evaluated is
/// VIOLATED* section for the bytecode, and for why W8 Task 6's first answer
/// (skip) was both wrong and asserted as an invariant. The `Err` payload is
/// Java's `e.getMessage()` and lands in [`Violation::reason`] behind the same
/// `SLA could not be evaluated: ` prefix the artifact concatenates.
///
/// It happens to agree with what a `runIf:` does with the same accident
/// (`render::render_run_if` fails the run), but they are different Java and the
/// agreement is a coincidence rather than a shared rule.
///
/// A `MAX_DURATION` is skipped, which is the `ExecutionChangedSLA.class
/// ::isInstance` filter and not a gap — see this module's doc.
pub fn first_execution_changed_violation(
    flow: &Flow,
    render: &mut dyn FnMut(&Property<String>) -> Result<String, String>,
) -> Option<Violation> {
    flow.sla.iter().find_map(|sla| match sla {
        // `ExecutionMonitoringSLA`, and the message path never sees one.
        Sla::MaxDuration { .. } => None,
        Sla::ExecutionAssertion { common, assert_ } => {
            let violated = |reason: String| {
                Some(Violation {
                    sla_id: common.id.clone(),
                    behavior: common.behavior,
                    labels: common.labels.clone(),
                    reason,
                })
            };
            // **An SLA that cannot be evaluated is VIOLATED** -- the artifact's
            // catch, not the checkout's. See the module doc; W8 Task 6 shipped
            // the opposite.
            let Some(assertion) = assert_.as_ref() else {
                return violated(UNEVALUABLE.to_string() + "assert is null");
            };
            let rendered = match render(assertion) {
                Ok(v) => v,
                Err(e) => return violated(format!("{UNEVALUABLE}{e}")),
            };
            // `TruthUtils.isTruthy`, which is the SAME predicate
            // `If`/`Switch`/`runIf:` use -- `executor::is_truthy`, measured
            // against the running artifact over 38 rows including the eleven
            // where Java's `String.trim()` and Rust's `str::trim()` disagree.
            // Calling it rather than copying it is what keeps one Java method
            // from having two answers in this crate. Verified again on the
            // artifact in fix round 1: `isTruthy` is `ifnull` then
            // `FALSE_VALUES.contains(trim())`, identical to the checkout.
            match crate::executor::is_truthy(&rendered) {
                true => None,
                // `ExecutionAssertionSLA.evaluate`'s own wording, over the
                // UNRENDERED source, which is what Java interpolates. Verified
                // against the artifact's bootstrap method #0, recipe
                // `assertion is false: \u0001.`
                false => violated(format!("assertion is false: {}.", assertion.source())),
            }
        }
    })
}

/// **The `MAX_DURATION` violation to act on at `elapsed`**, or none.
///
/// `MaxDurationSLA.evaluate`: `elapsed >= duration` is a violation, worded
/// `execution duration of {elapsed} exceed the maximum duration of {duration}.`
/// with both sides as `java.time.Duration.toString`. Pure: the caller reads the
/// clock (the DB's, so the waker's predicate and this agree).
///
/// Every reached SLA is a candidate, taken **shortest duration first**
/// (declaration order breaks a tie), and the first one that *acts*
/// (`FAIL`/`CANCEL`) wins. A reached `behavior: NONE` SLA is returned only when
/// no acting SLA is reached too, so a shortest `NONE` breach never shadows a
/// longer `FAIL`/`CANCEL` one that is reached at the same wake (KI-367). A
/// `NONE` breach that is not followed by a reached acting SLA is re-armed to
/// the next deadline by the caller, see [`next_max_duration_limit`].
///
/// A `duration:` that [`parse_duration`] refuses (fractional, past `P366D`, or
/// signed) is unevaluable and is skipped, so the flow runs with that SLA
/// left unenforced. Publish does NOT refuse it when it is still a valid
/// `java.time.Duration` (parity with Kestra); only a duration that is not a
/// valid `java.time.Duration` at all is refused (`sla_duration_invalid`). An
/// absent `duration:` is `sla_duration_required`.
pub fn max_duration_violation(slas: &[Sla], elapsed: TimeDelta) -> Option<Violation> {
    let mut reached: Vec<(TimeDelta, &crate::models::SlaCommon)> = max_duration_limits(slas)
        .filter(|(limit, _)| elapsed >= *limit)
        .collect();
    // Stable: equal durations keep their declaration order.
    reached.sort_by_key(|(limit, _)| *limit);
    let (limit, common) = reached
        .iter()
        .find(|(_, c)| state_for(c.behavior).is_some())
        .or_else(|| reached.first())?;
    Some(Violation {
        sla_id: common.id.clone(),
        behavior: common.behavior,
        labels: common.labels.clone(),
        reason: format!(
            "execution duration of {} exceed the maximum duration of {}.",
            java_duration_string(elapsed),
            java_duration_string(*limit)
        ),
    })
}

/// **The nearest `MAX_DURATION` limit still ahead of `elapsed`**, or none.
///
/// The single `sla_deadline` column holds ONE instant, so after a breach that
/// does not end the execution (`behavior: NONE`) the waker re-arms it to this
/// limit and each remaining SLA still gets its own turn (KI-367). Strictly
/// after `elapsed`, so a re-armed deadline is never already due.
pub fn next_max_duration_limit(slas: &[Sla], elapsed: TimeDelta) -> Option<TimeDelta> {
    max_duration_limits(slas)
        .map(|(limit, _)| limit)
        .filter(|limit| *limit > elapsed)
        .min()
}

/// Every parseable `MAX_DURATION` as `(limit, its common fields)`, declaration order.
fn max_duration_limits(
    slas: &[Sla],
) -> impl Iterator<Item = (TimeDelta, &crate::models::SlaCommon)> {
    slas.iter().filter_map(|sla| match sla {
        Sla::MaxDuration { common, duration } => {
            Some((parse_duration(duration.as_deref()?).ok()?, common))
        }
        Sla::ExecutionAssertion { .. } => None,
    })
}

/// `java.time.Duration.toString` of a non-negative duration, truncated to
/// milliseconds: `PT1H30M`, `PT1.5S`, `PT0.001S`, `PT0S`. Days normalise to
/// hours (`PT24H`); zero components are omitted.
pub fn java_duration_string(d: TimeDelta) -> String {
    let total_ms = d.num_milliseconds().max(0);
    if total_ms == 0 {
        return "PT0S".into();
    }
    let (h, m) = (total_ms / 3_600_000, (total_ms % 3_600_000) / 60_000);
    let (s, ms) = ((total_ms % 60_000) / 1000, total_ms % 1000);
    let mut out = String::from("PT");
    if h != 0 {
        out.push_str(&format!("{h}H"));
    }
    if m != 0 {
        out.push_str(&format!("{m}M"));
    }
    if s != 0 || ms != 0 {
        if ms == 0 {
            out.push_str(&format!("{s}S"));
        } else {
            let frac = format!("{ms:03}");
            out.push_str(&format!("{s}.{}S", frac.trim_end_matches('0')));
        }
    }
    out
}

/// The artifact's prefix for a `Violation` built by the catch — bootstrap
/// method #5's recipe, `SLA could not be evaluated: \u0001`, with the
/// placeholder being `e.getMessage()`.
const UNEVALUABLE: &str = "SLA could not be evaluated: ";

/// **The state `ExecutorService.processViolation` puts the execution into**, or
/// `None` for a violation that changes no state.
///
/// `FAIL -> markAs(FAILED)`, `CANCEL -> markAs(CANCELLED)`, `NONE -> the
/// execution unchanged`. `None` is returned for `NONE` *and* for a violation
/// whose `behavior:` is absent: Kestra's field is `@NotNull` bean validation,
/// `spec::validate` refuses the flow with `sla_behavior_required`, and the Java
/// would `switch` on a null and throw — which is not a state this executor can
/// express and not one a published flow can reach.
pub fn state_for(behavior: Option<SlaBehavior>) -> Option<RunState> {
    match behavior? {
        SlaBehavior::Fail => Some(RunState::Failed),
        SlaBehavior::Cancel => Some(RunState::Cancelled),
        SlaBehavior::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SlaCommon;

    fn assertion(id: &str, behavior: Option<SlaBehavior>, source: &str) -> Sla {
        Sla::ExecutionAssertion {
            common: SlaCommon {
                id: id.to_string(),
                behavior,
                labels: Vec::new(),
            },
            assert_: Some(Property::from_source(source.to_string())),
        }
    }

    fn max_duration(id: &str) -> Sla {
        Sla::MaxDuration {
            common: SlaCommon {
                id: id.to_string(),
                behavior: Some(SlaBehavior::Fail),
                labels: Vec::new(),
            },
            duration: Some("PT0.001S".to_string()),
        }
    }

    fn flow_with(sla: Vec<Sla>) -> Flow {
        let mut f: Flow = crate::spec::parse(
            "id: f\nnamespace: n\ntasks:\n  - id: t\n    type: io.kestra.plugin.core.log.Log\n    message: x\n",
        )
        .expect("the fixture flow must parse");
        f.sla = sla;
        f
    }

    /// Render the source verbatim — the identity a literal `Property` has
    /// anyway (`Property::render`'s "a source with no `{` renders to itself").
    fn verbatim(p: &Property<String>) -> Result<String, String> {
        Ok(p.source().to_string())
    }

    /// **The whole of `processViolation`'s state half, both directions.**
    ///
    /// One-sided would pass on a function that answered `None` to everything,
    /// which is the shape of the two rows that matter here.
    #[test]
    fn each_behavior_maps_to_the_state_kestra_marks_the_execution_as() {
        assert_eq!(
            state_for(Some(SlaBehavior::Fail)),
            Some(RunState::Failed),
            "`case FAIL -> markAs(FAILED)`"
        );
        assert_eq!(
            state_for(Some(SlaBehavior::Cancel)),
            Some(RunState::Cancelled),
            "`case CANCEL -> markAs(CANCELLED)`, which is the whole reason \
             `RunState::Cancelled` exists"
        );
        assert_eq!(
            state_for(Some(SlaBehavior::None)),
            None,
            "`case NONE -> executor.getExecution()` -- unchanged. Only the \
             labels move, and this crate has nowhere to put them"
        );
        assert_eq!(
            state_for(None),
            None,
            "an absent `behavior:` -- `spec::validate` refuses it at publish; \
             here it must not invent a terminal"
        );
    }

    /// **A falsy assertion violates and a truthy one does not**, with the
    /// truthy row as the control that stops an always-violating implementation
    /// passing.
    #[test]
    fn a_falsy_assertion_is_the_violation_and_a_truthy_one_is_not() {
        let violated = first_execution_changed_violation(
            &flow_with(vec![assertion("a", Some(SlaBehavior::Cancel), "false")]),
            &mut verbatim,
        )
        .expect("`false` is falsy and must violate");
        assert_eq!(violated.sla_id, "a");
        assert_eq!(violated.behavior, Some(SlaBehavior::Cancel));
        assert_eq!(
            violated.reason, "assertion is false: false.",
            "`ExecutionAssertionSLA.evaluate`'s own sentence, over the \
             unrendered source"
        );
        assert_eq!(
            first_execution_changed_violation(
                &flow_with(vec![assertion("a", Some(SlaBehavior::Cancel), "true")]),
                &mut verbatim,
            ),
            None
        );
    }

    /// **`TruthUtils`'s four exact strings, not a boolean parse** — the rows
    /// that separate the two readings.
    ///
    /// `"abc"` and `"null"` are TRUTHY on the artifact, so an implementation
    /// that parsed the rendered text as a boolean and treated a parse failure
    /// as false would violate on both. The padded row pins that there is a trim
    /// at all.
    #[test]
    fn truthiness_is_kestras_and_not_a_boolean_parse() {
        for truthy in ["true", "abc", "null", "1", "00", "FALSE", " true "] {
            assert_eq!(
                first_execution_changed_violation(
                    &flow_with(vec![assertion("a", Some(SlaBehavior::Cancel), truthy)]),
                    &mut verbatim,
                ),
                None,
                "{truthy:?} is truthy to `TruthUtils.isTruthy` and must not violate"
            );
        }
        for falsy in ["false", "0", "-0", "", "  false  "] {
            assert!(
                first_execution_changed_violation(
                    &flow_with(vec![assertion("a", Some(SlaBehavior::Cancel), falsy)]),
                    &mut verbatim,
                )
                .is_some(),
                "{falsy:?} is falsy to `TruthUtils.isTruthy` and must violate"
            );
        }
    }

    /// **A `MAX_DURATION` is not evaluated here, and the control is an
    /// assertion in the same list that IS.**
    ///
    /// A zero alone cannot tell "the filter works" from "nothing is ever
    /// evaluated": the second row supplies a violation through the same call.
    #[test]
    fn a_max_duration_is_filtered_out_and_an_assertion_beside_it_is_not() {
        assert_eq!(
            first_execution_changed_violation(&flow_with(vec![max_duration("d")]), &mut verbatim),
            None,
            "`ExecutionChangedSLA.class::isInstance` excludes it; it is the \
             SLA MONITOR's, and this harness has no window for it -- see the \
             module doc"
        );
        let both = first_execution_changed_violation(
            &flow_with(vec![
                max_duration("d"),
                assertion("a", Some(SlaBehavior::Fail), "false"),
            ]),
            &mut verbatim,
        )
        .expect("the assertion behind the MAX_DURATION must still be reached");
        assert_eq!(
            both.sla_id, "a",
            "the filter must SKIP a `MAX_DURATION` rather than stop at it"
        );
    }

    /// **Only the first violation is returned** — `violations.getFirst()`.
    ///
    /// Both SLAs below violate, and they carry different behaviours, so a
    /// reader that took the last one would produce a different terminal.
    #[test]
    fn the_first_violation_wins_and_the_second_is_not_consulted() {
        let v = first_execution_changed_violation(
            &flow_with(vec![
                assertion("first", Some(SlaBehavior::Cancel), "false"),
                assertion("second", Some(SlaBehavior::Fail), "false"),
            ]),
            &mut verbatim,
        )
        .expect("both violate");
        assert_eq!(
            (v.sla_id.as_str(), v.behavior),
            ("first", Some(SlaBehavior::Cancel))
        );
        assert_eq!(state_for(v.behavior), Some(RunState::Cancelled));

        // …and declaration order is what decides it, not the behaviour.
        let swapped = first_execution_changed_violation(
            &flow_with(vec![
                assertion("second", Some(SlaBehavior::Fail), "false"),
                assertion("first", Some(SlaBehavior::Cancel), "false"),
            ]),
            &mut verbatim,
        )
        .expect("both violate");
        assert_eq!(swapped.sla_id, "second");
        assert_eq!(state_for(swapped.behavior), Some(RunState::Failed));
    }

    /// **A violating SLA that is not first does not reach the execution, and a
    /// NON-violating first one does not hide it.**
    ///
    /// `valids/sla-execution-condition`'s exact shape: two assertions, the
    /// first `CANCEL` and the second `NONE` with labels. Driven with the input
    /// the harvest posted, the first violates; driven with the alternative the
    /// Kestra test posts for the LABEL case, the first does not and the second
    /// does — and the answer is then `None`, which is why that alternative
    /// leaves no trace the oracle could compare.
    #[test]
    fn a_none_behaviour_violation_changes_no_state_even_when_it_is_first() {
        let v = first_execution_changed_violation(
            &flow_with(vec![
                assertion("cancel", Some(SlaBehavior::Cancel), "true"),
                assertion("label", Some(SlaBehavior::None), "false"),
            ]),
            &mut verbatim,
        )
        .expect("the second violates");
        assert_eq!(v.sla_id, "label");
        assert_eq!(
            state_for(v.behavior),
            None,
            "`behavior: NONE` only adds labels, and this crate has nowhere to \
             put them -- the execution runs to completion"
        );
    }

    /// **A render that will not resolve VIOLATES the SLA** — W8 Task 6 fix
    /// round 1, and this test is the inversion of the one that shipped.
    ///
    /// # It was asserted the other way, and that is worse than not asserting it
    ///
    /// W8 Task 6 shipped `an_unrenderable_assertion_is_skipped_rather_than_violated`,
    /// whose message read *"Kestra logs the error and yields
    /// `Optional.empty()`; it does NOT fail the execution"*. That is the
    /// **checkout's** catch and **not the artifact's**: disassembled from
    /// `/app/kestra` in `kestra/kestra@sha256:28f59bf1…`,
    /// `SLAService.lambda$evaluateExecutionChangedSLA$0`'s handler builds a
    /// `Violation` and `Optional.of`s it, with no `Optional.empty()` anywhere
    /// on that path. So `assert: "{{ undefined }}"` with `behavior: FAIL` is
    /// FAILED by the artifact and was run to completion by egret.
    ///
    /// **The assertion is what made it expensive.** This branch's rule is that
    /// a wrong assertion converts a divergence into a defended invariant: the
    /// next reader gets a green test telling them not to look. It is inverted
    /// here rather than deleted, so the correction sits at the site that
    /// carried the error.
    ///
    /// **Two controls, and the second one changed DIRECTION with the fix.** A
    /// truthy SLA before the unrenderable one proves the walk reaches it; and
    /// because an un-evaluable SLA is now a violation, it is also the FIRST
    /// violation, so a later violating SLA must not be the answer — which is
    /// the half the old test asserted the other way round.
    #[test]
    fn an_unrenderable_assertion_is_treated_as_violated() {
        let mut render = |p: &Property<String>| match p.source() {
            "{{ nosuch }}" => Err("nosuch is undefined".to_string()),
            other => Ok(other.to_string()),
        };
        let v = first_execution_changed_violation(
            &flow_with(vec![assertion(
                "bad",
                Some(SlaBehavior::Fail),
                "{{ nosuch }}",
            )]),
            &mut render,
        )
        .expect("the artifact treats an un-evaluable SLA as VIOLATED");
        assert_eq!(v.sla_id, "bad");
        assert_eq!(state_for(v.behavior), Some(RunState::Failed));
        assert_eq!(
            v.reason, "SLA could not be evaluated: nosuch is undefined",
            "the artifact's bootstrap method #5, recipe \
             `SLA could not be evaluated: \\u0001` over `e.getMessage()`"
        );

        // Control A: the walk REACHES an unrenderable SLA that is not first, so
        // the violation is not merely "the first SLA always wins".
        let after_truthy = first_execution_changed_violation(
            &flow_with(vec![
                assertion("ok", Some(SlaBehavior::Cancel), "true"),
                assertion("bad", Some(SlaBehavior::Fail), "{{ nosuch }}"),
            ]),
            &mut render,
        )
        .expect("a truthy SLA does not stop the walk");
        assert_eq!(after_truthy.sla_id, "bad");

        // Control B, the one that flipped: it STOPS there. A later violating
        // SLA carrying a DIFFERENT behaviour must not be the answer.
        let stops = first_execution_changed_violation(
            &flow_with(vec![
                assertion("bad", Some(SlaBehavior::Fail), "{{ nosuch }}"),
                assertion("later", Some(SlaBehavior::Cancel), "false"),
            ]),
            &mut render,
        )
        .expect("both violate");
        assert_eq!(
            (stops.sla_id.as_str(), state_for(stops.behavior)),
            ("bad", Some(RunState::Failed)),
            "`violations.getFirst()`, and the un-evaluable one IS a violation"
        );
    }

    /// **An absent `assert:` is violated, and fix round 2 measured WHICH road
    /// the artifact takes** — fix round 1 said both roads agree and left it
    /// there, which was true but weaker than the evidence available.
    ///
    /// Disassembled from the pin: `VariableRenderer.render(String, Map, boolean)`
    /// opens `aload_1; ifnonnull 6; aconst_null; areturn`, so a null renders to
    /// null and nothing is thrown; `TruthUtils.isTruthy(null)` is `false`; and
    /// `evaluate` takes its own violation arm. **Road 1**, and the artifact's
    /// `reason` is therefore `"assertion is false: null."`.
    ///
    /// **egret's `reason` here is the CATCH's wording and diverges** — a
    /// measured divergence, not an unknown. This test asserts only
    /// `(sla_id, state)`, which is everything `sla_terminal` keeps, so the
    /// divergence is unobservable and the string is not asserted. See the
    /// module doc.
    #[test]
    fn an_absent_assertion_is_violated_by_either_java_road() {
        let v = first_execution_changed_violation(
            &flow_with(vec![Sla::ExecutionAssertion {
                common: SlaCommon {
                    id: "noassert".to_string(),
                    behavior: Some(SlaBehavior::Cancel),
                    labels: Vec::new(),
                },
                assert_: None,
            }]),
            &mut verbatim,
        )
        .expect("an absent `assert:` cannot be silently skipped");
        assert_eq!(
            (v.sla_id.as_str(), state_for(v.behavior)),
            ("noassert", Some(RunState::Cancelled))
        );
        // The control: a PRESENT truthy assertion of the same shape does not
        // violate, so this is not an implementation that violates everything.
        assert_eq!(
            first_execution_changed_violation(
                &flow_with(vec![assertion("a", Some(SlaBehavior::Cancel), "true")]),
                &mut verbatim
            ),
            None
        );
    }

    /// A flow with no `sla:` at all asks the renderer nothing —
    /// `handleExecutionChangedSLA`'s `ListUtils.isEmpty` short-circuit, and the
    /// reason `worker::claim::settle` can call this on all 294 corpus entries.
    #[test]
    fn a_flow_with_no_sla_never_renders_anything() {
        let mut calls = 0usize;
        let mut count = |p: &Property<String>| {
            calls += 1;
            Ok(p.source().to_string())
        };
        assert_eq!(
            first_execution_changed_violation(&flow_with(Vec::new()), &mut count),
            None
        );
        assert_eq!(calls, 0);
        // The control: one assertion and the renderer IS asked.
        let mut calls = 0usize;
        let mut count = |p: &Property<String>| {
            calls += 1;
            Ok(p.source().to_string())
        };
        assert_eq!(
            first_execution_changed_violation(
                &flow_with(vec![assertion("a", Some(SlaBehavior::Cancel), "true")]),
                &mut count
            ),
            None
        );
        assert_eq!(calls, 1, "a zero above must be falsifiable");
    }
    fn max_dur(id: &str, duration: &str) -> Sla {
        Sla::MaxDuration {
            common: SlaCommon {
                id: id.to_string(),
                behavior: Some(SlaBehavior::Fail),
                labels: Vec::new(),
            },
            duration: Some(duration.to_string()),
        }
    }

    #[test]
    fn java_duration_string_matches_java_time_duration_to_string() {
        use chrono::TimeDelta;
        for (d, want) in [
            (TimeDelta::zero(), "PT0S"),
            (TimeDelta::seconds(5400), "PT1H30M"),
            (TimeDelta::milliseconds(1), "PT0.001S"),
            (TimeDelta::milliseconds(1500), "PT1.5S"),
            (TimeDelta::seconds(86400), "PT24H"),
            (TimeDelta::seconds(3600), "PT1H"),
            (TimeDelta::seconds(3605), "PT1H5S"),
            (TimeDelta::seconds(90), "PT1M30S"),
        ] {
            assert_eq!(java_duration_string(d), want, "{d:?}");
        }
    }

    #[test]
    fn max_duration_violation_fires_once_elapsed_reaches_the_duration() {
        use chrono::TimeDelta;
        let slas = vec![max_dur("slow", "PT1H")];
        let v = max_duration_violation(&slas, TimeDelta::hours(2)).expect("violated");
        assert_eq!(v.sla_id, "slow");
        assert_eq!(v.behavior, Some(SlaBehavior::Fail));
        assert!(v.labels.is_empty());
        assert_eq!(
            v.reason,
            "execution duration of PT2H exceed the maximum duration of PT1H."
        );
        assert_eq!(max_duration_violation(&slas, TimeDelta::minutes(59)), None);
    }

    #[test]
    fn max_duration_violation_takes_the_first_exceeded_sla() {
        use chrono::TimeDelta;
        let slas = vec![max_dur("short", "PT30M"), max_dur("long", "PT1H")];
        let v = max_duration_violation(&slas, TimeDelta::minutes(45)).expect("violated");
        assert_eq!(v.sla_id, "short");
    }

    fn max_dur_b(id: &str, duration: &str, behavior: SlaBehavior) -> Sla {
        Sla::MaxDuration {
            common: SlaCommon {
                id: id.to_string(),
                behavior: Some(behavior),
                labels: Vec::new(),
            },
            duration: Some(duration.to_string()),
        }
    }

    #[test]
    fn a_reached_none_sla_does_not_shadow_a_reached_fail_sla() {
        use chrono::TimeDelta;
        let slas = vec![
            max_dur_b("soft", "PT30M", SlaBehavior::None),
            max_dur_b("hard", "PT1H", SlaBehavior::Fail),
        ];
        let v = max_duration_violation(&slas, TimeDelta::hours(2)).expect("violated");
        assert_eq!(v.sla_id, "hard");
        assert_eq!(v.behavior, Some(SlaBehavior::Fail));
        assert_eq!(
            v.reason,
            "execution duration of PT2H exceed the maximum duration of PT1H."
        );
    }

    #[test]
    fn a_lone_reached_none_sla_is_still_reported() {
        use chrono::TimeDelta;
        let slas = vec![
            max_dur_b("soft", "PT30M", SlaBehavior::None),
            max_dur_b("hard", "PT1H", SlaBehavior::Fail),
        ];
        let v = max_duration_violation(&slas, TimeDelta::minutes(45)).expect("violated");
        assert_eq!(v.sla_id, "soft");
        assert_eq!(state_for(v.behavior), None);
    }

    #[test]
    fn reached_acting_slas_are_taken_shortest_first_regardless_of_declaration_order() {
        use chrono::TimeDelta;
        let slas = vec![
            max_dur_b("cancel-long", "PT2H", SlaBehavior::Cancel),
            max_dur_b("fail-short", "PT1H", SlaBehavior::Fail),
        ];
        let v = max_duration_violation(&slas, TimeDelta::hours(3)).expect("violated");
        assert_eq!(v.sla_id, "fail-short");
        // Equal durations: declaration order.
        let tie = vec![
            max_dur_b("first", "PT1H", SlaBehavior::Cancel),
            max_dur_b("second", "PT1H", SlaBehavior::Fail),
        ];
        let v = max_duration_violation(&tie, TimeDelta::hours(1)).expect("violated");
        assert_eq!(v.sla_id, "first");
    }

    #[test]
    fn next_max_duration_limit_is_the_nearest_limit_strictly_ahead() {
        use chrono::TimeDelta;
        let slas = vec![
            max_dur_b("c", "PT3H", SlaBehavior::Fail),
            max_dur_b("a", "PT30M", SlaBehavior::None),
            max_dur_b("b", "PT1H", SlaBehavior::None),
            max_dur("bad", "PT1.5S"),
            assertion("x", Some(SlaBehavior::Fail), "false"),
        ];
        let at = |m| TimeDelta::minutes(m);
        assert_eq!(next_max_duration_limit(&slas, at(0)), Some(at(30)));
        // Exactly at a limit: that limit is reached, so the next one is ahead.
        assert_eq!(next_max_duration_limit(&slas, at(30)), Some(at(60)));
        assert_eq!(next_max_duration_limit(&slas, at(61)), Some(at(180)));
        assert_eq!(next_max_duration_limit(&slas, at(180)), None);
        assert_eq!(next_max_duration_limit(&[], at(0)), None);
    }

    #[test]
    fn max_duration_violation_ignores_an_unparseable_or_assertion_sla() {
        use chrono::TimeDelta;
        let big = TimeDelta::days(10);
        for d in ["PT1.5S", "P400D", "nonsense"] {
            assert_eq!(max_duration_violation(&[max_dur("x", d)], big), None, "{d}");
        }
        assert_eq!(
            max_duration_violation(&[assertion("a", Some(SlaBehavior::Fail), "false")], big),
            None
        );
        let none = Sla::MaxDuration {
            common: SlaCommon {
                id: "n".into(),
                behavior: Some(SlaBehavior::Fail),
                labels: Vec::new(),
            },
            duration: None,
        };
        assert_eq!(max_duration_violation(&[none], big), None);
    }
}
