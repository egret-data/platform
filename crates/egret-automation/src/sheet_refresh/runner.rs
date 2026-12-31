//! Runs due workbook refreshes on its own loop (plan D2–D7).
//!
//! Each tick claims as many rows as there are free slots and starts them without waiting, so a
//! slow workbook never holds up alerts or other workbooks. A running row keeps a lease renewed on
//! its own timer; a lost lease, or no successful renewal for [`RunnerOptions::lease`] minus
//! [`RunnerOptions::renew_every`] (failed or still waiting on the database), drops the run before
//! another replica can reclaim it.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use egret_analytics_api::{AfterRun, RefreshOutcome, ScheduledRun, SheetRefreshPort};
use egret_metastore::Db;
use futures_util::FutureExt as _;
use tokio::task::{Id, JoinSet};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::sheet_refresh::store::{self, Claim, Finish};

/// The one retry of a failed run: once, after 5 minutes.
pub const RETRY_AFTER: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy)]
pub struct RunnerOptions {
    pub tick: Duration,
    pub concurrency: usize,
    pub lease: Duration,
    pub renew_every: Duration,
    pub max_late: Duration,
}

impl Default for RunnerOptions {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(30),
            concurrency: 4,
            lease: Duration::from_secs(120),
            renew_every: Duration::from_secs(30),
            max_late: Duration::from_secs(30 * 60),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Run,
    SkipLate,
    SkipCrashed,
}

pub(crate) fn decide(c: &Claim, max_late: Duration) -> Decision {
    if c.reclaims >= 2 {
        return Decision::SkipCrashed;
    }
    if c.reclaims == 1 {
        // A run whose replica died is rerun once (D7), even when it is past the late limit.
        return Decision::Run;
    }
    let max_late = chrono::Duration::from_std(max_late).unwrap_or(chrono::Duration::MAX);
    if c.now.signed_duration_since(c.due_at) > max_late {
        Decision::SkipLate
    } else {
        Decision::Run
    }
}

/// Start the refresh loop. It runs until `cancel` is cancelled.
pub fn spawn(
    db: Db,
    port: Arc<dyn SheetRefreshPort>,
    o: RunnerOptions,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        run_loop(db, port, o, cancel).await;
    })
}

async fn run_loop(
    db: Db,
    port: Arc<dyn SheetRefreshPort>,
    o: RunnerOptions,
    cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(o.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut set: JoinSet<()> = JoinSet::new();
    let mut running: HashMap<Id, Claim> = HashMap::new();

    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            some = set.join_next_with_id(), if !set.is_empty() => {
                if let Some(res) = some {
                    match res {
                        Ok((id, ())) => {
                            running.remove(&id);
                        }
                        Err(e) => {
                            running.remove(&e.id());
                            tracing::error!(error = %e, "sheets refresh task ended badly");
                        }
                    }
                }
            }
            _ = ticker.tick() => {
                let free = o.concurrency.saturating_sub(running.len());
                if free == 0 {
                    continue;
                }
                let claimed_at = Instant::now();
                let claims = match store::claim_due(&db, free as i64, o.lease).await {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::error!(error = %e, "sheets refresh: claim failed");
                        continue;
                    }
                };
                for claim in claims {
                    match decide(&claim, o.max_late) {
                        Decision::SkipLate => {
                            tracing::warn!(
                                workbook = %claim.workbook,
                                due_at = %claim.due_at,
                                "sheets refresh skipped: more than {:?} late",
                                o.max_late
                            );
                            skip_claim(&db, port.as_ref(), &claim).await;
                        }
                        Decision::SkipCrashed => {
                            tracing::warn!(
                                workbook = %claim.workbook,
                                reclaims = claim.reclaims,
                                "sheets refresh skipped: two earlier runs never ended (a replica died or a lease was lost)"
                            );
                            skip_claim(&db, port.as_ref(), &claim).await;
                        }
                        Decision::Run => {
                            let task_claim = claim.clone();
                            let handle = set.spawn(run_and_finish(
                                db.clone(),
                                port.clone(),
                                task_claim,
                                claimed_at,
                                o,
                            ));
                            running.insert(handle.id(), claim);
                        }
                    }
                }
            }
        }
    }

    // Shutdown: stop claiming, drop the runs, and hand the claims back so another replica can
    // start them at once.
    set.abort_all();
    while set.join_next_with_id().await.is_some() {}
    for (_, claim) in running {
        match store::release(&db, &claim).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(workbook = %claim.workbook, "sheets refresh claim already gone on shutdown")
            }
            Err(e) => tracing::warn!(error = %e, "sheets refresh: release failed on shutdown"),
        }
    }
}

async fn run_and_finish(
    db: Db,
    port: Arc<dyn SheetRefreshPort>,
    claim: Claim,
    claimed_at: Instant,
    o: RunnerOptions,
) {
    let outcome = run_with_renewal(&db, port.as_ref(), &claim, claimed_at, &o).await;
    let how = match outcome {
        RunEnd::LostLease => return,
        RunEnd::Finished(Ok(outcome)) => finish_for(outcome.after),
        RunEnd::Finished(Err(e)) => {
            tracing::warn!(workbook = %claim.workbook, error = %e, "sheets refresh failed");
            error_finish(claim.attempt)
        }
        RunEnd::Panicked => {
            tracing::error!(workbook = %claim.workbook, "sheets refresh panicked");
            error_finish(claim.attempt)
        }
    };
    match store::finish(&db, &claim, how).await {
        Ok(true) => {
            if matches!(how, Finish::RetryAfter(_)) {
                match store::retry_pending(&db, claim.workspace, claim.workbook).await {
                    Ok(false) => {
                        if let Err(e) = port.retry_given_up(claim.workspace, claim.workbook).await {
                            tracing::warn!(workbook = %claim.workbook, error = %e, "sheets refresh: retry-given-up notify failed");
                        }
                    }
                    Ok(true) => {}
                    Err(e) => {
                        tracing::warn!(workbook = %claim.workbook, error = %e, "sheets refresh: retry_pending check failed")
                    }
                }
            }
        }
        Ok(false) => {
            tracing::warn!(workbook = %claim.workbook, "sheets refresh lease lost; nothing written")
        }
        Err(e) => {
            tracing::error!(workbook = %claim.workbook, error = %e, "sheets refresh: finish failed")
        }
    }
}

