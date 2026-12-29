//! `automation.sheet_refreshes` and its store (Airflow A1 Task 2). DB-gated. `#[sqlx::test]`-free,
//! like the rest of this crate's `tests/`: `egret_test_db::url()` gives one private migrated
//! database per test process.

use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use egret_analytics_api::{RefreshFlowSpec, SheetRefreshFlowPort};
use egret_automation::sheet_refresh::store::{claim_due, finish, release, renew, Finish};
use egret_automation::sheet_refresh::SheetRefreshScheduler;
use egret_metastore::Db;
use uuid::Uuid;

/// The binary shares one database between its tests; claimers take due rows across all
/// workspaces, so only one test may run at a time.
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fx {
    db: Db,
    ws: Uuid,
    other_ws: Uuid,
    user: Uuid,
    scheduler: SheetRefreshScheduler,
}

#[derive(Debug, PartialEq)]
struct Row {
    enabled: bool,
    cron: String,
    timezone: String,
    generation: i64,
    next_run_at: Option<DateTime<Utc>>,
    attempt: i16,
    retry_at: Option<DateTime<Utc>>,
    claim_token: Option<Uuid>,
    lease_until: Option<DateTime<Utc>>,
    reclaims: i16,
    updated_at: DateTime<Utc>,
}

async fn setup() -> Option<Fx> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 8).await.expect("connect");
    db.migrate().await.expect("migrate");
    // The binary shares one database; claimers see every workspace's due rows.
    sqlx::query("DELETE FROM automation.sheet_refreshes")
        .execute(&db.pool)
        .await
        .unwrap();
    let user: Uuid =
        sqlx::query_scalar("INSERT INTO users (email, provider) VALUES ($1, 'local') RETURNING id")
            .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let mk_ws = |db: Db, user: Uuid| async move {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by) VALUES ($1, 't', $2) RETURNING id",
        )
        .bind(format!("w-{}", Uuid::new_v4().simple()))
        .bind(user)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        id
    };
    let ws = mk_ws(db.clone(), user).await;
    let other_ws = mk_ws(db.clone(), user).await;
    Some(Fx {
        scheduler: SheetRefreshScheduler::new(db.clone()),
        db,
        ws,
        other_ws,
        user,
    })
}

async fn mk_workbook(db: &Db, ws: Uuid, user: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(ws)
    .bind(format!("wb {}", id.simple()))
    .bind(user)
    .execute(&db.pool)
    .await
    .unwrap();
    id
}

impl Fx {
    fn spec(&self, wb: Uuid, cron: &str, tz: &str, enabled: bool) -> RefreshFlowSpec {
        RefreshFlowSpec {
            workspace: self.ws,
            workbook: wb,
            cron: cron.into(),
            timezone: tz.into(),
            enabled,
            by: self.user,
        }
    }

    async fn sync(&self, wb: Uuid, cron: &str, tz: &str, enabled: bool) {
        self.scheduler
            .sync(self.spec(wb, cron, tz, enabled))
            .await
            .unwrap();
    }

    async fn row(&self, wb: Uuid) -> Option<Row> {
        type RowT = (
            bool,
            String,
            String,
            i64,
            Option<DateTime<Utc>>,
            i16,
            Option<DateTime<Utc>>,
            Option<Uuid>,
            Option<DateTime<Utc>>,
            i16,
            DateTime<Utc>,
        );
        let r: Option<RowT> = sqlx::query_as(
            "SELECT enabled, cron, timezone, generation, next_run_at, attempt, retry_at, \
                    claim_token, lease_until, reclaims, updated_at \
               FROM automation.sheet_refreshes WHERE workbook_id = $1",
        )
        .bind(wb)
        .fetch_optional(&self.db.pool)
        .await
        .unwrap();
        r.map(
            |(
                enabled,
                cron,
                timezone,
                generation,
                next_run_at,
                attempt,
                retry_at,
                claim_token,
                lease_until,
                reclaims,
                updated_at,
            )| Row {
                enabled,
                cron,
                timezone,
                generation,
                next_run_at,
                attempt,
                retry_at,
                claim_token,
                lease_until,
                reclaims,
                updated_at,
            },
        )
    }

    async fn make_due(&self, wb: Uuid, ago: Duration) {
        sqlx::query(
            "UPDATE automation.sheet_refreshes SET next_run_at = now() - make_interval(secs => $2) \
              WHERE workbook_id = $1",
        )
        .bind(wb)
        .bind(ago.as_secs_f64())
        .execute(&self.db.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn sync_creates_a_row_with_its_next_time() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "Asia/Ho_Chi_Minh", true).await;
    let r = fx.row(wb).await.expect("one row");
    assert!(r.enabled);
    assert_eq!(r.cron, "0 8 * * *");
    assert_eq!(r.timezone, "Asia/Ho_Chi_Minh");
    assert_eq!(r.generation, 1);
    assert_eq!(r.attempt, 1);
    assert!(r.retry_at.is_none());
    assert!(r.claim_token.is_none() && r.lease_until.is_none());
    let next = r.next_run_at.expect("next_run_at");
    // 08:00 in Ho Chi Minh is 01:00 UTC.
    assert_eq!((next.hour(), next.minute()), (1, 0), "{next}");
    assert!(next > Utc::now());
    let shown = fx.scheduler.next_run(fx.ws, wb).await.unwrap();
    assert_eq!(shown, Some(next));
}

#[tokio::test]
async fn same_sync_changes_nothing() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "Asia/Ho_Chi_Minh", true).await;
    let a = fx.row(wb).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    fx.sync(wb, "0 8 * * *", "Asia/Ho_Chi_Minh", true).await;
    let b = fx.row(wb).await.unwrap();
    assert_eq!(a, b, "a repeated save must write nothing");
}

