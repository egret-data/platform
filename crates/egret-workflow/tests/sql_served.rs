//! Package #4 Task C5 (spec D10): `egret.sql` is served on every deployment.
//!
//! Publish resolves its `database:` through the real `RefKind::Database`
//! resolver (`WorkflowRefs` over `egret_query::DatabaseRepo`, the repo
//! egret-bin hands it), and a run goes through the API start and the real
//! worker over the registry `runtime::handlers_for` builds for
//! `container_runner = none`, against a stub `QueryExecPort`. The real port
//! against a real engine is `tests/sql_starrocks_live.rs`'s.
//!
//! Its own binary, because it installs the `none` set. DB-gated; self-skips
//! ONLY when `EGRET_ALLOW_DB_SKIP` is set.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use egret_core::UserId;
use egret_metastore::Db;
use egret_query_api::{ColumnMeta, Limits, Param, QueryExecPort, TabularResult};
use egret_workflow::runners::secrets::{SecretError, SecretSource};
use serde_json::json;
use uuid::Uuid;

/// Ticks are global over the database, so the tests that tick take turns.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn served_none() -> &'static egret_workflow::runtime::Served {
    common::install_served_none()
}

struct NoSecrets;

#[async_trait::async_trait]
impl SecretSource for NoSecrets {
    async fn get(&self, _: Uuid, name: &str) -> Result<BTreeMap<String, String>, SecretError> {
        Err(SecretError::NotFound { name: name.into() })
    }
}

/// What the stub port was asked: `(ws, database, principal, sql, params)`.
type Call = (Uuid, Uuid, UserId, String, Vec<Param>);

/// A `QueryExecPort` that records each call and answers one row, `n = 42`.
#[derive(Default)]
struct Stub {
    calls: Mutex<Vec<Call>>,
    /// What it answers instead of the row.
    fails: Option<Fails>,
}

type Fails = fn() -> egret_core::Error;

#[async_trait::async_trait]
impl QueryExecPort for Stub {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: UserId,
        _sql: &str,
    ) -> egret_core::Result<Vec<ColumnMeta>> {
        unreachable!("egret.sql never describes")
    }
    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: UserId,
        _sql: &str,
        _limits: Limits,
    ) -> egret_core::Result<TabularResult> {
        unreachable!("egret.sql always goes through `execute_as_with_params`")
    }
    async fn execute_as_with_params(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        params: &[Param],
        _limits: Limits,
    ) -> egret_core::Result<TabularResult> {
        self.calls.lock().unwrap().push((
            ws,
            database_id,
            principal,
            sql.to_string(),
            params.to_vec(),
        ));
        if let Some(fails) = self.fails {
            return Err(fails());
        }
        Ok(TabularResult {
            columns: vec![ColumnMeta {
                name: "n".into(),
                ty: "bigint".into(),
            }],
            rows: vec![vec![json!(42)]],
            row_count: 1,
            bytes_scanned: None,
            truncated: false,
        })
    }
}

/// A `query.databases` row owned by `ws`. Never connected to: the run test's
/// port is the stub.
async fn register_database(db: &Db, ws: Uuid, by: UserId) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port, options, delegated, created_by) \
         VALUES ($1, $2, 'starrocks', '127.0.0.1', 1, '{}'::jsonb, false, $3) RETURNING id",
    )
    .bind(ws)
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(by.0)
    .fetch_one(&db.pool)
    .await
    .expect("insert database")
}

fn fresh_ns() -> String {
    format!("ns{}", Uuid::new_v4().simple())
}

/// The `none` set serves `egret.sql`, and so does the registry
/// `handlers_for` builds for it -- the drift test's premise, measured here
/// on the integration side.
#[tokio::test]
async fn the_none_deployment_serves_egret_sql() {
    let s = served_none();
    assert!(s.serves("egret.sql"));
    assert!(!s.serves("egret.report.send"), "control: a deferred row");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    let (h, runner) = egret_workflow::runtime::handlers_for(
        &egret_config::Config::default().workflow,
        pool,
        Arc::new(NoSecrets),
        Arc::new(Stub::default()),
    )
    .await
    .expect("the shipping registry builds");
    assert!(runner.is_none());
    assert_eq!(&egret_workflow::runtime::Served::from_handlers(&h), s);
}

