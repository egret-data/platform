//! A mail server that accepts the connection and then says nothing must not hold up anyone
//! else's alerts, and its own alert must end as a failed delivery the person can read.
//!
//! No test here waits out the real limit: each one waits for a SIGNAL (the server has the
//! connection, the other mail arrived) and then moves tokio's clock past it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_automation::deliver::destination::{SsrfPolicy, SystemResolver};
use egret_automation::deliver::smtp_config::{SmtpConfigBody, SmtpConfigRepo, TlsMode};
use egret_automation::evaluator::{QueryRunner, RunIdentity};
use egret_automation::render::client::{RenderRequest, Renderer};
use egret_automation::runner::AutomationRunner;
use egret_automation::ScheduleRepo;
use egret_core::tabular::ColumnMeta;
use egret_core::TabularResult;
use egret_metastore::Db;
use futures_util::FutureExt as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Semaphore};
use uuid::Uuid;

/// The runner's own number of alerts at once: this many silent mails used to stop the round.
const TICK_CONCURRENCY: usize = 4;
/// `email::SEND_LIMIT`, written out: the tests pin the value, not the constant.
const LIMIT: Duration = Duration::from_secs(30);
/// Bound on a signal that must come; only a broken build waits this long.
const SOON: Duration = Duration::from_secs(20);

// ── fakes ────────────────────────────────────────────────────────────────

/// Every query answers one row. A query of the `held` database first waits for `gate`.
struct OneRow {
    held: Mutex<Option<Uuid>>,
    gate: Semaphore,
}
#[async_trait::async_trait]
impl QueryRunner for OneRow {
    async fn run(
        &self,
        db: Uuid,
        _sql: &str,
        _identity: &RunIdentity,
        _limit: Option<usize>,
    ) -> Result<TabularResult, String> {
        let held = *self.held.lock().unwrap() == Some(db);
        if held {
            self.gate.acquire().await.unwrap().forget();
        }
        Ok(TabularResult {
            columns: vec![ColumnMeta {
                name: "v".into(),
                ty: "bigint".into(),
            }],
            rows: vec![vec![serde_json::json!(7)]],
            row_count: 1,
            bytes_scanned: None,
            truncated: false,
        })
    }
}

struct NoMinter;
#[async_trait::async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for NoMinter {
    async fn mint(
        &self,
        _user: Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Err(egret_analytics_api::engine_token::BrokerError::NoRefreshToken)
    }
}

struct NeverRenderer;
#[async_trait::async_trait]
impl Renderer for NeverRenderer {
    async fn render(&self, _req: RenderRequest) -> Result<Vec<u8>, String> {
        Err("these alerts have no picture".into())
    }
}

struct NeverPdp;
#[async_trait::async_trait]
impl egret_core::authz::Pdp for NeverPdp {
    async fn authorize(
        &self,
        _subject: &egret_core::authz::Subject,
        _action: &str,
        _resource: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        panic!("an engine alert must never consult the PDP");
    }
}

/// Accepts every connection, keeps it open and never writes a byte. One signal per connection.
async fn silent_smtp() -> (u16, mpsc::UnboundedReceiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            open.push(stream);
            let _ = tx.send(());
        }
    });
    (port, rx)
}

/// A working server: takes every mail and signals each one.
async fn working_smtp() -> (u16, mpsc::UnboundedReceiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(take_mail(stream, tx.clone()));
        }
    });
    (port, rx)
}

async fn take_mail(stream: TcpStream, tx: mpsc::UnboundedSender<()>) -> std::io::Result<()> {
    let (reader, mut w) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();
    w.write_all(b"220 mock ESMTP\r\n").await?;
    let mut in_data = false;
    while let Some(line) = lines.next_line().await? {
        if in_data {
            if line == "." {
                in_data = false;
                let _ = tx.send(());
                w.write_all(b"250 queued\r\n").await?;
            }
            continue;
        }
        let verb = line.to_ascii_uppercase();
        if verb.starts_with("DATA") {
            in_data = true;
            w.write_all(b"354 go\r\n").await?;
        } else if verb.starts_with("QUIT") {
            return w.write_all(b"221 bye\r\n").await;
        } else {
            w.write_all(b"250 ok\r\n").await?;
        }
    }
    Ok(())
}

// ── fixture ──────────────────────────────────────────────────────────────

