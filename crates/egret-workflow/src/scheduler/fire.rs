//! `fire_due`: fire every due `Schedule` trigger once, one trigger per
//! transaction (spec §4, §5).

use std::collections::BTreeMap;

use chrono::{DateTime, SecondsFormat, Utc};
use egret_core::{Error, Result};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::http::{
    build_request, headers_output, read_capped, transport_message, HttpSpec, MaskSet,
};
use crate::models::{HttpTrigger, Schedule, Trigger, TriggerKind};
use crate::repo::{flow_cols, FlowRow};
use crate::runners::secrets::{render_with_secrets, SecretSource};
use crate::trigger::{
    tick, BackfillEnd, FixedClock, RecoverMissed, ScheduleTrigger, ScheduledExecution, TickOutcome,
    TriggerState,
};
use crate::worker::handlers::http::MAX_BODY_BYTES;
use crate::worker::txn::{transaction, Ended, Fetched, Finish, Isolation, Txn};
use crate::worker::{start_execution_in_with, NewExecution};

// The off switches' SQL, the feature key and the start classification are
// shared with the Flow-trigger processor (W13a Task 4); see `start.rs`.
use super::backfill::BackfillRow;
use super::start::{classify, flow_is_on, workflows_feature_default, Started, WORKFLOWS_FEATURE};

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(anyhow::anyhow!("{e}"))
}

/// Kestra's `Schedule` type name, as stored in `execution_trigger.type` and
/// matched by `workflow_executions_scheduled_date_iff_schedule`.
pub(crate) const SCHEDULE_TYPE: &str = "io.kestra.plugin.core.trigger.Schedule";
/// Package 11e: a `ScheduleOnDates` fire. Admitted by migration 0244's
/// broadened `workflow_executions_scheduled_date_iff_schedule`.
pub(crate) const SCHEDULE_ON_DATES_TYPE: &str = "io.kestra.plugin.core.trigger.ScheduleOnDates";

/// Package 11b: the most `when` candidates one `fire_due` pass walks before it
/// parks. A long-idle Schedule with an always-falsy `when` (a one-minute cron
/// idle for a year is ~525 000 ticks) could otherwise render its whole backlog
/// under one claim's transaction, holding the trigger row locked for tens of
/// seconds. The walk instead parks on the last falsy candidate -- still `<=
/// now`, so re-claimed on the next pass -- and resumes from there.
/// `Cron::next_after` is strict, so the resumed walk makes progress and skips
/// no candidate; only the pass boundary moves. This is the walk's hard stop,
/// standing in for the no-`when` path's `run_until_idle` `max_passes`.
pub const MAX_WHEN_WALK_PER_PASS: u32 = 1024;

/// What one pass did, one count per claimed trigger.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PassReport {
    /// An execution was created and the dates advanced.
    pub fired: usize,
    /// The tick was consumed without an execution: `tick` skipped it, or its
    /// inputs were refused (spec §5), or the unique index showed the tick
    /// already had its execution. The reason is in `last_error`.
    pub skipped: usize,
    /// The trigger could not be fired, reason in `last_error`. Either it was
    /// taken off the queue (`next_evaluation_date = NULL`: the source does not
    /// parse, resolve or plan) or, for any other failure, its dates were left
    /// alone so the next pass retries the same tick.
    pub errored: usize,
    /// Nothing fired and nothing moved. Either the source disagrees with the
    /// row -- the trigger is off, no longer declared, or its `spec_key` is not
    /// the row's -- and `sync` re-ran for the flow (unless a writer held the
    /// flow row, which then puts the copy right itself); or the trigger's
    /// backfill was found paused by `fire_one`'s fresh read (a pause that
    /// committed between the claim's snapshot and its lock; W7f §3.6); or
    /// `tick` declined a row the claim found due (`NotDue`/`NotSchedulable`),
    /// which should not happen and is logged at warn.
    ///
    /// A trigger whose backfill is paused **before** the pass is not claimed
    /// at all (W7f D7) and is counted nowhere.
    pub frozen: usize,
    /// A due tick was held, nothing written: the trigger declares
    /// `allowConcurrent: false` (Kestra's default) and an execution it
    /// started is still live. The dates are left alone, so the tick is worked
    /// off, one per completion, by a later pass. Silent: no `last_error`.
    pub held: usize,
}

/// The claimed trigger and what the claim read with it, all under the row lock.
#[derive(sqlx::FromRow)]
struct Claimed {
    flow_id: Uuid,
    trigger_id: String,
    /// What `sync` last wrote. Compared with the source's own (final review
    /// I2): under `FOR UPDATE OF t` a claim that waited re-reads the NEWEST
    /// `t` but keeps its snapshot's `f`, so the two can disagree.
    spec_key: String,
    next_evaluation_date: Option<DateTime<Utc>>,
    evaluated_at: Option<DateTime<Utc>>,
    workspace_id: Uuid,
    source: String,
    namespace: String,
    flow_key: String,
    db_now: DateTime<Utc>,
}

enum Fate {
    Fired,
    Skipped,
    Errored,
    Frozen,
    /// `allowConcurrent: false` and a live execution of this trigger.
    Held,
}

/// What one claimed trigger resolved to under the claim's transaction.
///
/// A `Schedule`/`ScheduleOnDates` tick settles entirely inside the lock, so it
/// is always [`Step::Settled`]. A due `http.Trigger`, by contrast, must not
/// hold the row lock across its HTTP call (package 11e Task 3, the Task-2
/// load-bearing flag): the claim advances `next_evaluation_date += interval`
/// and COMMITS, then [`Step::Poll`] carries everything the poll needs so
/// [`fire_due`] can run it **outside** any transaction and start the execution
/// it fires in a fresh one. Plugin polling triggers (#18d-2b) share this shape
/// ([`PollJob::Plugin`]). A poll error never rolls the interval advance back:
/// the tick is consumed either way, as Kestra's next-interval scheduling does.
enum Step {
    Settled(Fate),
    Poll(PollJob),
}

/// What every out-of-lock poll needs about its trigger, read under the claim
/// (so the source is the one the lock vouched for) and carried out of the
/// committed transaction.
struct PollSite {
    flow_id: Uuid,
    trigger_id: String,
    workspace_id: Uuid,
    source: String,
    namespace: String,
    flow_key: String,
    /// The declared trigger (its `id`, `type`, `labels`, `failOnTriggerError`).
    trigger: Trigger,
}

/// The out-of-lock `http.Trigger` poll's job.
struct HttpPollJob {
    site: PollSite,
    http: HttpTrigger,
}