/// A statement the engine will not run ends the task: `retry:` runs, then `errors:`, then the
/// flow that listens for the failure. So for an owner the connection cannot switch to, which
/// stayed `RUNNING` without a word (QA on #1365), and, as before, for an engine that is down.
/// Only egret's own outage leaves the run where it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_statement_the_engine_will_not_run_ends_the_flow_and_egrets_outage_does_not() {
    use egret_query_api::{
        ExecFailure, ExecFailureKind, IDENTITY_REFUSED, SIGN_IN_REFUSED, TOKEN_NOT_ISSUED,
    };
    served_none();
    let _serial = SERIAL.lock().await;
    let Some(db) = common::db().await else { return };
    let cases: [(Fails, Option<&str>); 5] = [
        (
            || ExecFailure::new(ExecFailureKind::IdentityRefused, "engine words").into_error(),
            Some(IDENTITY_REFUSED),
        ),
        (
            || ExecFailure::new(ExecFailureKind::SignInRefused, "engine words").into_error(),
            Some(SIGN_IN_REFUSED),
        ),
        (
            || ExecFailure::new(ExecFailureKind::TokenNotIssued, "engine words").into_error(),
            Some(TOKEN_NOT_ISSUED),
        ),
        (
            || {
                ExecFailure::new(ExecFailureKind::EngineUnavailable, "sr.internal:9030")
                    .into_error()
            },
            Some("the engine could not be reached"),
        ),
        (
            || egret_core::Error::Internal(anyhow::anyhow!("the metastore is down")),
            None,
        ),
    ];
    for (fails, sentence) in cases {
        let (ws, user) = common::seed_workspace(&db).await;
        common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
        let database = register_database(&db, ws, user).await;
        let ns = fresh_ns();
        let source = format!(
            "id: q\nnamespace: {ns}\ntasks:\n  - id: q\n    type: egret.sql\n    \
             database: \"{database}\"\n    sql: \"SELECT 1\"\n    retry:\n      type: constant\n      \
             maxAttempts: 2\n      interval: PT1S\n\
             errors:\n  - id: tell\n    type: io.kestra.plugin.core.log.Log\n    message: failed\n"
        );
        let listener = format!(
            "id: alert\nnamespace: {ns}\ntriggers:\n  - id: on_failure\n    \
             type: io.kestra.plugin.core.trigger.Flow\n    states: [FAILED]\n    \
             when: \"{{{{ flow.id == 'q' }}}}\"\n\
             tasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: alert\n"
        );
        let flow = common::seed_flow(&db, ws, user, &source, "draft").await;
        let listener = common::seed_flow(&db, ws, user, &listener, "draft").await;
        sqlx::query(
            "INSERT INTO workflow.flow_versions (flow_id, version, snapshot, created_by) \
             VALUES ($1, 1, jsonb_build_object('source', $2::text), $3)",
        )
        .bind(flow)
        .bind(&source)
        .bind(user.0)
        .execute(&db.pool)
        .await
        .unwrap();
        let ex =
            egret_workflow::worker::start_execution(&db.pool, ws, Some(flow), &source, json!({}))
                .await
                .unwrap();

        let stub = Arc::new(Stub {
            fails: Some(fails),
            ..Stub::default()
        });
        let mut reg = egret_workflow::worker::Handlers::with_core_tasks(None);
        reg.add(Arc::new(egret_workflow::worker::handlers::sql::Sql::new(
            stub.clone(),
        )));
        let wait = std::time::Duration::from_secs(if sentence.is_some() { 20 } else { 3 });
        let deadline = std::time::Instant::now() + wait;
        let mut worker_failures = 0;
        let state = loop {
            let ticked = egret_workflow::worker::tick(&db.pool, 8, &reg).await;
            worker_failures += i32::from(ticked.is_err());
            let state: String =
                sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
                    .bind(ex)
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
            if state == "FAILED" || std::time::Instant::now() > deadline {
                break state;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        };
        egret_workflow::flow_trigger::process_events(&db.pool)
            .await
            .unwrap();
        let runs: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT task_id, state, message FROM workflow.task_runs \
              WHERE execution_id = $1 ORDER BY task_id",
        )
        .bind(ex)
        .fetch_all(&db.pool)
        .await
        .unwrap();
        let heard: i64 =
            sqlx::query_scalar("SELECT count(*) FROM workflow.executions WHERE flow_id = $1")
                .bind(listener)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        let asked = stub.calls.lock().unwrap().len();
        match sentence {
            Some(sentence) => {
                assert_eq!(state, "FAILED", "{sentence}: {runs:?}");
                assert_eq!(asked, 2, "{sentence}: `retry:` ran");
                let message = format!("egret.sql: {sentence}");
                assert_eq!(runs[0], ("q".into(), "FAILED".into(), Some(message)));
                assert_eq!(runs[1].1, "SUCCESS", "{sentence}: `errors:` ran");
                // Once for each attempt: the execution is `FAILED` before it is `RETRYING`.
                assert_eq!(heard, 2, "{sentence}: the failure listener started");
                assert_eq!(worker_failures, 0, "{sentence}");
            }
            None => {
                assert_eq!(state, "RUNNING", "{runs:?}");
                assert_eq!((asked, worker_failures, heard), (1, 1, 0));
                assert_eq!(runs[0].2, None);
            }
        }
    }
}