/// The test's own pool, whose acquire timeout does not expire when [`skip`] moves the clock.
async fn db(pool: PgPoolOptions, connect: PgConnectOptions) -> Db {
    Db {
        pool: pool
            .acquire_timeout(Duration::from_secs(3600))
            .connect_with(connect)
            .await
            .unwrap(),
    }
}

fn runner(db: &Db) -> (Arc<AutomationRunner>, Arc<OneRow>) {
    let engine = Arc::new(OneRow {
        held: Mutex::new(None),
        gate: Semaphore::new(0),
    });
    let secrets = egret_secrets::SecretStore::new(db.clone(), None);
    let ws_secrets = egret_secrets::WorkspaceSecretStore::new(db.clone(), secrets.clone());
    let r = Arc::new(AutomationRunner {
        db: db.clone(),
        schedules: ScheduleRepo::new(db.clone(), secrets.clone()),
        databases: egret_query::DatabaseRepo::new(db.clone(), secrets.clone(), ws_secrets),
        users: egret_auth::users::UserRepo::new(db.clone()),
        minter: Arc::new(NoMinter),
        query: engine.clone(),
        pdp: Arc::new(NeverPdp),
        dataapi_endpoints: Arc::new(egret_dataapi::EndpointStore::new(db.clone())),
        dbt_alerts: Arc::new(egret_dbt_api::NoDbtAlerts),
        resolver: Arc::new(SystemResolver),
        policy: SsrfPolicy::default(),
        smtp: SmtpConfigRepo::new(db.clone(), secrets.clone()),
        slack_config: egret_automation::deliver::slack_config::SlackConfigRepo::new(
            db.clone(),
            secrets,
        ),
        charts: egret_bi::ChartRepo::new(db.clone()),
        dashboards: egret_bi::DashboardRepo::new(db.clone()),
        datasets: egret_bi::DatasetRepo::new(db.clone()),
        render_tokens: egret_automation::render::token::RenderTokenRepo::new(db.clone()),
        renderer: Arc::new(NeverRenderer),
        public_url: "https://egret.internal".into(),
        browser_url: "https://egret.internal".into(),
    });
    (r, engine)
}

/// A workspace whose mail goes to `port`, with `alerts` alerts due `minutes_ago` that always
/// fire and mail one person. Returns the schedules.
async fn workspace(r: &AutomationRunner, port: u16, alerts: usize, minutes_ago: i32) -> Vec<Uuid> {
    let pool = &r.db.pool;
    let user: Uuid =
        sqlx::query_scalar("INSERT INTO users (email, provider) VALUES ($1,'local') RETURNING id")
            .bind(format!("o_{}@t.local", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .unwrap();
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug,name,created_by) VALUES ($1,'t',$2) RETURNING id",
    )
    .bind(format!("w-{}", Uuid::new_v4().simple()))
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap();
    let database: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id, delegated) \
         VALUES ($1,'trino','localhost',8080,$2,false) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(pool)
    .await
    .unwrap();
    r.smtp
        .upsert(
            ws,
            &SmtpConfigBody {
                host: "127.0.0.1".into(),
                port: i32::from(port),
                username: None,
                from_address: "alerts@egret.local".into(),
                from_name: None,
                tls_mode: TlsMode::None,
                password: None,
            },
            None,
        )
        .await
        .unwrap();
    let mut ids = Vec::new();
    for i in 0..alerts {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO automation.schedules \
               (workspace_id, type, name, crontab, next_run_at, database_id, sql, \
                validator_type, grace_period_s) \
             VALUES ($1,'alert',$4,'0 * * * *', \
                     now() - make_interval(mins => $3), $2,'SELECT 7','not_null', 3600) \
             RETURNING id",
        )
        .bind(ws)
        .bind(database)
        .bind(minutes_ago)
        .bind(format!("stall test {i}"))
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO automation.schedule_owners (schedule_id, user_id) VALUES ($1,$2)")
            .bind(id)
            .bind(user)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO automation.schedule_recipients (schedule_id, kind, config) \
             VALUES ($1,'email',$2)",
        )
        .bind(id)
        .bind(serde_json::json!({"addresses": ["oncall@example.com"]}))
        .execute(pool)
        .await
        .unwrap();
        ids.push(id);
    }
    ids
}