/// The out-of-lock plugin-trigger poll's job (#18d-2b).
struct PluginPollJob {
    site: PollSite,
    /// The `kestra.<FQCN>` type as written.
    r#type: String,
    /// The trigger's own properties (what the host is given).
    spec: serde_json::Value,
    /// The persisted `next_evaluation_date` the claim read (the host's
    /// `TriggerContext.nextExecutionDate`) and the claim's `now`.
    next_evaluation_date: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

/// A poll to run outside the lock.
enum PollJob {
    Http(Box<HttpPollJob>),
    Plugin(Box<PluginPollJob>),
}

/// One pass: every due trigger evaluated at most once. Returns when none is
/// left.
///
/// Each trigger is claimed, fired and advanced in **its own** transaction, so
/// the execution and the advance commit together or not at all (spec §4
/// point 1). `SKIP LOCKED` partitions the due set between replicas; `seen`
/// makes "at most once per pass" a property of the query, so a trigger that is
/// days behind -- always the oldest due row -- cannot take the whole pass.
///
/// A trigger whose transaction fails returns `Err` and ends the pass; its
/// rollback leaves the row as it was, so the next pass retries it.
///
/// # A miss is not a failed fire (W9c Task 9)
///
/// The fire's first settle renders through the transaction's cache
/// (`storage::prefetch`). A render that needs a read rolls the WHOLE
/// trigger transaction back -- the trigger row's lock with it -- in
/// `worker::txn::transaction!`, which fetches the read with nothing held and
/// claims again; the trigger is still the oldest due row, so it is claimed
/// again (another replica may take it in between, and then this pass fires
/// whatever it claims). The rolled-back attempt went on with a placeholder
/// for every read it missed (the user's ruling of 2026-10-08, "gather"), so
/// it may have classified a start that read a placeholder -- a fate, an
/// error recorded on the row -- and all of it is discarded with the
/// rollback: no `last_error`, no `errored`, and the trigger joins `seen`
/// only once an attempt commits.
pub async fn fire_due(pool: &PgPool) -> Result<PassReport> {
    let mut report = PassReport::default();
    let mut seen_flows: Vec<Uuid> = Vec::new();
    let mut seen_ids: Vec<String> = Vec::new();
    loop {
        let ended = transaction!(
            pool,
            Isolation::Default,
            |at| { claim_and_fire(at, &seen_flows, &seen_ids).await },
            |pf| {
                pf.fetch_pending().await?;
                Ok(Fetched::Again)
            }
        )?;
        let Ended::Done(fired) = ended else {
            return Err(Error::Internal(anyhow::anyhow!(
                "a schedule fire's plain fetch cannot give up"
            )));
        };
        let Some((flow_id, trigger_id, step)) = fired else {
            return Ok(report);
        };
        seen_flows.push(flow_id);
        seen_ids.push(trigger_id);
        // Package 11e Task 3: a due `http.Trigger` committed its interval
        // advance inside the claim above; the poll and the execution it fires
        // happen here, OUTSIDE the lock, so the row is not held across the HTTP
        // call. A poll error is already an advanced tick; it is never retried.
        let fate = match step {
            Step::Settled(fate) => fate,
            Step::Poll(job) => match job {
                PollJob::Http(job) => run_http_poll(pool, *job).await?,
                PollJob::Plugin(job) => run_plugin_poll(pool, *job, poll_runtime()).await?,
            },
        };
        match fate {
            Fate::Fired => report.fired += 1,
            Fate::Skipped => report.skipped += 1,
            Fate::Errored => report.errored += 1,
            Fate::Frozen => report.frozen += 1,
            Fate::Held => report.held += 1,
        }
    }
}

/// One attempt of [`fire_due`]'s transaction: claim the oldest due trigger
/// not yet seen, and fire it. `Rollback(None)` when nothing is due.
async fn claim_and_fire(
    at: &mut Txn,
    seen_flows: &[Uuid],
    seen_ids: &[String],
) -> Result<Finish<Option<(Uuid, String, Step)>>> {
    let claimed: Option<Claimed> = sqlx::query_as(concat!(
        "SELECT t.flow_id, t.trigger_id, t.spec_key, t.next_evaluation_date, t.evaluated_at, \
                    f.workspace_id, f.source, f.namespace, f.flow_id AS flow_key, \
                    now() AS db_now \
               FROM workflow.triggers t JOIN workflow.flows f ON f.id = t.flow_id \
              WHERE t.next_evaluation_date <= now() \
                AND NOT t.disabled \
                AND NOT EXISTS (SELECT 1 FROM workflow.trigger_backfills b \
                                 WHERE b.flow_id = t.flow_id AND b.trigger_id = t.trigger_id \
                                   AND b.paused) \
                AND",
        flow_is_on!("$3", "$4"),
        "AND (t.flow_id, t.trigger_id) NOT IN \
                    (SELECT * FROM unnest($1::uuid[], $2::text[])) \
              ORDER BY t.next_evaluation_date \
              LIMIT 1 \
              FOR UPDATE OF t SKIP LOCKED",
    ))
    .bind(seen_flows)
    .bind(seen_ids)
    .bind(WORKFLOWS_FEATURE)
    .bind(workflows_feature_default())
    .fetch_optional(at.conn())
    .await
    .map_err(db_err)?;
    let Some(c) = claimed else {
        return Ok(Finish::Rollback(None));
    };
    // The cache is this trigger's: a retry that claims another one (this
    // one was taken by another replica meanwhile) starts it over.
    at.gate()
        .prefetch()
        .bind(&format!("{}/{}", c.flow_id, c.trigger_id));
    // `poll` is set only by a due `http.Trigger` that advanced and wants to be
    // polled outside the lock; then its returned `Fate` is a placeholder the
    // poll replaces, and the committed transaction carries only the advance.
    let mut poll = None;
    let fate = fire_one(at, &c, &mut poll).await?;
    let step = match poll {
        Some(job) => Step::Poll(job),
        None => Step::Settled(fate),
    };
    Ok(Finish::Commit(Some((c.flow_id, c.trigger_id, step))))
}

/// Everything that happens to one claimed trigger, inside its transaction.
///
/// # A backfill (W7f §3.6)
///
/// After the claim, the trigger's backfill row is read with a fresh
/// statement. Every writer of that row holds the trigger row first (§3.11),
/// and this transaction holds it from the claim, so the read is current; it
/// does not lean on the claim's snapshot, whose other tables may be older
/// than the `t` an EvalPlanQual re-check gave it. A backfill paused there
/// writes nothing and is `Frozen`; so `tick` is never handed a paused window
/// and its `BackfillPaused` skip is unreachable here (the claim's `NOT
/// EXISTS` excludes the rest).
///
/// The tick's outcome is handled as for a live tick, and then, in the same
/// transaction and after the trigger row (the lock order of §3.11), the
/// backfill row is advanced to the window's next tick or, when the next tick
/// passes `window_end`, deleted, with the trigger's next date replaced by the
/// regular schedule's resume (§3.6). A refused start of a backfill tick ends
/// the backfill the same way, resuming as a delete does (D25). The early
/// returns (`take_off_queue`, `record_error`) leave the backfill row alone.
async fn fire_one(at: &mut Txn, c: &Claimed, poll_out: &mut Option<PollJob>) -> Result<Fate> {
    let flow = match crate::spec::parse(&c.source) {
        Ok(f) => f,
        Err(e) => {
            take_off_queue(
                at.conn(),
                c,
                &format!("the flow does not parse: {}", e.message),
            )
            .await?;
            return Ok(Fate::Errored);
        }
    };
    let trigger = flow.triggers.iter().find(|t| {
        t.id == c.trigger_id
            && (super::sync::is_schedulable(&t.kind) || super::sync::is_poller(&t.kind))
    });
    // The source read under the lock is the authority and the row is a copy
    // (spec §4 point 5). When the copy says "on" and the source says "off" --
    // or no longer declares this schedule at all, or declares it with a cron
    // the copy's `spec_key` does not describe -- nothing fires, the dates
    // stay, and `sync` puts the copy right. The last case is the stale-`f`
    // race (final review I2): firing would evaluate the old cron against the
    // new row and store its dates under the new key for good. `resync` is a
    // fresh statement, so it reads the committed source; it skips the `sync`
    // when a writer holds the flow row (see `resync`).
    let declared = trigger
        .filter(|t| !flow.disabled && !t.disabled)
        .filter(|t| match &t.kind {
            TriggerKind::HttpTrigger(h) => crate::trigger::http_trigger::spec_key(h) == c.spec_key,
            kind => super::sync::kind_spec_key(kind).as_deref() == Some(c.spec_key.as_str()),
        });
    let Some(trigger) = declared else {
        resync(at.conn(), c.flow_id).await?;
        return Ok(Fate::Frozen);
    };
    // Package 11e: a polling trigger takes the interval path, not a date tick.
    if let TriggerKind::HttpTrigger(h) = &trigger.kind {
        return fire_http_tick(at, c, trigger, h, poll_out).await;
    }
    if let TriggerKind::PluginTrigger { r#type, spec } = &trigger.kind {
        return fire_plugin_tick(at, c, trigger, r#type, spec, poll_out).await;
    }
    // A backfill belongs to a `Schedule` only (W7f §3.9); `schedule` is `None`
    // for a `ScheduleOnDates`, which has none to resume.
    let (schedule, trigger_inputs, trigger_type) = match &trigger.kind {
        TriggerKind::Schedule(s) => (Some(s), s.inputs.clone(), SCHEDULE_TYPE),
        TriggerKind::ScheduleOnDates(o) => (None, o.inputs.clone(), SCHEDULE_ON_DATES_TYPE),
        _ => unreachable!("filtered to schedulable kinds above"),
    };
    let resolved = match ScheduleTrigger::resolve(trigger) {
        Ok(r) => r,
        Err(e) => {
            take_off_queue(at.conn(), c, &e.to_string()).await?;
            return Ok(Fate::Errored);
        }
    };

    // §3.6: a fresh statement, after the claim's lock; every writer of the
    // backfill row holds the trigger row first (§3.11), so this read is
    // current. A pause that committed between the claim's snapshot and its
    // lock is seen here.
    #[cfg(any(test, feature = "test-util"))]
    hold::after_claim(c.flow_id).await;
    let backfill = if schedule.is_some() {
        super::backfill::read(at.conn(), c.flow_id, &c.trigger_id).await?
    } else {
        None
    };
    if backfill.as_ref().is_some_and(|b| b.paused) {
        return Ok(Fate::Frozen);
    }

    // Package 11d: `allowConcurrent` (Kestra default `false`) serialises a
    // trigger's executions. A due tick is HELD -- not fired, not advanced --
    // while any execution this trigger started is non-terminal; it is worked
    // off one tick per completion. Derived, no stored lock: `execution_is_idle`
    // (migration 0210) is the terminal test, its negation is "live". The
    // trigger row lock the claim holds makes the read race-free against a
    // second fire of the same trigger.
    if !trigger.allow_concurrent && has_live_execution(at, c).await? {
        return Ok(Fate::Held);
    }

    // The schedule's `inputs:` overlaid by the backfill's, key by key; the
    // template refusal applies to the merged result (§3.4).
    let mut inputs = trigger_inputs.unwrap_or_default();
    if let Some(over) = backfill.as_ref().and_then(|b| b.inputs.as_object()) {
        inputs = overlay_inputs(&inputs, over);
    }
    let refused = refuse_templated(&inputs);
    let state = TriggerState {
        namespace: c.namespace.clone(),
        flow_id: c.flow_key.clone(),
        trigger_id: c.trigger_id.clone(),
        next_evaluation_date: c.next_evaluation_date,
        evaluated_at: c.evaluated_at,
        backfill: backfill.as_ref().map(BackfillRow::window),
    };
    let mut t = tick(&resolved, &state, &inputs, &FixedClock(c.db_now));

    // Package 11b: honour a Schedule's `when`. `hasWhenCondition()` is
    // `getWhen() != null && !"true".equals(getWhen())`, so an absent `when`
    // and the literal default `"true"` are no condition and take the pure
    // `tick` path unchanged. A real condition is a skip-and-advance filter
    // evaluated HERE, in the IO half, which has a render context the pure
    // `tick`/`next_evaluation_date` do not: only candidate ticks whose `when`
    // renders truthy ever fire; the rest are walked past (Kestra's
    // `Schedule.findNextDateMatchingConditions`).
    //
    // Two bypasses, both deliberate. Templated inputs already consume the tick
    // below, so the walk is skipped for them (behaviour unchanged). A running
    // backfill also bypasses the filter entirely, mirroring `lateMaximumDelay`'s
    // `!in_backfill` bypass in `next_evaluation_date`: a backfill fires every
    // window tick regardless of `when` (the per-tick advance would otherwise
    // drop skipped window ticks for good, and undercount `ticks_done`; parity
    // with Kestra's backfill + `when` is left to a later package and documented).
    let mut when_fired_nothing = false;
    let mut when_capped = false;
    if refused.is_none() && backfill.is_none() {
        if let Some(when) = trigger
            .when
            .as_ref()
            .map(|w| w.source())
            .filter(|s| *s != "true")
        {
            let mut steps = 0u32;
            loop {
                let TickOutcome::Fired(e) = &t.outcome else {
                    // Non-`Fired` here is a `when`-skip park ONLY once the walk
                    // has advanced past a falsy candidate (`steps > 0`): the
                    // next candidate is in the future, so fire nothing and let
                    // the advanced `next_evaluation_date` stand for a later pass.
                    // On the FIRST tick, a NotDue/Skipped is a genuine claim
                    // race or `eval` skip, which the `match` below must handle
                    // exactly as the no-`when` path does -- so leave it alone.
                    if steps > 0 {
                        when_fired_nothing = true;
                    }
                    break;
                };
                let candidate = e.scheduled_date;
                match schedule_when_is_truthy(when, e) {
                    // Fail-safe, as `runIf` and the trigger labels do: a `when`
                    // that does not render fires nothing; the dates stay, so
                    // the next pass retries the same tick.
                    Err(why) => {
                        record_error(at.conn(), c, &why).await?;
                        return Ok(Fate::Errored);
                    }
                    // This candidate matches: fall through and fire it, with
                    // `next_evaluation_date` already past it.
                    Ok(true) => break,
                    Ok(false) => {
                        steps += 1;
                        if steps >= MAX_WHEN_WALK_PER_PASS {
                            // Per-pass cap (the walk's hard stop): a long-idle
                            // trigger must not render its whole backlog under one
                            // claim's transaction. Park on this falsy candidate --
                            // it is `<= now`, so the row is re-claimed at once --
                            // and continue the walk next pass. `Cron::next_after`
                            // is strict, so each pass makes progress and no
                            // candidate is skipped; only the pass boundary moves.
                            t.state.next_evaluation_date = Some(candidate);
                            when_capped = true;
                            break;
                        }
                        let advanced = t.state.clone();
                        t = tick(&resolved, &advanced, &inputs, &FixedClock(c.db_now));
                    }
                }
            }
        }
    }

    let mut refused_backfill = false;
    let (fate, last_error) = if when_capped {
        // The cap was hit mid-walk with no match yet. The dates advanced to the
        // last falsy candidate, which the next pass continues from; nothing
        // fired and there is nothing to record.
        (Fate::Frozen, None)
    } else if when_fired_nothing {
        // Evaluated, nothing matched: the state advanced over the skipped
        // ticks, no execution was created, and there is no error to record.
        (Fate::Skipped, None)
    } else {
        match t.outcome {
            // The claim's `WHERE` and `tick` read the same `now()`, and a
            // disabled trigger returned above, so neither can happen. If one did,
            // nothing is written: the row stays due, is claimed again next pass,
            // and says so here every time rather than passing as a quiet skip.
            declined @ (TickOutcome::NotDue | TickOutcome::NotSchedulable(_)) => {
                let outcome = format!("{declined:?}");
                // Loud in a debug build, so a test that ever reaches this fails.
                if cfg!(debug_assertions) {
                    panic!("tick declined a claimed trigger: {outcome}");
                }
                tracing::warn!(
                    flow_id = %c.flow_id,
                    trigger_id = %c.trigger_id,
                    outcome,
                    "tick declined a trigger the claim found due; nothing written"
                );
                return Ok(Fate::Frozen);
            }
            TickOutcome::Skipped(reason) => (Fate::Skipped, Some(format!("skipped: {reason:?}"))),
            // Refused inputs consume the tick (spec §5): the dates advance
            // exactly as `tick` computed them, and no execution is created.
            TickOutcome::Fired(_) if refused.is_some() => (Fate::Skipped, refused),
            TickOutcome::Fired(e) => {
                // Fail-safe: a label that does not render fires nothing; the dates
                // stay, so the next pass retries the same tick.
                let trigger_labels = match render_trigger_labels(&e, &trigger.labels) {
                    Ok(l) => l,
                    Err(why) => {
                        record_error(at.conn(), c, &why).await?;
                        return Ok(Fate::Errored);
                    }
                };
                match start(at, c, &e, trigger_type, backfill.as_ref(), trigger_labels).await? {
                    Started::Yes => (Fate::Fired, None),
                    // A unique index (the per-tick one, or the per-backfill-tick one
                    // for a backfill's fire) says this tick already has its
                    // execution: the tick is consumed, not refired and not taken off
                    // the queue.
                    // Under statement 1 of `scheduler`'s safety section this never
                    // happens, so it is a warning, not a routine skip.
                    Started::AlreadyFired(why) => {
                        tracing::warn!(
                            flow_id = %c.flow_id,
                            trigger_id = %c.trigger_id,
                            scheduled_date = %e.scheduled_date,
                            "a schedule tick that already has an execution was claimed again; consumed"
                        );
                        (Fate::Skipped, Some(why))
                    }
                    // Deterministic in the source: only the author's next save helps.
                    // A backfill tick's refusal ends the backfill instead (below): a
                    // save would re-derive the same tick with the same inputs, so
                    // taking the trigger off the queue would leave it stuck until the
                    // backfill was deleted (W7f §3.6, default decision 2026-10-15).
                    // A flow `check` blocked this tick (KI-114): consumed, logged to
                    // `last_error`, the trigger stays on the queue.
                    Started::Blocked(why) => (Fate::Skipped, Some(why)),
                    Started::Refused(why) if e.from_backfill && backfill.is_some() => {
                        refused_backfill = true;
                        (Fate::Errored, Some(format!("backfill ended: {why}")))
                    }
                    Started::Refused(why) => {
                        take_off_queue(at.conn(), c, &why).await?;
                        return Ok(Fate::Errored);
                    }
                    // Anything else may be transient (a timeout, a deadlock, a
                    // serialization failure). The dates stay, so the next pass fires
                    // this same tick again (spec §4 point 1); only the reason is kept.
                    Started::Failed(why) => {
                        record_error(at.conn(), c, &why).await?;
                        return Ok(Fate::Errored);
                    }
                }
            }
        }
    };

    let mut last_error = last_error;
    if let (Some(b), Some(schedule)) = (&backfill, schedule) {
        let ended = match (&t.state.backfill, refused_backfill) {
            // A refused start ends the backfill as a delete does: the unfired
            // `current_tick` and the rest of the window are dropped.
            (_, true) => Some(BackfillEnd::Deleted {
                current_tick: b.current_tick,
            }),
            // The window goes on: the row follows the trigger's next date.
            // `LEAST` (D21): `total_ticks` and this walk use the same cron
            // sequence, so the clamp should never bite; an unclamped write
            // that broke the table's CHECK would fail this transaction and
            // end every pass.
            (Some(next), false) => {
                sqlx::query(
                    "UPDATE workflow.trigger_backfills \
                        SET current_tick = $3, ticks_done = LEAST(ticks_done + 1, total_ticks), \
                            updated_at = now() \
                      WHERE flow_id = $1 AND trigger_id = $2",
                )
                .bind(c.flow_id)
                .bind(&c.trigger_id)
                .bind(next.current_date)
                .execute(at.conn())
                .await
                .map_err(db_err)?;
                None
            }
            // The next tick passed `window_end`: the backfill is complete.
            (None, false) => Some(BackfillEnd::Completed {
                window_end: b.window_end,
            }),
        };
        // Ended: the row goes, and the trigger's next date is the regular
        // schedule's resume, not `tick`'s first tick after now.
        if let Some(end) = ended {
            sqlx::query(
                "DELETE FROM workflow.trigger_backfills WHERE flow_id = $1 AND trigger_id = $2",
            )
            .bind(c.flow_id)
            .bind(&c.trigger_id)
            .execute(at.conn())
            .await
            .map_err(db_err)?;
            (t.state.next_evaluation_date, last_error) =
                backfill_ended(&resolved, schedule, b, end, c.db_now, last_error);
        }
    }

    sqlx::query(
        "UPDATE workflow.triggers \
            SET next_evaluation_date = $3, evaluated_at = $4, last_error = $5, updated_at = now() \
          WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(c.flow_id)
    .bind(&c.trigger_id)
    .bind(t.state.next_evaluation_date)
    .bind(t.state.evaluated_at)
    .bind(last_error)
    .execute(at.conn())
    .await
    .map_err(db_err)?;
    Ok(fate)
}

/// Where the regular schedule resumes when backfill `b` ends (W7f §3.6), and
/// the `last_error` to store with it.
///
/// `policy` is the trigger's `recoverMissedSchedules`; a value `from_model`
/// does not know is `ALL`, egret's behaviour wherever it does not apply the
/// property. No tick at all: off the queue (`None`) with `never_fires`.
///
/// The stored `previous_next_evaluation_date` is first snapped to the
/// current cron (its first tick at or after it; default decision
/// 2026-10-15): a cron changed since the backfill began must not queue the
/// regular schedule on a date that is not one of its ticks. No tick to snap
/// to: off the queue with `never_fires` (D20).
///
/// Shared with `sync`, which ends a backfill the same way on a cron change
/// (§3.7: complete, or over the cap).
pub(crate) fn backfill_ended(
    resolved: &ScheduleTrigger,
    schedule: &Schedule,
    b: &BackfillRow,
    end: BackfillEnd,
    now: DateTime<Utc>,
    last_error: Option<String>,
) -> (Option<DateTime<Utc>>, Option<String>) {
    let policy = RecoverMissed::from_model(schedule.recover_missed_schedules.as_ref())
        .unwrap_or(RecoverMissed::All);
    let next = resolved
        .first_tick_at_or_after(b.previous_next_evaluation_date)
        .and_then(|prev| {
            let from = TriggerState::resume_from(resolved, prev, end);
            TriggerState::resume_after_backfill(resolved, from, policy, now)
        });
    let last_error = match (next, last_error) {
        // Both kept, `never_fires` first: it is the state the row stays in.
        (None, Some(why)) => Some(format!(
            "{}; {why}",
            super::never_fires(schedule.cron.as_deref(), now)
        )),
        (None, None) => Some(super::never_fires(schedule.cron.as_deref(), now)),
        (Some(_), why) => why,
    };
    (next, last_error)
}

/// Create the execution inside a savepoint, so that whatever goes wrong in it
/// -- including a statement Postgres aborted -- can be rolled back while the
/// claim's transaction lives on to record what happened. The outer `Err` is a
/// failure of the transaction itself.
///
/// W9c Task 9: the savepoint is the attempt's ([`Txn::savepoint`]), so
/// the first settle renders under `fire_due`'s gate. A start whose render
/// missed is classified like any other -- with a placeholder it usually
/// starts -- and the gate rolls the whole attempt back, its fate with it.
///
/// A backfill's fire (`e.from_backfill`, with the row `fire_one` read)
/// carries the backfill's id and labels (NULL for an empty list); the
/// `execution_trigger` record is a live fire's (§3.2).
async fn start(
    at: &mut Txn,
    c: &Claimed,
    e: &ScheduledExecution,
    trigger_type: &str,
    backfill: Option<&BackfillRow>,
    trigger_labels: Vec<serde_json::Value>,
) -> Result<Started> {
    let backfill = backfill.filter(|_| e.from_backfill);
    // Kestra's order: the trigger's own labels, then the backfill's.
    let mut all = trigger_labels;
    if let Some(b) = backfill.and_then(|b| b.labels.as_array()) {
        all.extend(b.iter().cloned());
    }
    let labels = (!all.is_empty()).then(|| serde_json::Value::Array(all));
    let mut sp = at.savepoint().await?;
    let started = start_execution_in_with(
        &mut sp,
        NewExecution {
            workspace_id: c.workspace_id,
            flow_id: Some(c.flow_id),
            source: &c.source,
            inputs: serde_json::to_value(&e.inputs).map_err(|e| Error::Internal(e.into()))?,
            trigger: Some({
                let mut record = schedule_trigger_record(e);
                record["type"] = trigger_type.into();
                record
            }),
            scheduled_date: Some(e.scheduled_date),
            // A `Schedule` fire has no source execution and starts a chain.
            trigger_execution_id: None,
            execution_depth: 0,
            flow_trigger_event_id: None,
            born_failed: false,
            replayed_from_execution_id: None,
            id: None,
            input_files: Vec::new(),
            labels,
            backfill_id: backfill.map(|b| b.id),
            variables: None,
            started_by: None,
        },
    )
    .await;
    match started {
        Ok(_) => {
            sp.release().await?;
            Ok(Started::Yes)
        }
        Err(err) => {
            sp.rollback().await?;
            Ok(classify(&err))
        }
    }
}

/// The Schedule trigger's own `labels`, each value rendered against
/// `{{ trigger.* }}` / `{{ schedule.* }}` (the tick's `{date, next, previous}`,
/// as Kestra binds them). Keys stay literal. The error is the reason to record.
fn render_trigger_labels(
    e: &ScheduledExecution,
    labels: &[crate::models::Label],
) -> std::result::Result<Vec<serde_json::Value>, String> {
    if labels.is_empty() {
        return Ok(Vec::new());
    }
    let vars = schedule_trigger_record(e)
        .get("variables")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let mut cx = crate::runners::RenderContext::new();
    cx.insert("schedule", vars.clone());
    cx.insert("trigger", vars);
    labels
        .iter()
        .map(|l| {
            let value = crate::render_str(&l.value, &cx)
                .map_err(|err| format!("label `{}` did not render: {err}", l.key))?;
            Ok(serde_json::json!({"key": l.key, "value": value}))
        })
        .collect()
}

/// Render a Schedule's `when` against the candidate tick and read its
/// truthiness. The context is the candidate's `{date, next, previous}` bound
/// under both `schedule` and `trigger` — exactly as [`render_trigger_labels`]
/// binds the labels' context, and as Kestra binds a Schedule's condition. The
/// render is database-free here (`secret()`/`kv()`/`fetch()` are null-backed
/// and error), so the three date helpers (`isWeekend`, `isLastWorkingDay`,
/// `isDayWeekInMonth`) resolve while anything needing IO fails the fail-safe.
/// Truthiness is `executor::is_truthy`, the same reading `runIf` takes.
fn schedule_when_is_truthy(
    when: &str,
    e: &ScheduledExecution,
) -> std::result::Result<bool, String> {
    let vars = schedule_trigger_record(e)
        .get("variables")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let mut cx = crate::runners::RenderContext::new();
    cx.insert("schedule", vars.clone());
    cx.insert("trigger", vars);
    let rendered = crate::render_str(when, &cx)
        .map_err(|err| format!("`when` condition did not render: {err}"))?;
    Ok(crate::executor::is_truthy(&rendered))
}

/// Keep the reason, touch nothing else: the dates stay where the claim found
/// them, so the next pass retries the same tick.
async fn record_error(conn: &mut PgConnection, c: &Claimed, why: &str) -> Result<()> {
    sqlx::query(
        "UPDATE workflow.triggers SET last_error = $3, updated_at = now() \
          WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(c.flow_id)
    .bind(&c.trigger_id)
    .bind(why)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Package 11e Task 3: a due `http.Trigger` is an interval tick, and its poll
/// must not hold the trigger row lock across the HTTP call.
///
/// So, inside the claim's transaction, this only: refuses an unmodelled
/// sub-key (off the queue), applies the 11d `allowConcurrent` hold **before**
/// polling (the derived `execution_is_idle` test, race-free under the row
/// lock), then advances `next_evaluation_date = db_now + interval` (Kestra's
/// `PollingTriggerInterface.computeNextEvaluationDate`; no `scheduled_date`)
/// and hands a [`HttpPollJob`] up through `poll_out`. The transaction commits
/// the advance, and [`fire_due`] runs the poll + any fire outside the lock
/// ([`run_http_poll`]). A poll error does not roll the advance back: the tick
/// is consumed either way, as Kestra schedules the next interval regardless.
async fn fire_http_tick(
    at: &mut Txn,
    c: &Claimed,
    trigger: &Trigger,
    http: &HttpTrigger,
    poll_out: &mut Option<PollJob>,
) -> Result<Fate> {
    let refused = crate::trigger::http_trigger::refusals(http);
    if !refused.is_empty() {
        take_off_queue(at.conn(), c, &refused.join("; ")).await?;
        return Ok(Fate::Errored);
    }
    let interval = crate::trigger::http_trigger::interval(http)
        .expect("a refusal-free trigger has a valid interval");

    // Package 11d: `allowConcurrent` (Kestra default `false`) holds the poll
    // while any execution this trigger started is non-terminal -- applied
    // BEFORE polling, as Kestra skips evaluation while a prior fire is live.
    // Nothing is advanced: the row stays due and the hold is re-checked next
    // pass, one poll per completion, exactly as the schedule tick is held.
    if !trigger.allow_concurrent && has_live_execution(at, c).await? {
        return Ok(Fate::Held);
    }

    // Advance and COMMIT (with the claim's transaction) before the poll runs.
    // `last_error` is cleared for this fresh attempt; the poll re-sets it on an
    // error it does not turn into a born-failed execution.
    sqlx::query(
        "UPDATE workflow.triggers SET next_evaluation_date = $3, evaluated_at = $4, \
                last_error = NULL, updated_at = now() \
          WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(c.flow_id)
    .bind(&c.trigger_id)
    .bind(c.db_now + interval)
    .bind(c.db_now)
    .execute(at.conn())
    .await
    .map_err(db_err)?;

    *poll_out = Some(PollJob::Http(Box::new(HttpPollJob {
        site: poll_site(c, trigger),
        http: http.clone(),
    })));
    // Ignored by `claim_and_fire` because `poll_out` is now `Some`: the real
    // fate is the poll's, decided outside the lock.
    Ok(Fate::Skipped)
}

/// #18d-2b Task 3: a due polling plugin trigger is an interval tick whose host
/// poll must not hold the trigger row lock (the [`fire_http_tick`] shape).
///
/// Inside the claim's transaction this only: applies the `allowConcurrent`
/// hold BEFORE polling, advances `next_evaluation_date = db_now + interval`
/// (the spec's `interval`, 60s by default), and hands a [`PluginPollJob`] up
/// through `poll_out`. The transaction commits the advance and releases the
/// lock; [`fire_due`] then runs [`run_plugin_poll`] outside it. A poll error
/// never rolls the advance back, so a failing host cannot hot-loop.
async fn fire_plugin_tick(
    at: &mut Txn,
    c: &Claimed,
    trigger: &Trigger,
    r#type: &str,
    spec: &serde_json::Value,
    poll_out: &mut Option<PollJob>,
) -> Result<Fate> {
    let interval = match crate::trigger::plugin_trigger::interval(spec) {
        Ok(i) => i,
        Err(why) => {
            take_off_queue(at.conn(), c, &why).await?;
            return Ok(Fate::Errored);
        }
    };
    if !trigger.allow_concurrent && has_live_execution(at, c).await? {
        return Ok(Fate::Held);
    }
    sqlx::query(
        "UPDATE workflow.triggers SET next_evaluation_date = $3, evaluated_at = $4, \
                last_error = NULL, updated_at = now() \
          WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(c.flow_id)
    .bind(&c.trigger_id)
    .bind(c.db_now + interval)
    .bind(c.db_now)
    .execute(at.conn())
    .await
    .map_err(db_err)?;
    *poll_out = Some(PollJob::Plugin(Box::new(PluginPollJob {
        site: poll_site(c, trigger),
        r#type: r#type.to_string(),
        spec: spec.clone(),
        next_evaluation_date: c.next_evaluation_date,
        now: c.db_now,
    })));
    // Replaced by the poll's own fate (see `claim_and_fire`).
    Ok(Fate::Skipped)
}

/// Package 11d: does any execution this trigger started still run? Derived
/// (`execution_is_idle`, migration 0210), race-free under the claim's row lock.
async fn has_live_execution(at: &mut Txn, c: &Claimed) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM workflow.executions \
           WHERE flow_id = $1 AND workspace_id = $2 \
             AND execution_trigger ->> 'id' = $3 \
             AND NOT workflow.execution_is_idle(id))",
    )
    .bind(c.flow_id)
    .bind(c.workspace_id)
    .bind(&c.trigger_id)
    .fetch_one(at.conn())
    .await
    .map_err(db_err)
}

fn poll_site(c: &Claimed, trigger: &Trigger) -> PollSite {
    PollSite {
        flow_id: c.flow_id,
        trigger_id: c.trigger_id.clone(),
        workspace_id: c.workspace_id,
        source: c.source.clone(),
        namespace: c.namespace.clone(),
        flow_key: c.flow_key.clone(),
        trigger: trigger.clone(),
    }
}

/// The runtime a plugin poll runs on: the process-wide install, unless a test
/// pinned one ([`plugin_runtime`]).
fn poll_runtime() -> Option<std::sync::Arc<crate::worker::handlers::kestra::KestraRuntime>> {
    #[cfg(any(test, feature = "test-util"))]
    if let Some(pinned) = plugin_runtime::pinned() {
        return pinned;
    }
    crate::worker::handlers::kestra::runtime_current()
}

/// Test seam for [`poll_runtime`]: the install is a once-per-process
/// `OnceLock`, so a test pins the runtime (or its absence) here instead.
#[cfg(any(test, feature = "test-util"))]
pub mod plugin_runtime {
    use std::sync::{Arc, Mutex};

    use crate::worker::handlers::kestra::KestraRuntime;

    type Pinned = Option<Option<Arc<KestraRuntime>>>;
    static PINNED: Mutex<Pinned> = Mutex::new(None);

    /// Pin `rt` (`None` = no runtime installed) until [`unpin`].
    pub fn pin(rt: Option<Arc<KestraRuntime>>) {
        *PINNED.lock().expect("the pin's lock") = Some(rt);
    }

    /// Back to the process-wide install.
    pub fn unpin() {
        *PINNED.lock().expect("the pin's lock") = None;
    }

    pub(super) fn pinned() -> Pinned {
        PINNED.lock().expect("the pin's lock").clone()
    }
}

/// The out-of-lock half of a plugin-trigger tick: ask the host whether the
/// trigger fires, through #18d-2a's [`evaluate_trigger`] (120s-bounded, the
/// container released on every path).
///
/// Runs under NO transaction: the interval advance has already committed.
///
/// * No runtime (`None`): logged, skipped; the tick is consumed.
/// * A host error (exit 2/3/4, the timeout, a runner outage) is a trigger
///   error, routed through `failOnTriggerError` ([`on_trigger_error`]): a
///   born-failed execution, or `last_error` on the row.
/// * `fired: false`: nothing starts.
/// * `fired: true`: `when:` gates it, then one execution starts
///   ([`fire_http_execution`], the http.Trigger shape): `trigger.*` = the
///   outputs, the plugin's labels minus every `system.*` key.
async fn run_plugin_poll(
    pool: &PgPool,
    job: PluginPollJob,
    runtime: Option<std::sync::Arc<crate::worker::handlers::kestra::KestraRuntime>>,
) -> Result<Fate> {
    use crate::worker::handlers::kestra::{evaluate_trigger, TriggerCtx, TriggerSite};

    let Some(rt) = runtime else {
        tracing::warn!(
            flow_id = %job.site.flow_id,
            trigger_id = %job.site.trigger_id,
            "plugin trigger due but no plugin runtime is installed; poll skipped"
        );
        return Ok(Fate::Skipped);
    };
    let fqcn = job
        .r#type
        .strip_prefix(crate::plugins::PREFIX)
        .unwrap_or(&job.r#type);
    let props = match &job.spec {
        serde_json::Value::Object(m) => m.clone(),
        _ => serde_json::Map::new(),
    };
    let iso = |d: DateTime<Utc>| d.to_rfc3339_opts(SecondsFormat::Millis, true);
    let ctx = TriggerCtx {
        trigger_id: job.site.trigger_id.clone(),
        namespace: job.site.namespace.clone(),
        flow_id: job.site.flow_key.clone(),
        date: Some(iso(job.now)),
        next_execution_date: job.next_evaluation_date.map(iso),
        backfill: None,
        stop_after: None,
    };
    let site = TriggerSite {
        runner: rt.runner.as_ref(),
        host: &rt.host,
        kind: rt.runner_kind,
    };
    let fired = evaluate_trigger(
        &site,
        fqcn,
        &props,
        &poll_context(&job.site),
        job.site.workspace_id,
        rt.secrets.as_ref(),
        &ctx,
    )
    .await;
    match fired {
        Err(e) => on_trigger_error(pool, &job.site, &e.to_string()).await,
        Ok(f) if !f.fired => Ok(Fate::Skipped),
        Ok(f) => {
            // `when:` (the trigger's base condition), the way Schedule and
            // http.Trigger honour it: rendered against the poll context plus
            // the `trigger.*` the execution would see, then `is_truthy`. Falsy
            // or unrenderable fires nothing; the interval already advanced.
            if !plugin_when_holds(&job.site, &f.outputs, rt.secrets.as_ref()).await {
                return Ok(Fate::Skipped);
            }
            fire_http_execution(pool, &job.site, f.outputs, &f.labels, false).await
        }
    }
}

/// The trigger's `when:` against `trigger.*` = the plugin's outputs. `true`
/// (the default) short-circuits.
async fn plugin_when_holds(
    site: &PollSite,
    outputs: &serde_json::Value,
    secrets: &dyn SecretSource,
) -> bool {
    let Some(when) = site
        .trigger
        .when
        .as_ref()
        .map(|w| w.source().to_string())
        .filter(|s| s != "true")
    else {
        return true;
    };
    let mut props = serde_json::Map::new();
    props.insert(WHEN_KEY.into(), when.into());
    let mut cx = poll_context(site);
    let mut trigger = serde_json::json!({"id": site.trigger.id, "type": site.trigger.r#type});
    if let (Some(dst), Some(src)) = (trigger.as_object_mut(), outputs.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    cx.insert("trigger", trigger);
    match render_with_secrets(&props, &cx, site.workspace_id, secrets).await {
        Ok((rendered, _)) => rendered
            .get(WHEN_KEY)
            .and_then(serde_json::Value::as_str)
            .is_some_and(crate::executor::is_truthy),
        Err(_) => false,
    }
}

/// The out-of-lock half of an `http.Trigger` tick: render the request fields
/// (with `secret()` resolving, #10a), send it through the shared `egret-egress`
/// policy (the `workflow.http.allow_hosts` guard, #4's chain), evaluate
/// `responseCondition` against `{{ response.* }}`, and -- when it holds -- start
/// one execution with `Request.Output` bound as `{{ trigger.* }}` (11a).
///
/// Runs under NO transaction: the interval advance has already committed. Only
/// the fire opens a fresh transaction. A failed HTTP *status* is not an error
/// (Kestra forces `allowFailed`): the status reaches `responseCondition`, whose
/// falsy result is a silent no-fire. Only a transport error (or a render/eval
/// failure) is a "trigger error", routed through `failOnTriggerError`.
async fn run_http_poll(pool: &PgPool, job: HttpPollJob) -> Result<Fate> {
    let Some(egress) = crate::http::egress_current() else {
        // No deployment egress installed (no worker, or a test that does not
        // poll). Nothing to poll against; the interval already advanced.
        tracing::debug!(
            flow_id = %job.site.flow_id,
            trigger_id = %job.site.trigger_id,
            "http.Trigger due but no egress policy is installed; poll skipped"
        );
        return Ok(Fate::Skipped);
    };
    let secrets = crate::runners::secrets::current()
        .unwrap_or_else(|| std::sync::Arc::new(NoPollSecrets) as std::sync::Arc<dyn SecretSource>);

    // 1. Render the request fields (uri/method/body/params/headers/contentType)
    //    with `secret()` resolving, then read the shared http model and build
    //    the request -- the exact chain `http.Request` uses.
    let props = http_request_props(&job.http);
    let cx = poll_context(&job.site);
    let (rendered, resolved) =
        match render_with_secrets(&props, &cx, job.site.workspace_id, secrets.as_ref()).await {
            Ok(r) => r,
            Err(message) => return on_trigger_error(pool, &job.site, &message).await,
        };
    let mut masks = MaskSet::new(resolved.values.iter());
    let spec = match HttpSpec::from_value(&serde_json::Value::Object(rendered)) {
        Ok(s) => s,
        Err(m) => return on_trigger_error(pool, &job.site, &masks.mask(&m)).await,
    };
    let opts = match spec.options() {
        Ok(o) => o,
        Err(m) => return on_trigger_error(pool, &job.site, &masks.mask(&m)).await,
    };
    let built = match build_request(&spec, None).await {
        Ok(b) => b,
        Err(m) => return on_trigger_error(pool, &job.site, &masks.mask(&m)).await,
    };
    masks.extend(built.credentials.iter());
    let uri = built.uri.clone();

    // 2. Send. A transport/guard error is the trigger error; a bad STATUS is
    //    not (no `ensure_allowed`), so the status flows into responseCondition.
    let res = match egress.client(&opts, None).send(built.request).await {
        Ok(r) => r,
        Err(e) => return on_trigger_error(pool, &job.site, &transport_message(&e, &masks)).await,
    };
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = match read_capped(res, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => return on_trigger_error(pool, &job.site, &masks.mask(&e.to_string())).await,
    };
    let body = if http_has_no_entity(status) {
        serde_json::Value::Null
    } else {
        match crate::worker::handlers::http::decode_body(&bytes) {
            Ok(s) => serde_json::Value::String(s),
            Err(m) => return on_trigger_error(pool, &job.site, &masks.mask(&m)).await,
        }
    };
    let headers_out = headers_output(&headers);

    // 3. responseCondition, bound against ONE `response` var (statusCode:
    //    Integer, body: String, headers: Map<String,List<String>>), default
    //    `{{ response.statusCode < 400 }}`, with `secret()` resolving. A
    //    rendered value is read by egret's own truthiness (0/''/false falsy).
    let condition = job
        .http
        .response_condition
        .as_ref()
        .map(|p| p.source().to_string())
        .unwrap_or_else(|| DEFAULT_RESPONSE_CONDITION.to_string());
    let mut cond_props = serde_json::Map::new();
    cond_props.insert(RESPONSE_CONDITION_KEY.into(), condition.into());
    let mut cond_cx = poll_context(&job.site);
    cond_cx.insert(
        "response",
        serde_json::json!({
            "statusCode": status.as_u16(),
            "body": body,
            "headers": headers_out,
        }),
    );
    let (cond_rendered, cond_resolved) = match render_with_secrets(
        &cond_props,
        &cond_cx,
        job.site.workspace_id,
        secrets.as_ref(),
    )
    .await
    {
        Ok(r) => r,
        Err(message) => return on_trigger_error(pool, &job.site, &message).await,
    };
    masks.extend(cond_resolved.values.iter());
    let truthy = cond_rendered
        .get(RESPONSE_CONDITION_KEY)
        .and_then(serde_json::Value::as_str)
        .is_some_and(crate::executor::is_truthy);
    if !truthy {
        // A silent no-fire: the interval has advanced, nothing else to do.
        return Ok(Fate::Skipped);
    }

    // 4. `when` (package 11e): the trigger's base condition, honoured the same
    //    way egret honours it on a Schedule -- render, then `is_truthy`; a falsy
    //    or unrenderable result fires nothing. It renders against the poll
    //    context plus the bound `response` and the `trigger.*` variables the
    //    fired execution sees (11a), so both `{{ response.* }}` and
    //    `{{ trigger.code }}` resolve, matching what the execution would see.
    //    `responseCondition` truthy AND `when` truthy => fire. The interval has
    //    already advanced, so any no-fire here is a silent `Skipped`.
    let variables = serde_json::json!({
        "uri": uri,
        "code": status.as_u16(),
        "headers": headers_out,
        "body": body,
    });
    if let Some(when) = job
        .site
        .trigger
        .when
        .as_ref()
        .map(|w| w.source().to_string())
        .filter(|s| s != "true")
    {
        let mut when_props = serde_json::Map::new();
        when_props.insert(WHEN_KEY.into(), when.into());
        let mut when_cx = poll_context(&job.site);
        when_cx.insert(
            "response",
            serde_json::json!({
                "statusCode": status.as_u16(),
                "body": body,
                "headers": headers_out,
            }),
        );
        // `trigger.*` as the fired execution sees it: the record's id/type plus
        // the `Request.Output` variables, so `{{ trigger.code }}` resolves to
        // the polled status exactly as it will in the execution.
        when_cx.insert(
            "trigger",
            serde_json::json!({
                "id": job.site.trigger.id,
                "type": job.site.trigger.r#type,
                "uri": uri,
                "code": status.as_u16(),
                "headers": headers_out,
                "body": body,
            }),
        );
        let when_rendered = match render_with_secrets(
            &when_props,
            &when_cx,
            job.site.workspace_id,
            secrets.as_ref(),
        )
        .await
        {
            Ok((rendered, _)) => rendered,
            // Fail-safe, as the Schedule `when` and the labels: an unrenderable
            // `when` fires nothing; the interval has already advanced.
            Err(_) => return Ok(Fate::Skipped),
        };
        let when_truthy = when_rendered
            .get(WHEN_KEY)
            .and_then(serde_json::Value::as_str)
            .is_some_and(crate::executor::is_truthy);
        if !when_truthy {
            return Ok(Fate::Skipped);
        }
    }

    // 5. Fire. `Request.Output` is bound as the trigger record's `variables`,
    //    so 11a's `{{ trigger.* }}` binding exposes `trigger.uri`,
    //    `trigger.code`, `trigger.headers`, `trigger.body`. No `scheduled_date`
    //    (not a date tick): the `workflow_executions_scheduled_date_iff_schedule`
    //    CHECK is satisfied by NULL for a non-Schedule type.
    fire_http_execution(pool, &job.site, variables, &[], false).await
}

/// Kestra's default `responseCondition`.
const DEFAULT_RESPONSE_CONDITION: &str = "{{ response.statusCode < 400 }}";
/// The one-key map the condition is rendered through.
const RESPONSE_CONDITION_KEY: &str = "responseCondition";
/// The one-key map the trigger's base `when` is rendered through (package 11e).
const WHEN_KEY: &str = "when";

/// Package 11e (shared by plugin pollers, #18d-2b): a transport/render/eval
/// failure is a "trigger error". With
/// `failOnTriggerError: true` it starts a born-failed execution (11d's
/// `NewExecution.born_failed`); otherwise it is logged to the trigger row's
/// `last_error`. Either way the interval has already advanced.
async fn on_trigger_error(pool: &PgPool, job: &PollSite, why: &str) -> Result<Fate> {
    if job.trigger.fail_on_trigger_error {
        // The record identifies the trigger (its `id` keeps the allowConcurrent
        // test correct); a born-failed execution carries no response.
        fire_http_execution(pool, job, serde_json::json!({}), &[], true).await
    } else {
        set_last_error(pool, job, why).await?;
        tracing::debug!(
            flow_id = %job.flow_id,
            trigger_id = %job.trigger_id,
            "trigger poll error recorded to last_error"
        );
        Ok(Fate::Errored)
    }
}

/// Start the execution an `http.Trigger` fires, in a FRESH transaction (the
/// interval advance is already committed). `born_failed` marks a trigger-error
/// execution. The trigger record is `{id, type, variables}` -- `variables` is
/// the `Request.Output` on a real fire, empty on a born-failed one.
///
/// Plugin pollers (#18d-2b) share this shape: `variables` is the plugin's
/// outputs and `plugin_labels` its emitted `key=value` labels, appended after
/// the trigger's declared ones. Any `system.*` key is dropped (egret sets no
/// `system.*` label on a trigger-started execution).
async fn fire_http_execution(
    pool: &PgPool,
    job: &PollSite,
    variables: serde_json::Value,
    plugin_labels: &[String],
    born_failed: bool,
) -> Result<Fate> {
    let record = serde_json::json!({
        "id": job.trigger.id,
        "type": job.trigger.r#type,
        "variables": variables,
    });
    // Package 11e: the trigger's own `labels`, each value RENDERED against the
    // poll/fire context -- `flow` plus the `trigger.*` the execution sees (its
    // id/type and the `Request.Output` variables) -- exactly as Schedule and
    // Webhook render theirs, so `{{ trigger.code }}` resolves. A label whose
    // template does not render is OMITTED and the rest proceed (Kestra, as the
    // webhook path), so there is no fail-safe here. A born-failed execution
    // carries empty `variables`, so `{{ trigger.* }}` labels drop out there.
    let labels = {
        let mut label_cx = crate::runners::RenderContext::new();
        label_cx.insert(
            "flow",
            serde_json::json!({"id": job.flow_key, "namespace": job.namespace}),
        );
        let mut trigger_vars = serde_json::json!({
            "id": job.trigger.id,
            "type": job.trigger.r#type,
        });
        if let (Some(dst), Some(src)) = (trigger_vars.as_object_mut(), variables.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        label_cx.insert("trigger", trigger_vars);
        let rendered: Vec<serde_json::Value> = job
            .trigger
            .labels
            .iter()
            .filter_map(|l| {
                let value = crate::render_str(&l.value, &label_cx).ok()?;
                Some(serde_json::json!({"key": l.key, "value": value}))
            })
            .chain(plugin_labels.iter().filter_map(|l| {
                // Plugin-RETURNED labels only: drop egret-internal `system.*`
                // keys (`system.correlationId`, and never add `system.from`).
                // The trigger's own declared labels above are left untouched, so
                // http.Trigger keeps whatever the author wrote (no behaviour
                // change) and a plugin author cannot forge a `system.*` label.
                let (k, v) = l.split_once('=')?;
                (!k.starts_with("system.")).then(|| serde_json::json!({"key": k, "value": v}))
            }))
            .collect();
        (!rendered.is_empty()).then_some(serde_json::Value::Array(rendered))
    };
    let source = job.source.clone();
    let started: Result<Uuid> = transaction!(pool, |at| {
        start_execution_in_with(
            at,
            NewExecution {
                workspace_id: job.workspace_id,
                flow_id: Some(job.flow_id),
                source: &source,
                inputs: serde_json::json!({}),
                trigger: Some(record.clone()),
                // Not a date tick (a polling trigger). NULL satisfies the
                // Schedule-only double-fire CHECK/unique index.
                scheduled_date: None,
                trigger_execution_id: None,
                execution_depth: 0,
                flow_trigger_event_id: None,
                born_failed,
                replayed_from_execution_id: None,
                id: None,
                input_files: Vec::new(),
                labels: labels.clone(),
                backfill_id: None,
                variables: None,
                started_by: None,
            },
        )
        .await
    });
    match started {
        Ok(_) if born_failed => Ok(Fate::Errored),
        Ok(_) => Ok(Fate::Fired),
        Err(e) => {
            // The fire itself failed (not a poll error): keep the reason. The
            // interval already advanced, so the next pass polls afresh.
            set_last_error(pool, job, &e.to_string()).await?;
            Ok(Fate::Errored)
        }
    }
}

/// The request-field props an `http.Trigger` renders, in the shape
/// [`HttpSpec`] reads (Kestra's names). `options`/`encryptBody`/`formData` are
/// refused before the poll, so they are never built here.
fn http_request_props(http: &HttpTrigger) -> serde_json::Map<String, serde_json::Value> {
    let mut props = serde_json::Map::new();
    let mut put_str = |key: &str, p: &Option<crate::models::Property<String>>| {
        if let Some(v) = p {
            props.insert(
                key.to_string(),
                serde_json::Value::String(v.source().into()),
            );
        }
    };
    put_str("uri", &http.uri);
    put_str("method", &http.method);
    put_str("body", &http.body);
    put_str("contentType", &http.content_type);
    if let Some(params) = &http.params {
        props.insert("params".into(), params.clone());
    }
    if let Some(headers) = &http.headers {
        props.insert("headers".into(), headers.clone());
    }
    props
}

/// The render context an `http.Trigger`'s fields and `responseCondition` see:
/// `flow` and `trigger`, as the Webhook key render binds them. The poll has no
/// execution yet, so no `execution`/`outputs` roots.
fn poll_context(job: &PollSite) -> crate::runners::RenderContext {
    let mut cx = crate::runners::RenderContext::new();
    cx.insert(
        "flow",
        serde_json::json!({"id": job.flow_key, "namespace": job.namespace}),
    );
    cx.insert(
        "trigger",
        serde_json::json!({"id": job.trigger.id, "type": job.trigger.r#type}),
    );
    cx
}

/// A response with no entity (Kestra's `body` is then `null`): a 1xx, a 204 or
/// a 304. The trigger poll never issues a HEAD, so that case does not arise.
fn http_has_no_entity(status: reqwest::StatusCode) -> bool {
    status.is_informational()
        || status == reqwest::StatusCode::NO_CONTENT
        || status == reqwest::StatusCode::NOT_MODIFIED
}

/// Keep a poll error on the trigger row without touching its advanced dates.
async fn set_last_error(pool: &PgPool, job: &PollSite, why: &str) -> Result<()> {
    sqlx::query(
        "UPDATE workflow.triggers SET last_error = $3, updated_at = now() \
          WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(job.flow_id)
    .bind(&job.trigger_id)
    .bind(why)
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// A `SecretSource` for a poll in a process with none installed: every read is
/// a miss, so a trigger that calls `secret()` fails the render (never a leak,
/// never a silent empty). `secret()`-free fields never reach it.
struct NoPollSecrets;

#[async_trait::async_trait]
impl SecretSource for NoPollSecrets {
    async fn get(
        &self,
        _workspace: Uuid,
        name: &str,
    ) -> std::result::Result<
        std::collections::BTreeMap<String, String>,
        crate::runners::secrets::SecretError,
    > {
        Err(crate::runners::secrets::SecretError::NotFound { name: name.into() })
    }
}

/// Spec §4 point 6: a trigger that cannot be evaluated leaves the queue
/// rather than costing a failed transaction every pass. The next save of the
/// flow (`sync`) puts it back.
async fn take_off_queue(conn: &mut PgConnection, c: &Claimed, why: &str) -> Result<()> {
    sqlx::query(
        "UPDATE workflow.triggers \
            SET next_evaluation_date = NULL, last_error = $3, updated_at = now() \
          WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(c.flow_id)
    .bind(&c.trigger_id)
    .bind(why)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Run `sync` for the claimed trigger's flow, inside the pass's transaction --
/// **only if the flow row is free**, read `FOR SHARE SKIP LOCKED`.
///
/// Every other `sync` caller holds the flow row (a save `FOR NO KEY UPDATE`
/// or `FOR UPDATE`, `reconcile` `FOR SHARE`), and so does the W7e switch route
/// while it writes `workflow.disabled_triggers` and a trigger's copy. Without
/// the lock, `sync` could read the switch rows before a concurrent route
/// commits, wait on the trigger row the route holds, and then write the stale
/// `disabled` over the route's value -- a lost update that leaves a
/// switched-off trigger firing (W7e review I1, pinned by
/// `tests/disabled_triggers.rs`'s
/// `a_resync_does_not_undo_a_concurrent_switch_on_another_trigger`).
///
/// `SKIP LOCKED`, not a waiting `FOR SHARE`: the pass already holds the
/// claimed trigger's row, and a writer holding the flow may want that same
/// row next (the route switching the claimed trigger, a save upserting it),
/// so waiting would be a deadlock. Not `NOWAIT` either: its error would abort
/// the pass's transaction and count as a failure. When the flow is held, this
/// does nothing: the trigger stays frozen (nothing fires, its dates stay), the
/// holder's own write -- a save's `sync`, or the route's copy -- runs after
/// this transaction commits, and a later pass that finds the row still
/// disagreeing resyncs it then. `FOR SHARE` does not conflict with the `KEY
/// SHARE` a fire's execution insert takes, nor with `reconcile`'s `FOR SHARE`.
async fn resync(conn: &mut PgConnection, flow_id: Uuid) -> Result<()> {
    let flow: Option<FlowRow> = sqlx::query_as(concat!(
        "SELECT ",
        flow_cols!(),
        " FROM workflow.flows WHERE id = $1 FOR SHARE SKIP LOCKED"
    ))
    .bind(flow_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    match flow {
        Some(flow) => super::sync(conn, &flow, false).await,
        None => {
            tracing::debug!(
                flow_id = %flow_id,
                "flow row held by a writer; resync left to it or to a later pass"
            );
            Ok(())
        }
    }
}

/// Spec §5: `Schedule.inputs` are passed verbatim, because this seam has no
/// render context. A value carrying template syntax would run with the
/// literal text where Kestra would have rendered it, so it is refused.
pub(crate) fn refuse_templated(inputs: &BTreeMap<String, serde_json::Value>) -> Option<String> {
    inputs.iter().find(|(_, v)| templated(v)).map(|(k, _)| {
        format!("inputs.{k} contains template syntax, which a scheduled execution cannot render")
    })
}

/// Whether a schedule input value carries template syntax anywhere: what
/// [`refuse_templated`] refuses at fire time, and `spec::validate` warns
/// about at save (KI-122).
pub(crate) fn templated(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::String(s) => s.contains("{{") || s.contains("{%"),
        serde_json::Value::Array(a) => a.iter().any(templated),
        serde_json::Value::Object(o) => o.values().any(templated),
        _ => false,
    }
}

/// Kestra's `putAll`: `schedule` overlaid by `backfill`, key by key.
pub(crate) fn overlay_inputs(
    schedule: &BTreeMap<String, serde_json::Value>,
    backfill: &serde_json::Map<String, serde_json::Value>,
) -> BTreeMap<String, serde_json::Value> {
    let mut merged = schedule.clone();
    merged.extend(backfill.iter().map(|(k, v)| (k.clone(), v.clone())));
    merged
}

/// `execution.trigger` for a fired schedule, in the shape Task 1 measured on
/// the pinned artifact (`oracle-exec/w12-schedule-trigger.json`): `{id, type,
/// variables: {date, next, previous}}`, each date RFC 3339 in the trigger's
/// zone, with that zone's offset and six fractional digits.
///
/// A zero offset is written `Z`, which is what Java's `XXX` offset pattern
/// does; that case was **not** measured (the probe used `+07:00`).
pub(crate) fn schedule_trigger_record(e: &ScheduledExecution) -> serde_json::Value {
    let fmt = |at: DateTime<Utc>| {
        at.with_timezone(&e.timezone)
            .to_rfc3339_opts(SecondsFormat::Micros, true)
    };
    serde_json::json!({
        "id": e.trigger_id,
        "type": SCHEDULE_TYPE,
        "variables": {
            "date": fmt(e.scheduled_date),
            "next": e.next_date.map(fmt),
            "previous": e.previous_date.map(fmt),
        }
    })
}

/// Test-only (`test-util`; W7f D22, spec §6): park a pass right after its
/// claim, before `fire_one` reads the backfill row. The window between the
/// claim's `SELECT … FOR UPDATE OF t SKIP LOCKED` and the next statement
/// writes nothing and the claim never waits, so no lock or table trigger can
/// hold a pass there; this can.
///
/// Armed **for one flow**, and one-shot: the passes of other tests in the
/// same process (`tests/runtime.rs` runs its tests concurrently, each on its
/// own database) and every later pass of this flow go straight through. A
/// release build has none of it.
#[cfg(any(test, feature = "test-util"))]
pub mod hold {
    use std::sync::{Arc, Mutex};

    use tokio::sync::Notify;
    use uuid::Uuid;

    type Armed = Option<(Uuid, Arc<Notify>, Arc<Notify>)>;
    static ARMED: Mutex<Armed> = Mutex::new(None);

    /// A pass parked by [`arm`].
    pub struct Hold {
        reached: Arc<Notify>,
        release: Arc<Notify>,
    }

    impl Hold {
        /// Returns once a pass that claimed a trigger of the armed flow is
        /// parked.
        pub async fn reached(&self) {
            self.reached.notified().await;
        }

        /// Lets the parked pass go on (or one that has yet to arrive).
        pub fn release(&self) {
            self.release.notify_one();
        }
    }

    /// Park the next pass that claims a trigger of `flow`.
    pub fn arm(flow: Uuid) -> Hold {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut armed = ARMED.lock().expect("the hold's lock");
        debug_assert!(
            armed.is_none(),
            "the hold is armed twice: the first arm's pass would never be parked"
        );
        *armed = Some((flow, Arc::clone(&reached), Arc::clone(&release)));
        Hold { reached, release }
    }

    pub(super) async fn after_claim(flow: Uuid) {
        let armed = {
            let mut armed = ARMED.lock().expect("the hold's lock");
            match armed.as_ref() {
                Some((f, _, _)) if *f == flow => armed.take(),
                _ => None,
            }
        };
        if let Some((_, reached, release)) = armed {
            reached.notify_one();
            release.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trigger::Clock;
    use serde_json::json;

    /// W7f review follow-up 2: a completed backfill whose regular schedule has
    /// no tick left goes off the queue with `never_fires`, and says so even
    /// when the last tick's outcome had already set a `last_error` (both are
    /// kept, `never_fires` first: it is the state the row stays in).
    ///
    /// Pure, because no cron that ticks inside a window can run out of ticks
    /// within `SEARCH_DAYS` of now through the database: `0 0 30 2 *` (no
    /// tick ever) stands in for it.
    #[test]
    fn a_completion_with_no_tick_left_reports_never_fires() {
        let src = "id: f\nnamespace: n\ntriggers:\n  - id: s\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: \"0 0 30 2 *\"\n    recoverMissedSchedules: NONE\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";
        let flow = crate::spec::parse(src).unwrap();
        let TriggerKind::Schedule(schedule) = &flow.triggers[0].kind else {
            panic!("a schedule")
        };
        let resolved = ScheduleTrigger::resolve(&flow.triggers[0]).unwrap();
        let now: DateTime<Utc> = "2026-10-15T00:00:00Z".parse().unwrap();
        let b = BackfillRow {
            id: Uuid::nil(),
            flow_id: Uuid::nil(),
            trigger_id: "s".into(),
            window_start: now - chrono::Duration::days(2),
            window_end: now - chrono::Duration::days(1),
            current_tick: now - chrono::Duration::days(1),
            paused: false,
            inputs: json!({}),
            labels: json!([]),
            previous_next_evaluation_date: now - chrono::Duration::days(3),
            total_ticks: 1,
            ticks_done: 0,
        };
        let end = BackfillEnd::Completed {
            window_end: b.window_end,
        };
        let never = crate::scheduler::never_fires(Some("0 0 30 2 *"), now);

        let (next, err) = backfill_ended(&resolved, schedule, &b, end, now, None);
        assert_eq!(next, None, "off the queue");
        assert_eq!(err.as_deref(), Some(never.as_str()));

        let (next, err) = backfill_ended(
            &resolved,
            schedule,
            &b,
            end,
            now,
            Some("skipped: the last tick".into()),
        );
        assert_eq!(next, None);
        assert_eq!(
            err.as_deref(),
            Some(format!("{never}; skipped: the last tick").as_str())
        );
    }

    /// W7f review follow-up 4: arming the hold twice is a test bug (the
    /// first arm's pass would never be parked).
    #[test]
    #[should_panic(expected = "armed twice")]
    fn arming_the_hold_twice_is_a_bug() {
        let flow = Uuid::new_v4();
        let _first = hold::arm(flow);
        let _second = hold::arm(flow);
    }

    /// Each captured execution is reproduced from the cron alone: the state
    /// is initialised a minute before the capture, ticked at the captured
    /// instant, and the record of what fired must equal what Kestra stored.
    #[test]
    fn schedule_trigger_record_matches_the_captured_execution() {
        let oracle: serde_json::Value =
            serde_json::from_str(include_str!("../../oracle-exec/w12-schedule-trigger.json"))
                .unwrap();
        let t = &oracle["flow"]["trigger"];
        let src = format!(
            "id: {}\nnamespace: {}\ntriggers:\n  - id: {}\n    type: {}\n    cron: \"{}\"\n    timezone: {}\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n",
            oracle["flow"]["id"].as_str().unwrap(),
            oracle["flow"]["namespace"].as_str().unwrap(),
            t["id"].as_str().unwrap(),
            t["type"].as_str().unwrap(),
            t["cron"].as_str().unwrap(),
            t["timezone"].as_str().unwrap(),
        );
        let flow = crate::spec::parse(&src).unwrap();
        let resolved = ScheduleTrigger::resolve(&flow.triggers[0]).unwrap();

        let executions = oracle["executions"].as_array().unwrap();
        assert_eq!(executions.len(), 2);
        for captured in executions {
            let at: DateTime<Utc> = captured["scheduleDate"].as_str().unwrap().parse().unwrap();
            let state = TriggerState::initialise(
                &resolved,
                &flow.namespace,
                &flow.id,
                &FixedClock(at - chrono::Duration::minutes(1)),
            );
            let clock = FixedClock(at);
            let TickOutcome::Fired(e) = tick(&resolved, &state, &BTreeMap::new(), &clock).outcome
            else {
                panic!("the captured instant {} must fire", clock.now());
            };
            assert_eq!(schedule_trigger_record(&e), captured["trigger"]);
        }
    }

    #[test]
    fn a_zero_offset_is_written_z() {
        let at: DateTime<Utc> = "2026-09-24T07:42:00Z".parse().unwrap();
        let e = ScheduledExecution {
            namespace: "n".into(),
            flow_id: "f".into(),
            trigger_id: "s".into(),
            scheduled_date: at,
            next_date: None,
            previous_date: None,
            timezone: chrono_tz::Tz::UTC,
            inputs: BTreeMap::new(),
            from_backfill: false,
        };
        assert_eq!(
            schedule_trigger_record(&e)["variables"]["date"],
            "2026-09-24T07:42:00.000000Z"
        );
    }

    /// The claim's feature predicate reads the key the route gate gates on.
    #[test]
    fn the_feature_key_is_the_one_the_route_gate_uses() {
        assert!(egret_workspace::features::is_known(WORKFLOWS_FEATURE));
        assert_eq!(
            egret_workspace::features::gated_feature("workflows/flows", "GET"),
            Some(WORKFLOWS_FEATURE)
        );
    }

    #[test]
    fn templated_values_are_found_at_any_depth() {
        let mut inputs = BTreeMap::new();
        inputs.insert("a".to_string(), serde_json::json!("plain"));
        assert_eq!(refuse_templated(&inputs), None);
        inputs.insert("b".to_string(), serde_json::json!({"k": ["{% if %}"]}));
        assert!(refuse_templated(&inputs).unwrap().contains("inputs.b"));
    }

    #[test]
    fn a_backfill_input_overlays_the_schedules_key_by_key() {
        let schedule: BTreeMap<String, serde_json::Value> =
            [("a".into(), json!("{{ x }}")), ("b".into(), json!(1))].into();
        let over = json!({"a": "plain"}).as_object().unwrap().clone();
        let merged = overlay_inputs(&schedule, &over);
        assert_eq!(
            merged,
            BTreeMap::from([("a".into(), json!("plain")), ("b".into(), json!(1))])
        );
        assert_eq!(refuse_templated(&merged), None);

        let extra = json!({"c": 2}).as_object().unwrap().clone();
        let merged = overlay_inputs(&schedule, &extra);
        assert_eq!(merged.len(), 3);
        assert!(refuse_templated(&merged).unwrap().contains("inputs.a"));
    }
}
