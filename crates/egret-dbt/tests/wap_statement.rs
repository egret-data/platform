//! A long statement egret sends for WAP (the copy of a history table): it gets the limit it is
//! given, and the engine is told to cancel it when the limit runs out or nobody waits any more.

mod common;
use axum::extract::State;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use common::{engine, FakeTokens, Fixture};
use egret_dbt::{AdaptiveEngineSql, EngineDirectory, TrinoEngineSql, WapSql, WapTarget};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct Trino {
    base: Arc<Mutex<String>>,
    /// Polls left before the statement finishes; `None` never finishes.
    polls_left: Arc<Mutex<Option<u32>>>,
    /// GET `/next` requests that reached the engine.
    polls: Arc<AtomicU32>,
    cancelled: Arc<Mutex<u32>>,
    tokens: Arc<Mutex<Vec<String>>>,
    statements: Arc<Mutex<Vec<String>>>,
    engines: Arc<Mutex<Option<EngineDirectory>>>,
}

/// Polls `ok` until it holds, up to a limit generous enough for a busy machine.
async fn wait_for(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + limit;
    while !ok() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn running(t: &Trino) -> Json<Value> {
    let base = t.base.lock().unwrap().clone();
    Json(json!({"nextUri": format!("{base}/next")}))
}

async fn start(
    State(t): State<Trino>,
    headers: axum::http::HeaderMap,
    body: String,
) -> Json<Value> {
    t.statements.lock().unwrap().push(body);
    let auth = headers.get("authorization").unwrap().to_str().unwrap();
    t.tokens.lock().unwrap().push(auth.to_string());
    running(&t)
}

async fn next(State(t): State<Trino>) -> Json<Value> {
    t.polls.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut left = t.polls_left.lock().unwrap();
    match left.as_mut() {
        Some(0) => Json(json!({})),
        Some(n) => {
            *n -= 1;
            running(&t)
        }
        None => running(&t),
    }
}

async fn cancel(State(t): State<Trino>) {
    *t.cancelled.lock().unwrap() += 1;
}

async fn setup(polls_left: Option<u32>) -> (Trino, TrinoEngineSql, WapTarget) {
    let fake = Trino {
        polls_left: Arc::new(Mutex::new(polls_left)),
        ..Trino::default()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    *fake.base.lock().unwrap() = format!("http://127.0.0.1:{port}");
    let app = Router::new()
        .route("/v1/statement", post(start))
        .route("/next", get(next))
        .route("/next", delete(cancel))
        .with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let fx = Fixture::new().await;
    let database = engine(&fx, fx.ws.0, "trino", None, i32::from(port)).await;
    sqlx::query("UPDATE query.databases SET options = '{\"http_scheme\":\"http\"}' WHERE id = $1")
        .bind(database)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let engines = EngineDirectory::new(fx.db.clone());
    *fake.engines.lock().unwrap() = Some(engines.clone());
    let sql = TrinoEngineSql::new(engines, Arc::new(FakeTokens));
    let target = WapTarget {
        workspace: fx.ws.0,
        database,
        catalog: "analytics".into(),
        run_as: "svc_dbt_x".into(),
    };
    (fake, sql, target)
}

#[tokio::test]
async fn a_statement_longer_than_its_limit_is_cancelled_on_the_engine() {
    let (fake, sql, t) = setup(None).await;
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        sql.execute_within(
            &t,
            "INSERT INTO a SELECT * FROM b",
            Duration::from_millis(200),
        ),
    )
    .await
    .expect("the statement was not stopped at its limit");
    assert!(out.unwrap_err().contains("in time"));
    assert_eq!(*fake.cancelled.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_statement_nobody_waits_for_is_cancelled_on_the_engine() {
    let (fake, sql, t) = setup(None).await;
    // Start the statement and wait until it has really started (the engine took the
    // statement and the worker is polling it), then stop waiting for it, as a dropped
    // future does when its caller goes away.
    let mut run = Box::pin(sql.execute_within(
        &t,
        "INSERT INTO a SELECT * FROM b",
        Duration::from_secs(3600),
    ));
    tokio::select! {
        out = &mut run => panic!("the statement ended by itself: {out:?}"),
        () = wait_for("the statement to start and be polled", Duration::from_secs(30), || {
            !fake.tokens.lock().unwrap().is_empty() && fake.polls.load(Ordering::SeqCst) >= 1
        }) => {}
    }
    drop(run);
    // The cancel travels to the engine on its own task; wait for it rather than sleeping
    // a fixed time, so a busy machine cannot make this test wrong.
    wait_for(
        "the engine to cancel the statement",
        Duration::from_secs(30),
        || *fake.cancelled.lock().unwrap() == 1,
    )
    .await;
    assert_eq!(*fake.cancelled.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_slow_statement_within_its_limit_finishes_with_a_token_that_outlasts_it() {
    let (fake, sql, t) = setup(Some(10)).await;
    sql.execute_within(
        &t,
        "INSERT INTO a SELECT * FROM b",
        Duration::from_secs(21_600),
    )
    .await
    .unwrap();
    assert_eq!(*fake.cancelled.lock().unwrap(), 0);
    assert_eq!(
        *fake.tokens.lock().unwrap(),
        ["Bearer TEST-SERVICE-JWT-ttl21660"]
    );
}

/// Production lists through `AdaptiveEngineSql`: the tables to adopt must be base tables only,
/// and a materialized view (which Trino lists as one) must not be among them.
#[tokio::test]
async fn the_adoption_lists_neither_views_nor_materialized_views() {
    let (fake, _, t) = setup(Some(0)).await;
    let engines = fake.engines.lock().unwrap().clone().unwrap();
    let sql = AdaptiveEngineSql::new(engines, Arc::new(FakeTokens));
    sql.base_tables_in(&t, "mart").await.unwrap();
    let sent = fake.statements.lock().unwrap().join("\n");
    assert!(sent.contains("table_type = 'BASE TABLE'"), "{sent}");
    assert!(
        sent.contains("system.metadata.materialized_views"),
        "{sent}"
    );
}