/// `(state, error, somebody was told)` of each run of `schedules`.
async fn runs(db: &Db, schedules: &[Uuid]) -> Vec<(String, Option<String>, bool)> {
    sqlx::query_as(
        "SELECT state, error, notification_sent_at IS NOT NULL \
           FROM automation.schedule_runs WHERE schedule_id = ANY($1)",
    )
    .bind(schedules)
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

async fn signals(rx: &mut mpsc::UnboundedReceiver<()>, n: usize, what: &str) {
    for i in 0..n {
        tokio::time::timeout(SOON, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("{what}: only {i} of {n}"))
            .expect("the server is still there");
    }
}

/// Move tokio's clock on by `by` at once. The clock runs again right after, so the database
/// work that follows is not raced by timers that jump while it waits.
async fn skip(by: Duration) {
    tokio::time::pause();
    // The first poll moves the clock; nothing else may run before it is started again.
    let _ = tokio::time::advance(by).now_or_never();
    tokio::time::resume();
    tokio::task::yield_now().await;
}

// ── tests ────────────────────────────────────────────────────────────────

/// The silent workspace has as many alerts due as the runner works on at once. The other
/// workspace's alert is held in its query until every silent mail hangs, so whichever the round
/// takes first, its mail must arrive while all of them still do.
#[sqlx::test(migrations = "../../migrations")]
async fn a_silent_mail_server_does_not_delay_another_workspaces_alert(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = db(pool, connect).await;
    let (r, engine) = runner(&db);
    let (silent, mut stuck) = silent_smtp().await;
    let (working, mut arrived) = working_smtp().await;
    let bad = workspace(&r, silent, TICK_CONCURRENCY, 10).await;
    let good = workspace(&r, working, 1, 1).await;
    let good_db: Uuid =
        sqlx::query_scalar("SELECT database_id FROM automation.schedules WHERE id = $1")
            .bind(good[0])
            .fetch_one(&db.pool)
            .await
            .unwrap();
    *engine.held.lock().unwrap() = Some(good_db);

    let tick = tokio::spawn({
        let r = r.clone();
        async move { r.tick_once().await }
    });
    signals(&mut stuck, TICK_CONCURRENCY, "mails to the silent server").await;
    engine.gate.add_permits(1);
    signals(&mut arrived, 1, "the other workspace's mail").await;
    assert!(runs(&db, &bad).await.is_empty(), "the silent mails hang");

    // The round ends at the limit, with a failure the person can read.
    skip(LIMIT).await;
    let n = tokio::time::timeout(SOON, tick)
        .await
        .expect("the round ends at the limit")
        .unwrap();
    assert_eq!(n, TICK_CONCURRENCY + 1);
    assert_eq!(
        runs(&db, &good).await,
        vec![("success".to_string(), None, true)]
    );
    let failed = runs(&db, &bad).await;
    assert_eq!(failed.len(), TICK_CONCURRENCY);
    for (state, error, told) in failed {
        assert_eq!(state, "error");
        assert!(!told, "a mail that timed out told nobody: no quiet period");
        assert_eq!(
            error.as_deref(),
            Some("email: the mail server did not accept the message within 30 seconds")
        );
    }
}

/// More alerts than one workspace may mail at once: the ones still waiting are not tried after
/// the timeout, so the round costs one limit and the next round is not held up either.
#[sqlx::test(migrations = "../../migrations")]
async fn a_silent_mail_server_costs_a_round_one_limit_however_many_alerts_are_due(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = db(pool, connect).await;
    let (r, _) = runner(&db);
    let (silent, mut stuck) = silent_smtp().await;
    let bad = workspace(&r, silent, 10, 10).await;

    let tick = tokio::spawn({
        let r = r.clone();
        async move { r.tick_once().await }
    });
    signals(&mut stuck, 4, "mails to the silent server").await;
    // The other six wait for their turn. A correct runner never opens a fifth connection, however
    // long this waits; the wait only gives a wrong one the time to show it.
    let fifth = tokio::time::timeout(Duration::from_millis(500), stuck.recv()).await;
    assert!(fifth.is_err(), "at most 4 mails of one workspace at once");
    skip(LIMIT).await;
    tokio::time::timeout(SOON, tick)
        .await
        .expect("one limit ends the round")
        .unwrap();

    assert!(stuck.try_recv().is_err(), "at most 4 connections, once");
    let mut errors: Vec<String> = runs(&db, &bad)
        .await
        .into_iter()
        .map(|(state, error, told)| {
            assert_eq!((state.as_str(), told), ("error", false));
            error.expect("the reason is in the run log")
        })
        .collect();
    errors.sort();
    let timed_out = "email: the mail server did not accept the message within 30 seconds";
    let not_tried = "email: not tried, because the mail server stopped answering earlier in \
                     this round";
    assert_eq!(
        errors,
        [[not_tried; 6].as_slice(), &[timed_out; 4]].concat()
    );
}

/// "Run now" has no round around it, and ends at the same limit.
#[sqlx::test(migrations = "../../migrations")]
async fn run_now_against_a_silent_mail_server_ends_at_the_limit_as_a_failure(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = db(pool, connect).await;
    let (r, _) = runner(&db);
    let (silent, mut stuck) = silent_smtp().await;
    let id = workspace(&r, silent, 1, 1).await[0];
    let s = egret_automation::scheduler::claim_due(&db.pool, 1)
        .await
        .unwrap()
        .remove(0);

    let run = tokio::spawn({
        let r = r.clone();
        async move { r.run_now(&s).await }
    });
    signals(&mut stuck, 1, "the mail").await;
    skip(LIMIT).await;
    tokio::time::timeout(SOON, run)
        .await
        .expect("the run ends at the limit")
        .unwrap();
    let log = runs(&db, &[id]).await;
    assert_eq!(log.len(), 1);
    assert_eq!((log[0].0.as_str(), log[0].2), ("error", false));
}

/// A working server takes every mail of a burst bigger than one workspace's share.
#[sqlx::test(migrations = "../../migrations")]
async fn a_burst_of_alerts_all_go_out_through_a_working_server(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = db(pool, connect).await;
    let (r, _) = runner(&db);
    let (working, mut arrived) = working_smtp().await;
    let ids = workspace(&r, working, 10, 1).await;
    assert_eq!(r.tick_once().await, 10);
    signals(&mut arrived, 10, "mails").await;
    assert!(arrived.try_recv().is_err(), "nothing was sent twice");
    let log = runs(&db, &ids).await;
    assert_eq!(log.len(), 10);
    assert!(
        log.iter()
            .all(|(s, e, told)| s == "success" && e.is_none() && *told),
        "{log:?}"
    );
}

/// `#[sqlx::test]` resolves `DATABASE_URL` through dotenvy; see
/// `egret_test_db::assert_database_url_is_exported`.
#[test]
fn database_url_is_exported_rather_than_read_from_dotenv() {
    egret_test_db::assert_database_url_is_exported();
}

/// A timeout of one workspace must not close another workspace's mails of the SAME
/// round, and the next round starts afresh.
#[sqlx::test(migrations = "../../migrations")]
async fn a_timeout_closes_only_its_own_workspaces_mails_and_only_for_that_round(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = db(pool, connect).await;
    let (r, engine) = runner(&db);
    let (silent, mut stuck) = silent_smtp().await;
    let (working, mut arrived) = working_smtp().await;
    let bad = workspace(&r, silent, 6, 10).await;
    let good = workspace(&r, working, 1, 20).await;
    let good_db: Uuid =
        sqlx::query_scalar("SELECT database_id FROM automation.schedules WHERE id = $1")
            .bind(good[0])
            .fetch_one(&db.pool)
            .await
            .unwrap();
    *engine.held.lock().unwrap() = Some(good_db);
    let tick = tokio::spawn({
        let r = r.clone();
        async move { r.tick_once().await }
    });
    signals(&mut stuck, 4, "silent mails").await;
    skip(LIMIT).await;
    for _ in 0..200 {
        if runs(&db, &bad).await.len() == 6 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(runs(&db, &bad).await.len(), 6);
    assert!(runs(&db, &good).await.is_empty());
    engine.gate.add_permits(1);
    signals(
        &mut arrived,
        1,
        "the other workspace's mail after the timeout",
    )
    .await;
    tokio::time::timeout(SOON, tick).await.unwrap().unwrap();
    assert_eq!(
        runs(&db, &good).await,
        vec![("success".to_string(), None, true)]
    );
    // Next round: the same workspace, its server fixed.
    sqlx::query("UPDATE automation.smtp_config SET port = $1 WHERE port = $2")
        .bind(i32::from(working))
        .bind(i32::from(silent))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE automation.schedules SET next_run_at = now() - interval '1 minute' WHERE id = ANY($1)")
        .bind(&bad).execute(&db.pool).await.unwrap();
    assert_eq!(r.tick_once().await, 6);
    signals(&mut arrived, 6, "mails of the next round").await;
}