#[tokio::test]
async fn pause_and_resume_do_not_catch_up() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "Asia/Ho_Chi_Minh", true).await;
    fx.sync(wb, "0 8 * * *", "Asia/Ho_Chi_Minh", false).await;
    let r = fx.row(wb).await.unwrap();
    assert!(!r.enabled, "{r:?}");
    assert_eq!(r.next_run_at, None);
    assert_eq!(fx.scheduler.next_run(fx.ws, wb).await.unwrap(), None);
    let before = Utc::now();
    fx.sync(wb, "0 8 * * *", "Asia/Ho_Chi_Minh", true).await;
    let r = fx.row(wb).await.unwrap();
    assert!(r.enabled);
    assert!(r.next_run_at.unwrap() > before, "resume is from now");
    assert_eq!(r.generation, 3);
}

#[tokio::test]
async fn sync_works_while_the_policy_row_is_locked() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    sqlx::query(
        "INSERT INTO sheets.refresh_policies \
            (workbook_id, mode, schedule, enabled, updated_by) \
         VALUES ($1, 'scheduled', \
                 '{\"cadence\":\"daily\",\"minute\":0,\"hour\":8,\"weekday\":null,\"timezone\":\"Asia/Ho_Chi_Minh\"}', \
                 true, $2)",
    )
    .bind(wb)
    .bind(fx.user)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let mut tx = fx.db.pool.begin().await.unwrap();
    let _locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT workbook_id FROM sheets.refresh_policies WHERE workbook_id = $1 FOR UPDATE",
    )
    .bind(wb)
    .fetch_optional(&mut *tx)
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        fx.scheduler
            .sync(fx.spec(wb, "0 8 * * *", "Asia/Ho_Chi_Minh", true)),
    )
    .await
    .expect("sync must not wait on the policy lock")
    .unwrap();
    tokio::time::timeout(Duration::from_secs(1), fx.scheduler.remove(fx.ws, wb))
        .await
        .expect("remove must not wait on the policy lock")
        .unwrap();
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn remove_twice_is_fine() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.scheduler.remove(fx.ws, wb).await.unwrap();
    fx.scheduler.remove(fx.ws, wb).await.unwrap();
    assert!(fx.row(wb).await.is_none());
}

