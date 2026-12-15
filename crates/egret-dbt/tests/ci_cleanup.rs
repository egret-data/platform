//! CI schema cleanup: the Trino statement against a fake HTTP server, and the cleaner's rules
//! (merge/close, idle past `stale_days`, retry with backoff, guard release only after the drop,
//! never while a run builds). Every effect is counted in the database.

mod common;
use axum::http::StatusCode;
use axum::{
    extract::State,
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use common::{engine, Fixture, User};
use egret_dbt::{CiCleaner, CiSchemaGuard, CiSchemaRequest, Dropped, EngineSql, TrinoEngineSql};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Default)]
struct Seen {
    sql: Vec<String>,
    users: Vec<String>,
    auth: Vec<String>,
}

type Shared = Arc<(Mutex<Seen>, std::sync::atomic::AtomicBool)>;

async fn fake_trino() -> (u16, Shared) {
    let st: Shared = Default::default();
    async fn stmt(State(st): State<Shared>, h: HeaderMap, body: String) -> Json<Value> {
        let mut g = st.0.lock().unwrap();
        g.sql.push(body);
        g.users.push(h["x-trino-user"].to_str().unwrap().into());
        g.auth.push(h["authorization"].to_str().unwrap().into());
        let host = h["host"].to_str().unwrap().to_string();
        Json(json!({"nextUri": format!("http://{host}/v1/statement/q/1")}))
    }
    async fn next(State(st): State<Shared>) -> Json<Value> {
        if st.1.load(std::sync::atomic::Ordering::SeqCst) {
            Json(json!({"error": {"message": "Schema is not empty\nstack"}}))
        } else {
            Json(json!({"stats": {"state": "FINISHED"}}))
        }
    }
    let app = Router::new()
        .route("/v1/statement", post(stmt))
        .route("/v1/statement/q/1", get(next))
        .with_state(st.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (port, st)
}

struct Guard {
    released: Mutex<Vec<String>>,
    dropped_before: Arc<Mutex<Vec<String>>>,
    fail: bool,
}

#[async_trait::async_trait]
impl CiSchemaGuard for Guard {
    async fn protect(&self, _: &CiSchemaRequest) -> Result<(), String> {
        Ok(())
    }
    async fn release(&self, req: &CiSchemaRequest) -> Result<bool, String> {
        if self.fail {
            return Err("ranger is down".into());
        }
        self.dropped_before
            .lock()
            .unwrap()
            .push(format!("release:{}", req.schema));
        self.released.lock().unwrap().push(req.schema.clone());
        Ok(true)
    }
}

/// An engine that records the order of calls and fails on demand.
struct Sql {
    log: Arc<Mutex<Vec<String>>>,
    fail: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl EngineSql for Sql {
    async fn select(
        &self,
        _: Uuid,
        _: Uuid,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: usize,
    ) -> Result<egret_dbt::Selected, String> {
        Err("not used".into())
    }
    async fn drop_schema(
        &self,
        _: Uuid,
        _: Uuid,
        c: &str,
        s: &str,
        who: &str,
    ) -> Result<(), String> {
        // Like the real executors: a schema egret did not name is never dropped.
        if !egret_dbt::is_ci_schema_name(s) {
            return Err("refusing to drop a schema egret did not name".into());
        }
        self.log
            .lock()
            .unwrap()
            .push(format!("drop:{c}.{s} as {who}"));
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            Err("engine down".into())
        } else {
            Ok(())
        }
    }
}

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let name = Uuid::new_v4().simple().to_string();
    let repo = format!("acme/{name}");
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "P", "repo_url": format!("https://git.example.test/{repo}.git"),
                "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let tok = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "gh",
            None,
            "kubernetes.io/basic-auth",
            &[("username", "bot"), ("password", "good-token")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap();
    let (s, b) = fx
        .send_json(
            "PUT",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            true,
            &json!({"kind": "github", "token_secret_id": tok}).to_string(),
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    Ctx { fx, pid, repo }
}

impl Ctx {
    async fn open(&self, who: &User, branch: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": format!("t {branch}")}).to_string(),
            )
            .await
    }
    #[allow(dead_code)]
    async fn n(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(Uuid::parse_str(&self.pid).unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
}

impl Ctx {
    async fn env(&self, admin: &User) -> String {
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.pid),
                Some(admin),
                true,
                &json!({"name": "ci", "deployment_type": "staging",
                        "target_catalog": "analytics", "target_schema": "ci_base"})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().to_string()
    }
    async fn configure(&self, admin: &User) {
        let env = self.env(admin).await;
        let (s, b) = self
            .fx
            .send_json(
                "PUT",
                &format!("/projects/{}/ci-settings", self.pid),
                Some(admin),
                true,
                &json!({"environment_id": env, "defer_environment_id": null,
                        "no_baseline": "skip", "vars": {}, "max_concurrent": 2, "stale_days": 14})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    #[allow(dead_code)]
    fn runs(&self, n: i64) -> String {
        format!("/projects/{}/change-requests/{n}/ci-runs", self.pid)
    }
}

struct Rig {
    c: Ctx,
    cleaner: CiCleaner,
    log: Arc<Mutex<Vec<String>>>,
    sql: Arc<Sql>,
    guard: Arc<Guard>,
    cr: Uuid,
    pid: Uuid,
}

async fn rig(guard_fails: bool) -> Rig {
    let c = setup().await;
    let admin = c.fx.member("ws_admin").await;
    let (s, _) = c.open(&admin, "feat-clean").await;
    assert_eq!(s, StatusCode::CREATED);
    c.configure(&admin).await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    let schema = format!("ci_{}_1", &pid.simple().to_string()[..8]);
    let cr: Uuid = sqlx::query_scalar(
        "UPDATE dbt.change_requests SET schema_name = $2, schema_state = 'active' \
          WHERE project_id = $1 RETURNING id",
    )
    .bind(pid)
    .bind(&schema)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    // The auto-queued run is not what this test is about.
    sqlx::query("DELETE FROM dbt.ci_runs WHERE project_id = $1")
        .bind(pid)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let log: Arc<Mutex<Vec<String>>> = Default::default();
    let sql = Arc::new(Sql {
        log: log.clone(),
        fail: Default::default(),
    });
    let guard = Arc::new(Guard {
        released: Default::default(),
        dropped_before: log.clone(),
        fail: guard_fails,
    });
    let cleaner = CiCleaner::new(
        c.fx.db.clone(),
        sql.clone(),
        guard.clone(),
        c.fx.state.audit.clone(),
        14,
    );
    Rig {
        c,
        cleaner,
        log,
        sql,
        guard,
        cr,
        pid,
    }
}

impl Rig {
    async fn state(&self) -> (String, i32, bool) {
        sqlx::query_as(
            "SELECT schema_state, drop_attempts, ci_stale FROM dbt.change_requests WHERE id = $1",
        )
        .bind(self.cr)
        .fetch_one(&self.c.fx.db.pool)
        .await
        .unwrap()
    }
    async fn exec(&self, q: &str) {
        sqlx::query(sqlx::AssertSqlSafe(q.to_string()))
            .bind(self.cr)
            .execute(&self.c.fx.db.pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn trino_drop_sends_one_statement_as_the_run_as_account_and_reports_an_engine_error() {
    let r = rig(false).await;
    let (port, seen) = fake_trino().await;
    sqlx::query(
        "UPDATE query.databases SET host = '127.0.0.1', port = $2, options = '{\"http_scheme\":\"http\"}'::jsonb \
          WHERE id = (SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
    )
    .bind(r.pid)
    .bind(port as i32)
    .execute(&r.c.fx.db.pool)
    .await
    .unwrap();
    let (db, run_as): (Uuid, String) = sqlx::query_as(
        "SELECT p.engine_database_id, e.run_as_principal FROM dbt.projects p \
           JOIN dbt.environments e ON e.project_id = p.id WHERE p.id = $1 LIMIT 1",
    )
    .bind(r.pid)
    .fetch_one(&r.c.fx.db.pool)
    .await
    .unwrap();
    let t = TrinoEngineSql::new(
        egret_dbt::EngineDirectory::new(r.c.fx.db.clone()),
        Arc::new(common::FakeTokens),
    );
    let schema = format!("ci_{}_1", &r.pid.simple().to_string()[..8]);
    t.drop_schema(r.c.fx.ws.0, db, "analytics", &schema, &run_as)
        .await
        .unwrap();
    {
        let g = seen.0.lock().unwrap();
        assert_eq!(
            g.sql,
            vec![format!(
                "DROP SCHEMA IF EXISTS \"analytics\".\"{schema}\" CASCADE"
            )]
        );
        assert_eq!(g.users, vec![run_as.clone()]);
        assert!(
            g.auth[0].starts_with("Bearer TEST-SERVICE-JWT"),
            "{:?}",
            g.auth
        );
    }
    // The engine says no: one line, no trace.
    seen.1.store(true, std::sync::atomic::Ordering::SeqCst);
    let e = t
        .drop_schema(r.c.fx.ws.0, db, "analytics", &schema, &run_as)
        .await
        .unwrap_err();
    assert_eq!(e, "Schema is not empty");
    // A name egret did not make is refused before anything is sent.
    let before = seen.0.lock().unwrap().sql.len();
    assert!(t
        .drop_schema(r.c.fx.ws.0, db, "analytics", "prod", &run_as)
        .await
        .is_err());
    assert!(t
        .drop_schema(r.c.fx.ws.0, db, "a\".\"b", &schema, &run_as)
        .await
        .is_err());
    assert_eq!(seen.0.lock().unwrap().sql.len(), before);
}

/// The engine's scheme is the database's own `options.http_scheme`: a preview read follows it,
/// and a database that says nothing is spoken to over https (a service token travels on it).
#[tokio::test]
async fn a_preview_read_follows_the_databases_http_scheme_and_defaults_to_https() {
    let r = rig(false).await;
    let (port, seen) = fake_trino().await;
    let set = |options: &'static str| {
        let pool = r.c.fx.db.pool.clone();
        let pid = r.pid;
        async move {
            sqlx::query(
                "UPDATE query.databases SET host = '127.0.0.1', port = $2, options = $3::jsonb \
                  WHERE id = (SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
            )
            .bind(pid)
            .bind(port as i32)
            .bind(options)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let (db, run_as): (Uuid, String) = sqlx::query_as(
        "SELECT p.engine_database_id, e.run_as_principal FROM dbt.projects p \
           JOIN dbt.environments e ON e.project_id = p.id WHERE p.id = $1 LIMIT 1",
    )
    .bind(r.pid)
    .fetch_one(&r.c.fx.db.pool)
    .await
    .unwrap();
    let t = TrinoEngineSql::new(
        egret_dbt::EngineDirectory::new(r.c.fx.db.clone()),
        Arc::new(common::FakeTokens),
    );
    let schema = format!("ci_{}_1", &r.pid.simple().to_string()[..8]);
    let sql = format!("SELECT * FROM \"analytics\".\"{schema}\".\"orders\" LIMIT 3");
    let sql = sql.as_str();

    set("{}").await;
    let e = t
        .select(r.c.fx.ws.0, db, "analytics", &schema, &run_as, sql, 2)
        .await
        .unwrap_err();
    assert!(e.contains("unreachable"), "{e}");
    assert!(seen.0.lock().unwrap().sql.is_empty());

    set("{\"http_scheme\":\"http\"}").await;
    t.select(r.c.fx.ws.0, db, "analytics", &schema, &run_as, sql, 2)
        .await
        .unwrap();
    assert_eq!(seen.0.lock().unwrap().sql, vec![sql.to_string()]);
}

/// The StarRocks statement gate is StarRocks-only: the Trino executor still sends the SQL it is
/// given unchanged (a column named like a denied word is valid Trino).
#[tokio::test]
async fn trino_select_sends_a_statement_the_starrocks_gate_would_refuse() {
    let r = rig(false).await;
    let (port, seen) = fake_trino().await;
    sqlx::query(
        "UPDATE query.databases SET host = '127.0.0.1', port = $2, options = '{\"http_scheme\":\"http\"}'::jsonb \
          WHERE id = (SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
    )
    .bind(r.pid)
    .bind(port as i32)
    .execute(&r.c.fx.db.pool)
    .await
    .unwrap();
    let (db, run_as): (Uuid, String) = sqlx::query_as(
        "SELECT p.engine_database_id, e.run_as_principal FROM dbt.projects p \
           JOIN dbt.environments e ON e.project_id = p.id WHERE p.id = $1 LIMIT 1",
    )
    .bind(r.pid)
    .fetch_one(&r.c.fx.db.pool)
    .await
    .unwrap();
    let t = TrinoEngineSql::new(
        egret_dbt::EngineDirectory::new(r.c.fx.db.clone()),
        Arc::new(common::FakeTokens),
    );
    let schema = format!("ci_{}_1", &r.pid.simple().to_string()[..8]);
    let sql = format!(
        "SELECT * FROM \"analytics\".\"{schema}\".\"orders\" WHERE \"drop\" = 'files' LIMIT 3"
    );
    t.select(r.c.fx.ws.0, db, "analytics", &schema, &run_as, &sql, 2)
        .await
        .unwrap();
    assert_eq!(seen.0.lock().unwrap().sql, vec![sql]);
}

#[tokio::test]
async fn a_merged_change_request_loses_its_schema_then_its_grants_in_that_order() {
    let r = rig(false).await;
    // Nothing happens while the change request is open and fresh.
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 0);
    assert!(r.log.lock().unwrap().is_empty());
    r.exec("UPDATE dbt.change_requests SET status = 'merged' WHERE id = $1")
        .await;
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 1);
    let log = r.log.lock().unwrap().clone();
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log[0].starts_with("drop:analytics.ci_"), "{log:?}");
    assert!(
        log[1].starts_with("release:ci_"),
        "the release follows the drop: {log:?}"
    );
    assert_eq!(r.state().await, ("dropped".into(), 0, false));
    // A second pass has nothing to do.
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 0);
}

#[tokio::test]
async fn an_idle_open_change_request_is_dropped_and_marked_stale_but_a_fresh_one_is_not() {
    let r = rig(false).await;
    r.exec("UPDATE dbt.change_requests SET updated_at = now() - interval '5 days' WHERE id = $1")
        .await;
    assert_eq!(
        r.cleaner.sweep(Some(r.pid)).await.unwrap(),
        0,
        "5 idle days is under the 14 of the default"
    );
    r.exec("UPDATE dbt.change_requests SET updated_at = now() - interval '15 days' WHERE id = $1")
        .await;
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 1);
    assert_eq!(r.state().await, ("dropped".into(), 0, true));
}

#[tokio::test]
async fn a_failed_drop_is_retried_with_backoff_and_keeps_the_grants_until_it_works() {
    let r = rig(false).await;
    r.exec("UPDATE dbt.change_requests SET status = 'closed' WHERE id = $1")
        .await;
    r.sql.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 0);
    let (st, attempts, _) = r.state().await;
    assert_eq!((st.as_str(), attempts), ("drop_failed", 1));
    assert!(
        r.guard.released.lock().unwrap().is_empty(),
        "grants stay while the schema exists"
    );
    // Not due yet: the next pass leaves it alone.
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 0);
    assert_eq!(r.log.lock().unwrap().len(), 1);
    // Due and the engine is back.
    r.sql.fail.store(false, std::sync::atomic::Ordering::SeqCst);
    r.exec("UPDATE dbt.change_requests SET drop_next_at = now() WHERE id = $1")
        .await;
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 1);
    assert_eq!(r.state().await, ("dropped".into(), 0, false));
    assert_eq!(r.guard.released.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_release_that_fails_after_the_drop_is_retried_and_a_running_build_blocks_the_drop() {
    let r = rig(true).await;
    r.exec("UPDATE dbt.change_requests SET status = 'closed' WHERE id = $1")
        .await;
    assert_eq!(
        r.cleaner.drop_for_cr(r.cr, false).await.unwrap(),
        Dropped::Failed
    );
    assert_eq!(r.state().await.0, "drop_failed");
    // A CI run is building in the schema: it is asked to stop and nothing is dropped now.
    r.exec(
        "INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, schema_name, status) \
         SELECT project_id, id, head_sha, 'manual', schema_name, 'running' FROM dbt.change_requests WHERE id = $1",
    )
    .await;
    let drops_before = r.log.lock().unwrap().len();
    assert_eq!(
        r.cleaner.drop_for_cr(r.cr, false).await.unwrap(),
        Dropped::Busy
    );
    assert_eq!(r.log.lock().unwrap().len(), drops_before);
    let cancel: bool =
        sqlx::query_scalar("SELECT cancel_requested FROM dbt.ci_runs WHERE cr_id = $1")
            .bind(r.cr)
            .fetch_one(&r.c.fx.db.pool)
            .await
            .unwrap();
    assert!(cancel);
    let _ = (&r.c.repo, Value::Null);
}

async fn set_engine(r: &Rig, kind: &str) {
    sqlx::query(
        "UPDATE query.databases SET engine = $2 \
          WHERE id = (SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
    )
    .bind(r.pid)
    .bind(kind)
    .execute(&r.c.fx.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn only_a_trino_connection_is_runnable_and_a_missing_one_is_not_found() {
    let fx = Fixture::new().await;
    let ws = fx.ws.0;
    let pool = &fx.db.pool;
    let trino = engine(&fx, ws, "trino", None, 1).await;
    let starrocks = engine(&fx, ws, "starrocks", None, 1).await;
    assert_eq!(
        egret_dbt::require_runnable_engine(pool, ws, trino).await,
        Ok(())
    );
    assert_eq!(
        egret_dbt::require_runnable_engine(pool, ws, starrocks).await,
        Err("SQL is not available for StarRocks projects yet".to_string())
    );
    // `query.databases.engine` only allows trino and starrocks (CHECK), so another kind is the
    // pure gate, no row.
    assert_eq!(
        egret_dbt::engine_gate(Some("postgres")),
        Err("SQL is not available for the engine of this project")
    );
    assert_eq!(egret_dbt::engine_gate(Some("trino")), Ok(()));
    assert_eq!(
        egret_dbt::engine_gate(None),
        Err("the engine of this project was not found")
    );
    assert_eq!(
        egret_dbt::require_runnable_engine(pool, ws, Uuid::new_v4()).await,
        Err("the engine of this project was not found".to_string())
    );
    // A connection of another workspace is not found here either.
    assert_eq!(
        egret_dbt::require_runnable_engine(pool, Uuid::new_v4(), trino).await,
        Err("the engine of this project was not found".to_string())
    );
}

#[tokio::test]
async fn a_starrocks_project_is_dropped_through_the_executor_it_is_given() {
    // The early engine check accepts StarRocks (the adaptive executor has an adapter for it);
    // what keeps Trino SQL off a StarRocks connection is `TrinoEngineSql`'s own gate, below.
    let r = rig(false).await;
    set_engine(&r, "starrocks").await;
    r.exec("UPDATE dbt.change_requests SET status = 'closed' WHERE id = $1")
        .await;
    assert_eq!(r.cleaner.sweep(Some(r.pid)).await.unwrap(), 1);
    let log = r.log.lock().unwrap().clone();
    assert!(log[0].starts_with("drop:analytics.ci_"), "{log:?}");
    assert_eq!(r.state().await, ("dropped".into(), 0, false));
}

#[tokio::test]
async fn a_schema_that_is_not_the_ci_one_is_neither_dropped_nor_released() {
    // The change request points at a schema egret did not create (a published one). The executor
    // refuses it, so nothing is dropped, and since the drop did not happen the guard must not
    // release the grants of that schema either.
    for engine_kind in ["trino", "starrocks"] {
        for schema in [
            "prod_marts",
            "analytics",
            "ci_*",
            "ci_abcdef12_0",
            "orders__r2",
        ] {
            let r = rig(false).await;
            set_engine(&r, engine_kind).await;
            sqlx::query(
                "UPDATE dbt.change_requests SET schema_name = $2, status = 'closed' WHERE id = $1",
            )
            .bind(r.cr)
            .bind(schema)
            .execute(&r.c.fx.db.pool)
            .await
            .unwrap();
            assert_eq!(
                r.cleaner.sweep(Some(r.pid)).await.unwrap(),
                0,
                "{engine_kind} {schema}"
            );
            let (st, attempts, _) = r.state().await;
            assert_eq!(
                (st.as_str(), attempts),
                ("drop_failed", 1),
                "{engine_kind} {schema}"
            );
            let log = r.log.lock().unwrap().clone();
            assert!(log.is_empty(), "{engine_kind} {schema}: {log:?}");
            assert!(
                r.guard.released.lock().unwrap().is_empty(),
                "{engine_kind} {schema}: grants were released"
            );
        }
    }
}

#[tokio::test]
async fn trino_engine_sql_sends_nothing_to_a_starrocks_connection_on_any_path() {
    use egret_dbt::{WapSql, WapTarget};
    let fx = Fixture::new().await;
    let ws = fx.ws.0;
    let (port, seen) = fake_trino().await;
    let db = engine(&fx, ws, "starrocks", None, port as i32).await;
    sqlx::query(
        "UPDATE query.databases SET options = '{\"http_scheme\":\"http\"}'::jsonb WHERE id = $1",
    )
    .bind(db)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let t = TrinoEngineSql::new(
        egret_dbt::EngineDirectory::new(fx.db.clone()),
        Arc::new(common::FakeTokens),
    );
    let target = WapTarget {
        workspace: ws,
        database: db,
        catalog: "analytics".into(),
        run_as: "svc_dbt_x".into(),
    };
    let want = "SQL is not available for StarRocks projects yet";
    assert_eq!(t.execute(&target, "SELECT 1").await.unwrap_err(), want);
    assert_eq!(t.tables_in(&target, "s").await.unwrap_err(), want);
    assert_eq!(
        t.drop_wap_schema(&target, "wap_ab__r1").await.unwrap_err(),
        want
    );
    assert_eq!(
        t.drop_schema(ws, db, "analytics", "ci_0123abcd_1", "svc_dbt_x")
            .await
            .unwrap_err(),
        want
    );
    assert_eq!(
        t.select(
            ws,
            db,
            "analytics",
            "ci_0123abcd_1",
            "svc_dbt_x",
            "SELECT 1",
            1
        )
        .await
        .unwrap_err(),
        want
    );
    assert!(
        seen.0.lock().unwrap().sql.is_empty(),
        "no statement was sent"
    );
}