async fn skip_claim(db: &Db, port: &dyn SheetRefreshPort, claim: &Claim) {
    match store::finish(db, claim, Finish::Next).await {
        Ok(true) => {
            if claim.attempt == 2 {
                if let Err(e) = port.retry_given_up(claim.workspace, claim.workbook).await {
                    tracing::warn!(workbook = %claim.workbook, error = %e, "sheets refresh: retry-given-up notify failed");
                }
            }
        }
        Ok(false) => {}
        Err(e) => tracing::error!(error = %e, "sheets refresh: finish failed"),
    }
}

fn finish_for(after: AfterRun) -> Finish {
    match after {
        AfterRun::Next => Finish::Next,
        AfterRun::RetryAfter(d) => Finish::RetryAfter(d),
        AfterRun::Stop => Finish::Stop,
    }
}

fn error_finish(attempt: u8) -> Finish {
    if attempt <= 1 {
        Finish::RetryAfter(RETRY_AFTER)
    } else {
        Finish::Next
    }
}

enum RunEnd {
    Finished(Result<RefreshOutcome, String>),
    Panicked,
    LostLease,
}

async fn run_with_renewal(
    db: &Db,
    port: &dyn SheetRefreshPort,
    claim: &Claim,
    claimed_at: Instant,
    o: &RunnerOptions,
) -> RunEnd {
    let run = ScheduledRun {
        fired_at: claim.fired_at,
        attempt: claim.attempt,
    };
    let mut renew_ticker = tokio::time::interval_at(Instant::now() + o.renew_every, o.renew_every);
    renew_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let stale_after = o.lease.saturating_sub(o.renew_every);
    // The database set the lease no earlier than the statement was sent, so counting from the
    // send time never overstates what is left of it.
    let mut last_ok = claimed_at;

    let fut =
        AssertUnwindSafe(port.run_scheduled(claim.workspace, claim.workbook, run)).catch_unwind();
    tokio::pin!(fut);

    loop {
        tokio::select! {
            res = &mut fut => {
                return match res {
                    Ok(r) => RunEnd::Finished(r),
                    Err(_) => RunEnd::Panicked,
                };
            }
            _ = renew_ticker.tick() => {
                let sent = Instant::now();
                // A renewal can hang (pool, network, row lock) as well as fail; the run must not
                // outlive its lease while waiting for the answer. It goes on meanwhile: one that
                // ends is kept, and `finish` is what checks the claim.
                let renewal =
                    tokio::time::timeout_at(last_ok + stale_after, store::renew(db, claim, o.lease));
                let answer = tokio::select! {
                    biased;
                    res = &mut fut => {
                        return match res {
                            Ok(r) => RunEnd::Finished(r),
                            Err(_) => RunEnd::Panicked,
                        };
                    }
                    answer = renewal => answer,
                };
                match answer {
                    Ok(Ok(true)) => last_ok = sent,
                    Ok(Ok(false)) => {
                        tracing::warn!(workbook = %claim.workbook, "sheets refresh lease lost; dropping the run");
                        return RunEnd::LostLease;
                    }
                    Ok(Err(e)) => {
                        tracing::warn!(workbook = %claim.workbook, error = %e, "sheets refresh: renew failed");
                        if last_ok.elapsed() >= stale_after {
                            tracing::warn!(workbook = %claim.workbook, "sheets refresh: no renewal for {:?}; dropping the run", stale_after);
                            return RunEnd::LostLease;
                        }
                    }
                    Err(_) => {
                        tracing::warn!(workbook = %claim.workbook, "sheets refresh: no renewal for {:?}; dropping the run", stale_after);
                        return RunEnd::LostLease;
                    }
                }
            }
        }
    }
}

/// Run one tick of the loop: claim up to `concurrency` due rows, skip late or crashed ones, and
/// run the rest together. Returns how many runs were started. The loop itself does not wait on
/// its runs; this helper exists for a caller that wants one pass (tests).
pub async fn tick_once(db: &Db, port: Arc<dyn SheetRefreshPort>, o: RunnerOptions) -> usize {
    let claimed_at = Instant::now();
    let claims = match store::claim_due(db, o.concurrency as i64, o.lease).await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "sheets refresh: claim failed");
            return 0;
        }
    };
    let mut handles = Vec::new();
    for claim in claims {
        match decide(&claim, o.max_late) {
            Decision::SkipLate => {
                tracing::warn!(workbook = %claim.workbook, "sheets refresh skipped: more than {:?} late", o.max_late);
                skip_claim(db, port.as_ref(), &claim).await;
            }
            Decision::SkipCrashed => {
                tracing::warn!(workbook = %claim.workbook, reclaims = claim.reclaims, "sheets refresh skipped: two earlier runs never ended (a replica died or a lease was lost)");
                skip_claim(db, port.as_ref(), &claim).await;
            }
            Decision::Run => {
                let claim_for_task = claim;
                handles.push(tokio::spawn(run_and_finish(
                    db.clone(),
                    port.clone(),
                    claim_for_task,
                    claimed_at,
                    o,
                )));
            }
        }
    }
    let n = handles.len();
    for handle in handles {
        let _ = handle.await;
    }
    n
}