#[tokio::test]
async fn deleting_the_workbook_deletes_the_row() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    sqlx::query("DELETE FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM automation.sheet_refreshes WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn two_claimers_never_share_a_row() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let mut workbooks = Vec::new();
    for _ in 0..50 {
        let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
        fx.sync(wb, "0 8 * * *", "UTC", true).await;
        fx.make_due(wb, Duration::from_secs(60)).await;
        workbooks.push(wb);
    }
    let mut tasks = Vec::new();
    for _ in 0..5 {
        let db = fx.db.clone();
        tasks.push(tokio::spawn(async move {
            claim_due(&db, 50, Duration::from_secs(60)).await.unwrap()
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    let mut ids: Vec<Uuid> = all.iter().map(|c| c.workbook).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(all.len(), 50, "each row is claimed once");
    assert_eq!(ids.len(), 50, "50 different workbooks");
    for wb in workbooks {
        assert!(ids.contains(&wb));
    }
}

#[tokio::test]
async fn a_locked_row_is_skipped_not_waited_on() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let locked = mk_workbook(&fx.db, fx.ws, fx.user).await;
    let free = mk_workbook(&fx.db, fx.ws, fx.user).await;
    for wb in [locked, free] {
        fx.sync(wb, "0 8 * * *", "UTC", true).await;
        fx.make_due(wb, Duration::from_secs(60)).await;
    }
    let mut tx = fx.db.pool.begin().await.unwrap();
    let _hold: Option<Uuid> = sqlx::query_scalar(
        "SELECT workbook_id FROM automation.sheet_refreshes WHERE workbook_id = $1 FOR UPDATE",
    )
    .bind(locked)
    .fetch_optional(&mut *tx)
    .await
    .unwrap();
    let claimed = tokio::time::timeout(
        Duration::from_secs(1),
        claim_due(&fx.db, 10, Duration::from_secs(120)),
    )
    .await
    .expect("claim_due must skip a locked row, not wait for it")
    .unwrap();
    assert!(
        claimed.iter().any(|c| c.workbook == free),
        "the unlocked row is claimed: {claimed:?}"
    );
    assert!(
        claimed.iter().all(|c| c.workbook != locked),
        "the locked row is skipped: {claimed:?}"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn a_stop_pauses_the_schedule() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.make_due(wb, Duration::from_secs(60)).await;
    let c = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap()
        .remove(0);
    assert!(finish(&fx.db, &c, Finish::Stop).await.unwrap());
    let r = fx.row(wb).await.unwrap();
    assert!(!r.enabled, "{r:?}");
    assert_eq!(r.next_run_at, None);
    assert_eq!(r.retry_at, None);
    assert!(r.claim_token.is_none());
    assert_eq!(fx.scheduler.next_run(fx.ws, wb).await.unwrap(), None);
}

#[tokio::test]
async fn a_live_lease_is_not_claimed() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.make_due(wb, Duration::from_secs(60)).await;
    let c1 = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap();
    assert_eq!(c1.len(), 1);
    let c2 = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap();
    assert!(c2.is_empty(), "a live lease is not claimed: {c2:?}");
}

#[tokio::test]
async fn an_expired_lease_is_claimed_and_counted() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.make_due(wb, Duration::from_secs(60)).await;
    let c1 = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap();
    assert_eq!(c1.len(), 1);
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET lease_until = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let c2 = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap();
    assert_eq!(c2.len(), 1);
    assert_eq!(c2[0].reclaims, 1);
    assert_ne!(c2[0].token, c1[0].token);
}

#[tokio::test]
async fn an_old_token_writes_nothing() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.make_due(wb, Duration::from_secs(60)).await;
    let old = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap()
        .remove(0);
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET lease_until = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let new = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap()
        .remove(0);
    assert_ne!(old.token, new.token);
    let before = fx.row(wb).await.unwrap();
    assert!(!renew(&fx.db, &old, Duration::from_secs(120)).await.unwrap());
    assert!(!finish(&fx.db, &old, Finish::Next).await.unwrap());
    assert!(!release(&fx.db, &old).await.unwrap());
    let after = fx.row(wb).await.unwrap();
    assert_eq!(before, after, "the old token must write nothing");
    assert_eq!(after.claim_token, Some(new.token));
}

#[tokio::test]
async fn finish_drops_times_that_passed() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 * * * *", "UTC", true).await;
    let now = Utc::now();
    sqlx::query(
        "UPDATE automation.sheet_refreshes \
            SET next_run_at = now() - interval '3 hours', retry_at = NULL \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let c = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap()
        .remove(0);
    assert!(finish(&fx.db, &c, Finish::Next).await.unwrap());
    let r = fx.row(wb).await.unwrap();
    assert!(r.next_run_at.unwrap() > now, "{:?}", r.next_run_at);
    assert_eq!(r.attempt, 1);
    assert!(r.retry_at.is_none());
    assert!(r.claim_token.is_none());
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM automation.sheet_refreshes WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn an_edit_during_a_run_wins() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.make_due(wb, Duration::from_secs(60)).await;
    let c = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap()
        .remove(0);
    fx.sync(wb, "15 * * * *", "UTC", true).await;
    assert!(finish(&fx.db, &c, Finish::Stop).await.unwrap());
    let r = fx.row(wb).await.unwrap();
    assert!(r.enabled, "an edit during a run wins over Stop");
    assert_eq!(r.cron, "15 * * * *");
    assert_eq!(r.generation, 2);
    let next = r.next_run_at.expect("still scheduled");
    assert_eq!(next.minute(), 15);
    assert!(r.claim_token.is_none());
}

#[tokio::test]
async fn retry_keeps_fired_at() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.make_due(wb, Duration::from_secs(60)).await;
    let c = claim_due(&fx.db, 10, Duration::from_secs(120))
        .await
        .unwrap()
        .remove(0);
    let now = Utc::now();
    assert!(
        finish(&fx.db, &c, Finish::RetryAfter(Duration::from_secs(300)))
            .await
            .unwrap()
    );
    let r = fx.row(wb).await.unwrap();
    assert_eq!(r.attempt, 2);
    assert_eq!(r.next_run_at, Some(c.fired_at), "fired_at is unchanged");
    let retry = r.retry_at.expect("retry_at");
    let delta = (retry - now).num_seconds();
    assert!(
        (290..=310).contains(&delta),
        "retry_at {retry} vs now {now}"
    );
    assert!(r.claim_token.is_none());
    assert!(r.enabled);
}

#[tokio::test]
async fn another_workspace_cannot_remove() {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = mk_workbook(&fx.db, fx.ws, fx.user).await;
    fx.sync(wb, "0 8 * * *", "UTC", true).await;
    fx.scheduler.remove(fx.other_ws, wb).await.unwrap();
    assert!(fx.row(wb).await.is_some(), "the row stays");
    assert_eq!(
        fx.scheduler.next_run(fx.other_ws, wb).await.unwrap(),
        None,
        "another workspace sees nothing"
    );
    assert!(fx.scheduler.next_run(fx.ws, wb).await.unwrap().is_some());
}
