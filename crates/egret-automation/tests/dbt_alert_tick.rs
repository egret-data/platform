//! P4.5: the `dbt_alert` dispatch, end to end through `AutomationRunner`.
//!
//! The dbt side is a fake `DbtAlertPort` whose answer a test sets, so these tests are about what the
//! runner does with a number of open incidents: fire, keep quiet for the grace period, say
//! "resolved" once, and refuse to measure for an owner who lost the read permissions. The real port
//! (reading dbt's tables, scoped to a workspace) is tested in `egret-dbt`.

use std::sync::{Arc, Mutex};

use egret_automation::deliver::destination::{Resolver, SsrfPolicy};
use egret_automation::evaluator::{QueryRunner, RunIdentity};
use egret_automation::render::client::{RenderRequest, Renderer};
use egret_automation::runner::AutomationRunner;
use egret_automation::ScheduleRepo;
use egret_automation_api::DbtAlertCondition;
use egret_core::TabularResult;
use egret_dbt_api::{DbtAlertIncident, DbtAlertMeasure, DbtAlertPort, DbtAlertPortError};
use egret_metastore::Db;
use uuid::Uuid;

/// A run needs an owner who is still a member of the schedule's workspace.
async fn owners_join_the_workspace(pool: &sqlx::PgPool, schedule: uuid::Uuid) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', o.user_id, r.id, 'workspace', s.workspace_id \
           FROM automation.schedule_owners o \
           JOIN automation.schedules s ON s.id = o.schedule_id \
           JOIN roles r ON r.scope = 'workspace' AND r.name = 'ws_viewer' \
          WHERE o.schedule_id = $1 \
         ON CONFLICT DO NOTHING",
    )
    .bind(schedule)
    .execute(pool)
    .await
    .unwrap();
}

struct NeverEngine;
#[async_trait::async_trait]
impl QueryRunner for NeverEngine {
    async fn run(
        &self,
        _: Uuid,
        _: &str,
        _: &RunIdentity,
        _: Option<usize>,
    ) -> Result<TabularResult, String> {
        Err("a dbt_alert must not run SQL".into())
    }
}
struct NoMinter;
#[async_trait::async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for NoMinter {
    async fn mint(
        &self,
        _: Uuid,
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
    async fn render(&self, _: RenderRequest) -> Result<Vec<u8>, String> {
        Err("no render".into())
    }
}
struct LoopbackDns(std::net::SocketAddr);
#[async_trait::async_trait]
impl Resolver for LoopbackDns {
    async fn resolve(&self, _: &str, _: u16) -> Result<Vec<std::net::SocketAddr>, std::io::Error> {
        Ok(vec![self.0])
    }
}

/// Allows every action except the ones in `deny`; records the calls.
struct FakePdp {
    deny: Mutex<Vec<String>>,
    calls: Mutex<Vec<(Uuid, String)>>,
}
#[async_trait::async_trait]
impl egret_core::authz::Pdp for FakePdp {
    async fn authorize(
        &self,
        subject: &egret_core::authz::Subject,
        action: &str,
        _: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        self.calls
            .lock()
            .unwrap()
            .push((subject.user_id.0, action.to_string()));
        let allow = !self.deny.lock().unwrap().iter().any(|d| d == action);
        Ok(egret_core::authz::Decision {
            allow,
            reasons: vec![],
        })
    }
}

/// The dbt side: `open` incidents right now.
struct FakeDbt {
    open: Mutex<usize>,
    measured: Mutex<usize>,
}
#[async_trait::async_trait]
impl DbtAlertPort for FakeDbt {
    async fn check(
        &self,
        _: Uuid,
        _: &DbtAlertCondition,
    ) -> Result<Vec<String>, DbtAlertPortError> {
        Ok(vec![])
    }
    async fn measure(
        &self,
        _: Uuid,
        _: &DbtAlertCondition,
    ) -> Result<DbtAlertMeasure, DbtAlertPortError> {
        *self.measured.lock().unwrap() += 1;
        let n = *self.open.lock().unwrap();
        Ok(DbtAlertMeasure {
            value: n as f64,
            incidents: (0..n)
                .map(|i| DbtAlertIncident {
                    key: format!("model.shop.m{i}"),
                    title: format!("model.shop.m{i} failed"),
                    path: format!("/runs/p1/r{i}"),
                    since: None,
                })
                .collect(),
            environment: "prod".into(),
        })
    }
}

/// A webhook receiver that keeps every request it gets.
async fn receiver() -> (std::net::SocketAddr, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let got2 = got.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65536];
            if let Ok(n) = stream.read(&mut buf).await {
                got2.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).to_string());
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        }
    });
    (addr, got)
}

struct Fx {
    runner: AutomationRunner,
    db: Db,
    schedule: Uuid,
    slug: String,
    pdp: Arc<FakePdp>,
    dbt: Arc<FakeDbt>,
    hooks: Arc<Mutex<Vec<String>>>,
}

async fn setup(pool: sqlx::PgPool, open: usize, send_resolved: bool, grace_s: i32) -> Fx {
    let db = Db { pool };
    let user: Uuid =
        sqlx::query_scalar("INSERT INTO users (email, provider) VALUES ($1,'local') RETURNING id")
            .bind(format!("o_{}@t.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let slug = format!("w-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug,name,created_by) VALUES ($1,'t',$2) RETURNING id",
    )
    .bind(&slug)
    .bind(user)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let cond = serde_json::json!({
        "kind": "node_failed", "project_id": Uuid::new_v4(), "environment_id": Uuid::new_v4(),
        "scope": {"kind": "project", "value": null}, "send_resolved": send_resolved
    });
    let schedule: Uuid = sqlx::query_scalar(
        "INSERT INTO automation.schedules \
           (workspace_id, type, name, crontab, next_run_at, validator_type, validator_config, \
            dbt_condition, grace_period_s) \
         VALUES ($1,'dbt_alert','dbt tick test','*/5 * * * *', now() - interval '1 minute', \
                 'operator', '{\"op\": \">\", \"threshold\": 0}', $2, $3) RETURNING id",
    )
    .bind(ws)
    .bind(cond)
    .bind(grace_s)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO automation.schedule_owners (schedule_id, user_id) VALUES ($1,$2)")
        .bind(schedule)
        .bind(user)
        .execute(&db.pool)
        .await
        .unwrap();
    owners_join_the_workspace(&db.pool, schedule).await;
    sqlx::query(
        "INSERT INTO automation.schedule_recipients (schedule_id, kind, config) \
         VALUES ($1,'webhook',$2)",
    )
    .bind(schedule)
    .bind(serde_json::json!({"url": "http://hook.test:1/x"}))
    .execute(&db.pool)
    .await
    .unwrap();

    let (addr, hooks) = receiver().await;
    sqlx::query("UPDATE automation.schedule_recipients SET config = $2 WHERE schedule_id = $1")
        .bind(schedule)
        .bind(serde_json::json!({"url": format!("http://hook.test:{}/x", addr.port())}))
        .execute(&db.pool)
        .await
        .unwrap();
    let pdp = Arc::new(FakePdp {
        deny: Mutex::new(vec![]),
        calls: Mutex::new(vec![]),
    });
    let dbt = Arc::new(FakeDbt {
        open: Mutex::new(open),
        measured: Mutex::new(0),
    });
    let secrets = egret_secrets::SecretStore::new(db.clone(), None);
    let ws_secrets = egret_secrets::WorkspaceSecretStore::new(db.clone(), secrets.clone());
    let runner = AutomationRunner {
        db: db.clone(),
        schedules: ScheduleRepo::new(
            db.clone(),
            egret_secrets::SecretStore::new(
                db.clone(),
                Some(egret_secrets::Crypto::new(&[9u8; 32]).unwrap()),
            ),
        ),
        databases: egret_query::DatabaseRepo::new(db.clone(), secrets, ws_secrets),
        users: egret_auth::users::UserRepo::new(db.clone()),
        minter: Arc::new(NoMinter),
        query: Arc::new(NeverEngine),
        pdp: pdp.clone(),
        dataapi_endpoints: Arc::new(egret_dataapi::EndpointStore::new(db.clone())),
        dbt_alerts: dbt.clone(),
        resolver: Arc::new(LoopbackDns(addr)),
        policy: SsrfPolicy {
            allow_hosts: vec!["hook.test".into()],
        },
        smtp: egret_automation::deliver::smtp_config::SmtpConfigRepo::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
        ),
        slack_config: egret_automation::deliver::slack_config::SlackConfigRepo::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
        ),
        charts: egret_bi::ChartRepo::new(db.clone()),
        dashboards: egret_bi::DashboardRepo::new(db.clone()),
        datasets: egret_bi::DatasetRepo::new(db.clone()),
        render_tokens: egret_automation::render::token::RenderTokenRepo::new(db.clone()),
        renderer: Arc::new(NeverRenderer),
        public_url: "https://egret.internal".into(),
        browser_url: "https://egret.internal".into(),
    };
    Fx {
        runner,
        db,
        schedule,
        slug,
        pdp,
        dbt,
        hooks,
    }
}

/// Make the schedule due again and run one tick.
async fn tick(fx: &Fx) {
    sqlx::query(
        "UPDATE automation.schedules SET next_run_at = now() - interval '1 minute' WHERE id = $1",
    )
    .bind(fx.schedule)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(fx.runner.tick_once().await, 1, "one schedule was due");
}

async fn log(fx: &Fx) -> Vec<(String, Option<f64>, Option<String>)> {
    sqlx::query_as(
        "SELECT state, value, error FROM automation.schedule_runs WHERE schedule_id = $1 \
         ORDER BY started_at, id",
    )
    .bind(fx.schedule)
    .fetch_all(&fx.db.pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn open_incidents_fire_a_webhook_with_absolute_links(pool: sqlx::PgPool) {
    let fx = setup(pool, 2, true, 3600).await;
    tick(&fx).await;
    assert_eq!(
        log(&fx).await,
        vec![("success".to_string(), Some(2.0), None)]
    );
    let hooks = fx.hooks.lock().unwrap();
    assert_eq!(hooks.len(), 1, "one webhook");
    let body = &hooks[0];
    assert!(body.contains("\"state\":\"success\""), "{body}");
    assert!(
        body.contains(&format!(
            "https://egret.internal/pipelines/{}/runs/p1/r0",
            fx.slug
        )),
        "the incident links are absolute: {body}"
    );
    assert!(body.contains("model.shop.m1 failed"), "{body}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_quiet_period_does_not_repeat_the_message(pool: sqlx::PgPool) {
    let fx = setup(pool, 1, true, 3600).await;
    tick(&fx).await;
    tick(&fx).await;
    tick(&fx).await;
    let states: Vec<String> = log(&fx).await.into_iter().map(|r| r.0).collect();
    assert_eq!(states, vec!["success", "grace", "grace"]);
    assert_eq!(
        fx.hooks.lock().unwrap().len(),
        1,
        "sent once, not three times"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn when_the_incidents_are_gone_one_resolved_message_goes_out(pool: sqlx::PgPool) {
    let fx = setup(pool, 3, true, 3600).await;
    tick(&fx).await;
    *fx.dbt.open.lock().unwrap() = 0;
    tick(&fx).await;
    tick(&fx).await;
    let states: Vec<String> = log(&fx).await.into_iter().map(|r| r.0).collect();
    assert_eq!(states, vec!["success", "success", "noop"]);
    let hooks = fx.hooks.lock().unwrap();
    assert_eq!(hooks.len(), 2, "the alert and one all-clear, nothing after");
    assert!(hooks[0].contains("\"state\":\"success\""), "{}", hooks[0]);
    assert!(hooks[1].contains("\"state\":\"resolved\""), "{}", hooks[1]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn no_resolved_message_when_the_alert_does_not_ask_for_one(pool: sqlx::PgPool) {
    let fx = setup(pool, 3, false, 3600).await;
    tick(&fx).await;
    *fx.dbt.open.lock().unwrap() = 0;
    tick(&fx).await;
    assert_eq!(fx.hooks.lock().unwrap().len(), 1, "only the alert");
    assert_eq!(log(&fx).await[1].0, "noop");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_resolved_message_does_not_start_the_quiet_period(pool: sqlx::PgPool) {
    // grace 0 would hide the bug; a long grace measured from the FIRST firing would too. The
    // all-clear itself must not be recorded as "someone was told about an incident".
    let fx = setup(pool, 1, true, 3600).await;
    tick(&fx).await;
    *fx.dbt.open.lock().unwrap() = 0;
    tick(&fx).await;
    let sent_at: Vec<Option<chrono::DateTime<chrono::Utc>>> = sqlx::query_scalar(
        "SELECT notification_sent_at FROM automation.schedule_runs WHERE schedule_id = $1 \
         ORDER BY started_at, id",
    )
    .bind(fx.schedule)
    .fetch_all(&fx.db.pool)
    .await
    .unwrap();
    assert!(sent_at[0].is_some(), "the alert started the quiet period");
    assert!(sent_at[1].is_none(), "the all-clear did not");
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_owner_who_lost_dbt_read_gets_an_error_and_nothing_is_sent(pool: sqlx::PgPool) {
    for lost in ["dbt:read", "dbt:run:read"] {
        let fx = setup(pool.clone(), 2, true, 0).await;
        fx.pdp.deny.lock().unwrap().push(lost.to_string());
        tick(&fx).await;
        let l = log(&fx).await;
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].0, "error", "{lost}");
        assert_eq!(
            l[0].2.as_deref(),
            Some("owner can no longer read this project"),
            "{lost}"
        );
        assert_eq!(
            *fx.dbt.measured.lock().unwrap(),
            0,
            "nothing was measured ({lost})"
        );
        assert!(
            fx.hooks.lock().unwrap().is_empty(),
            "nothing was sent ({lost})"
        );
        let owner: Uuid = sqlx::query_scalar(
            "SELECT user_id FROM automation.schedule_owners WHERE schedule_id = $1",
        )
        .bind(fx.schedule)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
        assert!(
            fx.pdp
                .calls
                .lock()
                .unwrap()
                .iter()
                .all(|(u, _)| *u == owner),
            "the PDP is asked about the OWNER"
        );
    }
}

/// A resolved message nobody could take is sent again on the next run; one that was taken is not.
struct DownDns;
#[async_trait::async_trait]
impl Resolver for DownDns {
    async fn resolve(&self, _: &str, _: u16) -> Result<Vec<std::net::SocketAddr>, std::io::Error> {
        Err(std::io::Error::other("dns is down"))
    }
}

/// Make the failed "resolved" tries older than the quiet period.
async fn age_runs(fx: &Fx) {
    sqlx::query(
        "UPDATE automation.schedule_runs SET started_at = started_at - interval '2 hours' \
         WHERE schedule_id = $1",
    )
    .bind(fx.schedule)
    .execute(&fx.db.pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_resolved_message_that_could_not_be_sent_is_sent_again_after_the_quiet_period(
    pool: sqlx::PgPool,
) {
    let mut fx = setup(pool, 2, true, 3600).await;
    tick(&fx).await;
    *fx.dbt.open.lock().unwrap() = 0;
    let up = fx.runner.resolver.clone();
    fx.runner.resolver = Arc::new(DownDns);
    tick(&fx).await;
    // The first try failed and says so; the runs right after wait instead of failing again.
    tick(&fx).await;
    tick(&fx).await;
    let l = log(&fx).await;
    assert_eq!(l[0].0, "success");
    assert_eq!(
        l[1..].iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["error", "grace", "grace"],
        "{l:?}"
    );
    assert!(l[1]
        .2
        .as_deref()
        .unwrap()
        .starts_with("resolved not sent: "));
    assert_eq!(fx.hooks.lock().unwrap().len(), 1, "only the alert got out");
    // Still down after the quiet period: one more error, not one per run.
    age_runs(&fx).await;
    tick(&fx).await;
    tick(&fx).await;
    let states: Vec<String> = log(&fx).await.into_iter().map(|r| r.0).collect();
    assert_eq!(
        states,
        ["success", "error", "grace", "grace", "error", "grace"]
    );
    // The webhook is back: after the next quiet period the all-clear arrives, once.
    fx.runner.resolver = up;
    tick(&fx).await;
    assert_eq!(fx.hooks.lock().unwrap().len(), 1, "still waiting");
    age_runs(&fx).await;
    tick(&fx).await;
    tick(&fx).await;
    {
        let hooks = fx.hooks.lock().unwrap();
        assert_eq!(hooks.len(), 2, "the all-clear arrived once");
        assert!(hooks[1].contains("\"state\":\"resolved\""), "{}", hooks[1]);
    }
    let l = log(&fx).await;
    let last: Vec<&str> = l[l.len() - 2..].iter().map(|r| r.0.as_str()).collect();
    assert_eq!(last, ["success", "noop"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn incidents_that_come_back_do_not_wait_for_a_failed_resolved_try(pool: sqlx::PgPool) {
    let mut fx = setup(pool, 2, true, 3600).await;
    tick(&fx).await;
    *fx.dbt.open.lock().unwrap() = 0;
    let up = fx.runner.resolver.clone();
    fx.runner.resolver = Arc::new(DownDns);
    tick(&fx).await; // the all-clear fails, within the quiet period of everything below
                     // The incidents come back (the quiet period keeps the alert itself quiet, but the run sees
                     // them) and go again with the webhook up: this all-clear is a new one and goes out now,
                     // although the failed try is younger than the quiet period.
    fx.runner.resolver = up;
    *fx.dbt.open.lock().unwrap() = 1;
    tick(&fx).await;
    *fx.dbt.open.lock().unwrap() = 0;
    tick(&fx).await;
    let hooks = fx.hooks.lock().unwrap();
    assert_eq!(hooks.len(), 2, "alert, all-clear: {hooks:?}");
    assert!(hooks[1].contains("\"state\":\"resolved\""), "{}", hooks[1]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_deactivated_owner_gets_an_error_and_nothing_is_sent(pool: sqlx::PgPool) {
    // The PDP (a fake that allows everything) still lists their grants.
    let fx = setup(pool, 2, true, 0).await;
    sqlx::query(
        "UPDATE users SET status = 'disabled' WHERE id = \
         (SELECT user_id FROM automation.schedule_owners WHERE schedule_id = $1)",
    )
    .bind(fx.schedule)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    tick(&fx).await;
    let l = log(&fx).await;
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].0, "error");
    assert_eq!(l[0].2.as_deref(), Some("schedule has no owner to run as"));
    assert_eq!(*fx.dbt.measured.lock().unwrap(), 0, "nothing was measured");
    assert!(fx.hooks.lock().unwrap().is_empty(), "nothing was sent");
}

/// The real policy engine: an owner with the two dbt read permissions is served; the same owner
/// once their grant is gone (policy rebuilt) or once deactivated, is not.
#[sqlx::test(migrations = "../../migrations")]
async fn with_the_real_policy_engine_an_owner_who_loses_the_grant_or_the_account_gets_an_error(
    pool: sqlx::PgPool,
) {
    let mut fx = setup(pool, 2, true, 0).await;
    let (owner, ws): (Uuid, Uuid) = sqlx::query_as(
        "SELECT o.user_id, s.workspace_id FROM automation.schedule_owners o \
         JOIN automation.schedules s ON s.id = o.schedule_id WHERE s.id = $1",
    )
    .bind(fx.schedule)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', 'ws_test_dbt_reader', 't')",
    )
    .execute(&fx.db.pool)
    .await
    .unwrap();
    for p in ["dbt:read", "dbt:run:read"] {
        sqlx::query(
            "INSERT INTO role_permissions (role_id, permission) \
             SELECT id, $1 FROM roles WHERE scope = 'workspace' AND name = 'ws_test_dbt_reader'",
        )
        .bind(p)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    }
    let grant = || async {
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
             SELECT 'user', $1, r.id, 'workspace', $2 FROM roles r \
             WHERE r.scope = 'workspace' AND r.name = 'ws_test_dbt_reader'",
        )
        .bind(owner)
        .bind(ws)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    };
    let pdp = |db: Db| async move {
        Arc::new(
            egret_auth::pdp::CedarPdp::build(db, &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        )
    };
    // With the grant: the alert fires. It replaces the membership `setup` gave the owner.
    sqlx::query("DELETE FROM access_grants WHERE principal_id = $1")
        .bind(owner)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    grant().await;
    fx.runner.pdp = pdp(fx.db.clone()).await;
    tick(&fx).await;
    assert_eq!(log(&fx).await[0].0, "success");
    assert_eq!(fx.hooks.lock().unwrap().len(), 1);
    // The grant is taken away: an error, nothing measured or sent this time.
    sqlx::query("DELETE FROM access_grants WHERE principal_id = $1")
        .bind(owner)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    fx.runner.pdp = pdp(fx.db.clone()).await;
    let measured = *fx.dbt.measured.lock().unwrap();
    tick(&fx).await;
    let l = log(&fx).await;
    assert_eq!(l[1].0, "error", "{l:?}");
    assert_eq!(*fx.dbt.measured.lock().unwrap(), measured);
    assert_eq!(fx.hooks.lock().unwrap().len(), 1);
    // Granted again, but the account is deactivated: still an error.
    grant().await;
    fx.runner.pdp = pdp(fx.db.clone()).await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(owner)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    tick(&fx).await;
    let l = log(&fx).await;
    assert_eq!(l[2].0, "error", "{l:?}");
    assert_eq!(*fx.dbt.measured.lock().unwrap(), measured);
    assert_eq!(fx.hooks.lock().unwrap().len(), 1);
}

#[test]
fn database_url_is_exported_rather_than_read_from_dotenv() {
    egret_test_db::assert_database_url_is_exported();
}
