//! S4 B7: the production `QueryExecPort::execute_stream_as` reads Trino page by page
//! through the real `EngineState` (workspace scope, principal, connector, error table),
//! against a fake coordinator at the HTTP level: one batch per page, the row cap with an
//! explicit truncation flag, `DELETE` on the cap and on an early drop, page errors without
//! engine text, the caller's identity and bound parameters sent as `execute_as_with_params`
//! sends them.
//!
//! DB-gated (`DATABASE_URL`); no live engine needed. The live 1M-row RSS check is
//! `live_stream_as_bounded_memory` (`#[ignore]`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use egret_query::execution::model::Limits;
use egret_query::DatabaseRepo;
use egret_query::{EngineState, JobManager, QueryStore};
use egret_query_api::port::StreamStart;
use egret_query_api::{Param, QueryExecPort};
use egret_storage::{ObjectStore, StorageError};
use futures_util::StreamExt;
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Default)]
struct MemStore;

#[async_trait]
impl ObjectStore for MemStore {
    async fn put(&self, _uri: &str, _bytes: Vec<u8>) -> Result<(), StorageError> {
        Ok(())
    }
    async fn get(&self, uri: &str) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::NotFound(uri.into()))
    }
    async fn delete(&self, _uri: &str) -> Result<(), StorageError> {
        Ok(())
    }
    async fn copy(&self, src: &str, _dst: &str) -> Result<(), StorageError> {
        Err(StorageError::NotFound(src.into()))
    }
    async fn list(
        &self,
        _prefix: &str,
        _delimiter: Option<&str>,
    ) -> Result<egret_storage::Listing, StorageError> {
        Ok(egret_storage::Listing {
            folders: Vec::new(),
            objects: Vec::new(),
        })
    }
}

struct AllowAllPdp;
#[async_trait]
impl egret_core::authz::Pdp for AllowAllPdp {
    async fn authorize(
        &self,
        _s: &egret_core::authz::Subject,
        _a: &str,
        _r: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        Ok(egret_core::authz::Decision {
            allow: true,
            reasons: vec![],
        })
    }
}

/// The connection is not delegated: no engine token is ever asked for.
struct NoMinter;
#[async_trait]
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

struct UnusedFactory;
#[async_trait]
impl egret_query::execution::connector::ConnectorFactory for UnusedFactory {
    async fn build(
        &self,
        _db: &egret_query::Database,
        _secret: Option<String>,
        _session_user: Option<String>,
        _bearer_token: Option<String>,
    ) -> Result<Box<dyn egret_query::execution::connector::Connector>, egret_query::EngineError>
    {
        Err(egret_query::EngineError::Connect("unused (test)".into()))
    }
}

/// One page the fake coordinator answers. Page 0 answers the statement POST; page `n`
/// answers `GET /v1/statement/executing/q1/{n}`.
#[derive(Clone, Default)]
struct Page {
    columns: bool,
    rows: Vec<Vec<Value>>,
    error: bool,
    /// A `nextUri` to answer instead of the next page's.
    next: Option<String>,
}

fn page(columns: bool, rows: std::ops::Range<i64>) -> Page {
    Page {
        columns,
        rows: rows
            .map(|i| vec![json!(i), json!(format!("r{i}"))])
            .collect(),
        ..Page::default()
    }
}

/// What the coordinator saw: `POST`, `GET n`, `DELETE n`, each with the
/// `X-Trino-User`, plus the POST's prepared-statement header and body.
#[derive(Default)]
struct Seen {
    events: Vec<String>,
    users: Vec<String>,
    prepared: Option<String>,
    body: Option<String>,
}

#[derive(Clone)]
struct Coord {
    pages: Arc<Vec<Page>>,
    seen: Arc<Mutex<Seen>>,
    /// A `DELETE` (recorded on arrival) never answers.
    delete_hangs: bool,
}

const QUERY_ID: &str = "20261223_000000_00000_strm0";

fn answer(c: &Coord, n: usize) -> Json<Value> {
    let p = &c.pages[n];
    let mut body = json!({ "id": QUERY_ID, "stats": { "state": "RUNNING" } });
    if p.error {
        body["error"] = json!({
            "message": "SECRET-ENGINE-TEXT Cannot select from columns [ssn] in table t",
            "errorName": "GENERIC_INTERNAL_ERROR"
        });
        return Json(body);
    }
    if p.columns {
        body["columns"] = json!([
            { "name": "id", "type": "bigint" },
            { "name": "label", "type": "varchar" }
        ]);
    }
    if !p.rows.is_empty() {
        body["data"] = json!(p.rows);
    }
    if let Some(next) = &p.next {
        body["nextUri"] = json!(next);
    } else if n + 1 < c.pages.len() {
        // Absolute and on another host, as a coordinator behind a proxy answers: the
        // connector must follow only its path.
        body["nextUri"] = json!(format!(
            "https://trino.internal:8443/v1/statement/executing/q1/{}",
            n + 1
        ));
    }
    Json(body)
}

fn user(h: &HeaderMap) -> String {
    h.get("X-Trino-User")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

async fn coordinator(pages: Vec<Page>) -> (u16, Arc<Mutex<Seen>>, tokio::task::JoinHandle<()>) {
    coordinator_with(pages, false).await
}

async fn coordinator_with(
    pages: Vec<Page>,
    delete_hangs: bool,
) -> (u16, Arc<Mutex<Seen>>, tokio::task::JoinHandle<()>) {
    let c = Coord {
        pages: Arc::new(pages),
        seen: Arc::default(),
        delete_hangs,
    };
    let app = Router::new()
        .route(
            "/v1/statement",
            post(
                |State(c): State<Coord>, h: HeaderMap, body: String| async move {
                    {
                        let mut s = c.seen.lock().unwrap();
                        s.events.push("POST".into());
                        s.users.push(user(&h));
                        s.prepared = h
                            .get("X-Trino-Prepared-Statement")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        s.body = Some(body);
                    }
                    answer(&c, 0)
                },
            ),
        )
        .route(
            "/v1/statement/executing/q1/{n}",
            get(
                |State(c): State<Coord>, Path(n): Path<usize>, h: HeaderMap| async move {
                    {
                        let mut s = c.seen.lock().unwrap();
                        s.events.push(format!("GET {n}"));
                        s.users.push(user(&h));
                    }
                    answer(&c, n)
                },
            )
            .delete(
                |State(c): State<Coord>, Path(n): Path<usize>, h: HeaderMap| async move {
                    {
                        let mut s = c.seen.lock().unwrap();
                        s.events.push(format!("DELETE {n}"));
                        s.users.push(user(&h));
                    }
                    if c.delete_hangs {
                        std::future::pending::<()>().await;
                    }
                    axum::http::StatusCode::NO_CONTENT
                },
            ),
        )
        .route(
            "/v1/query/{id}",
            axum::routing::delete(
                |State(c): State<Coord>, Path(id): Path<String>, h: HeaderMap| async move {
                    let mut s = c.seen.lock().unwrap();
                    s.events.push(format!("KILL {id}"));
                    s.users.push(user(&h));
                    axum::http::StatusCode::NO_CONTENT
                },
            ),
        )
        .fallback(|State(c): State<Coord>, uri: axum::http::Uri| async move {
            c.seen.lock().unwrap().events.push(format!("OTHER {uri}"));
            axum::http::StatusCode::NOT_FOUND
        })
        .with_state(c.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (port, c.seen, srv)
}

struct Fixture {
    st: EngineState,
    email: String,
    ws: Uuid,
    database_id: Uuid,
    user: egret_core::UserId,
}

async fn fixture(port: u16) -> Fixture {
    fixture_at("127.0.0.1", port).await
}

async fn fixture_at(host: &str, port: u16) -> Fixture {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = egret_metastore::Db::connect(&url, 5)
        .await
        .expect("connect");
    db.migrate().await.expect("migrate");
    let email = format!("stream-{}@egret.local", Uuid::new_v4().simple());
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(&email)
            .fetch_one(&db.pool)
            .await
            .expect("insert user");
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Stream As', $2, 'active') RETURNING id",
    )
    .bind(format!("stream-{}", Uuid::new_v4().simple()))
    .bind(uid)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    let database_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, options, workspace_id, delegated) \
         VALUES ($1, 'trino', $5, $2, $3, $4, false) RETURNING id",
    )
    .bind(format!("t-{}", Uuid::new_v4().simple()))
    .bind(i32::from(port))
    .bind(serde_json::json!({ "user": "egret", "http_scheme": "http", "impersonate": true }))
    .bind(ws)
    .bind(host)
    .fetch_one(&db.pool)
    .await
    .expect("insert trino database");

    let store = QueryStore::new(db.clone());
    let databases = DatabaseRepo::new(
        db.clone(),
        egret_secrets::SecretStore::new(db.clone(), None),
        egret_secrets::WorkspaceSecretStore::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
        ),
    );
    let storage: Arc<dyn ObjectStore> = Arc::new(MemStore);
    let limits = Limits {
        max_rows: 1_000,
        timeout: std::time::Duration::from_secs(10),
    };
    let jobs = JobManager::new(
        store.clone(),
        databases.clone(),
        Arc::new(UnusedFactory),
        storage.clone(),
        "s3://warehouse".into(),
        "query-results".into(),
        limits.clone(),
        100,
    );
    let st = EngineState {
        store,
        jobs,
        databases,
        storage,
        bucket_uri: "s3://warehouse".into(),
        results_prefix: "query-results".into(),
        limits,
        sessions: egret_auth::session::SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp: Arc::new(AllowAllPdp),
        users: egret_auth::users::UserRepo::new(db),
        engine_minter: Arc::new(NoMinter),
    };
    Fixture {
        st,
        email,
        ws,
        database_id,
        user: egret_core::UserId(uid),
    }
}

fn limits(max_rows: usize) -> Limits {
    Limits {
        max_rows,
        timeout: Duration::from_secs(10),
    }
}

async fn start(f: &Fixture, sql: &str, params: &[Param], max_rows: usize) -> StreamStart {
    let p: &dyn QueryExecPort = &f.st;
    p.execute_stream_as(f.ws, f.database_id, f.user, sql, params, limits(max_rows))
        .await
        .expect("stream starts")
}

/// Drain the stream: the size of every batch, and the first error if any.
async fn drain(s: &mut StreamStart) -> (Vec<usize>, Option<egret_core::Error>) {
    let mut sizes = Vec::new();
    while let Some(item) = s.rows.next().await {
        match item {
            Ok(b) => sizes.push(b.len()),
            Err(e) => return (sizes, Some(e)),
        }
    }
    (sizes, None)
}

/// The fire-and-forget `DELETE` of a dropped stream lands shortly after the drop.
async fn wait_for(seen: &Arc<Mutex<Seen>>, event: &str) -> bool {
    for _ in 0..100 {
        if seen.lock().unwrap().events.iter().any(|e| e == event) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn three_pages_of_two() -> Vec<Page> {
    vec![page(true, 0..2), page(false, 2..4), page(false, 4..6)]
}

/// Collecting every page before yielding (the mutation) fails here: one batch per page.
#[tokio::test]
async fn three_pages_of_two_rows_stream_as_three_batches() {
    let (port, seen, srv) = coordinator(three_pages_of_two()).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
    assert_eq!(
        s.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "label"]
    );
    assert_eq!(s.columns[0].ty, "bigint");
    assert_eq!(s.query_id.as_deref(), Some(QUERY_ID));
    let (sizes, err) = drain(&mut s).await;
    srv.abort();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(sizes, [2, 2, 2]);
    assert!(!s.truncated.is_truncated(), "every row was read");
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.events,
        ["POST", "GET 1", "GET 2"],
        "no DELETE after a full read"
    );
}

/// The page is yielded as soon as it arrives, not after the next one: a consumer that
/// takes one batch has caused only the POST.
#[tokio::test]
async fn the_first_batch_arrives_before_the_second_page_is_fetched() {
    let (port, seen, srv) = coordinator(three_pages_of_two()).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
    let first = s.rows.next().await.expect("one batch").expect("ok");
    assert_eq!(first[0], vec![json!(0), json!("r0")]);
    assert_eq!(seen.lock().unwrap().events, ["POST"]);
    drop(s);
    srv.abort();
}

/// QA S4 on B1: the cap is explicit. 8 rows over 4 pages with `max_rows = 5` → 5 rows,
/// the query is cancelled with a `DELETE` on its pending page (never fetched), and
/// `truncated` is set so B9 never calls the file complete.
#[tokio::test]
async fn max_rows_stops_at_the_cap_cancels_and_marks_truncated() {
    let mut pages = three_pages_of_two();
    pages.push(page(false, 6..8));
    let (port, seen, srv) = coordinator(pages).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 5).await;
    let (sizes, err) = drain(&mut s).await;
    // The cancel runs on its own task.
    assert!(wait_for(&seen, "DELETE 3").await);
    srv.abort();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(sizes, [2, 2, 1]);
    assert!(s.truncated.is_truncated());
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.events,
        ["POST", "GET 1", "GET 2", "DELETE 3"],
        "cancelled before the stream ended, page 3 never read"
    );
}

/// Exactly `max_rows` rows in the result is a complete read: no cancel, not truncated.
#[tokio::test]
async fn exactly_max_rows_is_complete() {
    let (port, seen, srv) = coordinator(three_pages_of_two()).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 6).await;
    let (sizes, _) = drain(&mut s).await;
    srv.abort();
    assert_eq!(sizes, [2, 2, 2]);
    assert!(!s.truncated.is_truncated());
    assert!(!seen
        .lock()
        .unwrap()
        .events
        .iter()
        .any(|e| e.starts_with("DELETE")));
}

/// Never sending `DELETE` on drop (the mutation) fails here.
#[tokio::test]
async fn dropping_the_stream_after_page_one_cancels_the_query() {
    let (port, seen, srv) = coordinator(three_pages_of_two()).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
    let _ = s.rows.next().await.expect("page 1");
    drop(s);
    assert!(
        wait_for(&seen, "DELETE 1").await,
        "{:?}",
        seen.lock().unwrap().events
    );
    srv.abort();
}

/// An empty page that still has a `nextUri` (Trino answers these while the query runs)
/// is followed, and never yielded as an empty batch.
#[tokio::test]
async fn an_empty_page_with_a_next_uri_is_followed_and_not_yielded() {
    let pages = vec![page(true, 0..2), page(false, 0..0), page(false, 2..4)];
    let (port, seen, srv) = coordinator(pages).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
    let (sizes, err) = drain(&mut s).await;
    srv.abort();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(sizes, [2, 2], "no empty batch");
    assert_eq!(seen.lock().unwrap().events, ["POST", "GET 1", "GET 2"]);
}

/// QA S3-1 on B7: a `nextUri` that would move the authority (`@evil.host/x` appended
/// to our base makes our host the userinfo) is neither followed nor DELETEd. The
/// stream ends with an error, and the query is stopped through `/v1/query/{id}` on
/// our own base.
#[tokio::test]
async fn a_next_uri_that_moves_the_authority_is_refused_and_the_query_killed() {
    for bad in ["@evil.host/x", "//evil.host/x"] {
        let mut pages = three_pages_of_two();
        pages[1].next = Some(bad.into());
        let (port, seen, srv) = coordinator(pages).await;
        let f = fixture(port).await;
        let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
        let (sizes, err) = drain(&mut s).await;
        // The page that carries the bad nextUri fails as a whole.
        assert_eq!(sizes, [2], "{bad}");
        let err = err.unwrap_or_else(|| panic!("{bad}: the stream must fail"));
        assert!(
            !format!("{err} {err:?}").contains("evil"),
            "redacted: {err:?}"
        );
        let kill = format!("KILL {QUERY_ID}");
        assert!(
            wait_for(&seen, &kill).await,
            "{bad}: {:?}",
            seen.lock().unwrap().events
        );
        srv.abort();
        assert_eq!(
            seen.lock().unwrap().events,
            ["POST", "GET 1", kill.as_str()],
            "{bad}: never followed"
        );
    }
}

/// The same refusal before the columns are known: `start` fails and the query is killed.
#[tokio::test]
async fn a_refused_next_uri_before_the_columns_fails_the_start() {
    let mut pages = three_pages_of_two();
    pages[0].columns = false;
    pages[0].next = Some("@evil.host/x".into());
    let (port, seen, srv) = coordinator(pages).await;
    let f = fixture(port).await;
    let p: &dyn QueryExecPort = &f.st;
    let res = p
        .execute_stream_as(f.ws, f.database_id, f.user, "SELECT 1", &[], limits(10))
        .await;
    assert!(res.is_err());
    let kill = format!("KILL {QUERY_ID}");
    assert!(
        wait_for(&seen, &kill).await,
        "{:?}",
        seen.lock().unwrap().events
    );
    srv.abort();
    assert_eq!(seen.lock().unwrap().events, ["POST", kill.as_str()]);
}

/// QA S4-2 on B7: the cap's `DELETE` runs on its own task. A slow coordinator does not
/// hold the last batch back, and a consumer that stops waiting can't lose the cancel.
#[tokio::test]
async fn the_cap_delete_does_not_hold_the_last_batch_back() {
    let (port, seen, srv) = coordinator_with(three_pages_of_two(), true).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 3).await;
    // The DELETE never answers. A stream that waited for it would end only when the
    // connector gives the request up, after 5 s.
    let (sizes, err) = tokio::time::timeout(Duration::from_secs(4), drain(&mut s))
        .await
        .expect("the capped batch arrives before the DELETE answers");
    assert!(err.is_none(), "{err:?}");
    assert_eq!(sizes, [2, 1]);
    assert!(
        wait_for(&seen, "DELETE 2").await,
        "{:?}",
        seen.lock().unwrap().events
    );
    srv.abort();
}

/// A page that fails mid-read ends the stream with an error that carries none of the
/// engine's words: the viewer of an export did not write its SQL.
#[tokio::test]
async fn a_page_error_ends_the_stream_without_engine_text() {
    let mut pages = three_pages_of_two();
    pages[1] = Page {
        error: true,
        ..Page::default()
    };
    let (port, _seen, srv) = coordinator(pages).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
    let (sizes, err) = drain(&mut s).await;
    srv.abort();
    assert_eq!(sizes, [2]);
    let err = err.expect("page 2 fails");
    assert!(matches!(err, egret_core::Error::Internal(_)), "{err:?}");
    assert!(!err.to_string().contains("SECRET-ENGINE-TEXT"), "{err}");
    assert!(!err.to_string().contains("ssn"), "{err}");
    assert!(s.rows.next().await.is_none(), "an Err item ends the stream");
}

/// The statement runs as the caller, with the same `X-Trino-User` on every request as
/// `execute_as_with_params` sends.
#[tokio::test]
async fn every_request_runs_as_the_caller() {
    let (port, seen, srv) = coordinator(three_pages_of_two()).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
    let _ = drain(&mut s).await;
    let stream_users = std::mem::take(&mut seen.lock().unwrap().users);
    let p: &dyn QueryExecPort = &f.st;
    p.execute_as_with_params(f.ws, f.database_id, f.user, "SELECT 1", &[], limits(1_000))
        .await
        .expect("execute");
    srv.abort();
    let exec_users = seen.lock().unwrap().users.clone();
    assert_eq!(stream_users.len(), 3);
    assert!(
        stream_users.iter().all(|u| u == &f.email),
        "{stream_users:?}"
    );
    assert_eq!(exec_users[0], stream_users[0]);
}

/// Bound parameters travel as `execute_as_with_params` sends them: the prepared-statement
/// header and an `EXECUTE … USING` body.
#[tokio::test]
async fn bound_parameters_are_sent_as_execute_as_with_params_sends_them() {
    let (port, seen, srv) = coordinator(vec![page(true, 0..1)]).await;
    let f = fixture(port).await;
    let params = [Param::Str("it's".into()), Param::I64(7)];
    let sql = "SELECT id, label FROM t WHERE label = ? AND id > ?";
    let mut s = start(&f, sql, &params, 1_000).await;
    let _ = drain(&mut s).await;
    let (stream_prepared, stream_body) = {
        let s = seen.lock().unwrap();
        (s.prepared.clone(), s.body.clone())
    };
    let p: &dyn QueryExecPort = &f.st;
    p.execute_as_with_params(f.ws, f.database_id, f.user, sql, &params, limits(1_000))
        .await
        .expect("execute");
    srv.abort();
    let s = seen.lock().unwrap();
    assert!(
        stream_prepared.is_some(),
        "the prepared-statement header is sent"
    );
    assert_eq!(stream_prepared, s.prepared);
    assert_eq!(stream_body, s.body);
    assert_eq!(stream_body.as_deref(), Some("EXECUTE p1 USING 'it''s', 7"));
}

/// An empty result: the columns, then zero batches (empty pages are never yielded).
#[tokio::test]
async fn an_empty_result_has_columns_and_no_batches() {
    let (port, _seen, srv) = coordinator(vec![page(true, 0..0), page(false, 0..0)]).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t WHERE false", &[], 1_000).await;
    assert_eq!(s.columns.len(), 2);
    let (sizes, err) = drain(&mut s).await;
    srv.abort();
    assert!(err.is_none(), "{err:?}");
    assert!(sizes.is_empty(), "{sizes:?}");
    assert!(!s.truncated.is_truncated());
}

/// Trino names the columns only on page 2 (page 1 is a queued answer): they are still
/// known when the stream starts, before the first batch.
#[tokio::test]
async fn columns_that_arrive_on_page_two_are_known_before_the_first_batch() {
    let (port, _seen, srv) =
        coordinator(vec![Page::default(), page(true, 0..2), page(false, 2..3)]).await;
    let f = fixture(port).await;
    let mut s = start(&f, "SELECT id, label FROM t", &[], 1_000).await;
    assert_eq!(s.columns.len(), 2, "columns known at start");
    let (sizes, _) = drain(&mut s).await;
    srv.abort();
    assert_eq!(sizes, [2, 1]);
}

/// A database id outside the workspace is refused before any request, like every verb.
#[tokio::test]
async fn a_foreign_database_is_not_found_before_any_request() {
    let (port, seen, srv) = coordinator(three_pages_of_two()).await;
    let f = fixture(port).await;
    let p: &dyn QueryExecPort = &f.st;
    let e = p
        .execute_stream_as(
            Uuid::new_v4(),
            f.database_id,
            f.user,
            "SELECT 1",
            &[],
            limits(5),
        )
        .await
        .expect_err("foreign workspace");
    srv.abort();
    assert!(matches!(e, egret_core::Error::NotFound(_)), "{e:?}");
    assert!(seen.lock().unwrap().events.is_empty());
}

/// `VmHWM` (peak resident set) of this process, in KiB.
fn vm_hwm_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("VmHWM")
}

/// Live (demo Trino at `EGRET_TEST_TRINO_HOST`:`EGRET_TEST_TRINO_PORT`, default
/// 127.0.0.1:8080): 1,000,000 rows streamed
/// through the production port grow the peak RSS by less than 100 MB. Collecting every
/// page before yielding (the mutation) fails here. Prints the numbers.
#[tokio::test]
#[ignore = "live: needs the demo Trino"]
async fn live_stream_as_bounded_memory() {
    let port: u16 = std::env::var("EGRET_TEST_TRINO_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    let host = std::env::var("EGRET_TEST_TRINO_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let f = fixture_at(&host, port).await;
    let sql =
        "SELECT a.x * 1000 + b.y AS id, 'label-' || CAST(a.x * 1000 + b.y AS varchar) AS label \
               FROM UNNEST(sequence(0, 999)) AS a(x) CROSS JOIN UNNEST(sequence(0, 999)) AS b(y)";
    let p: &dyn QueryExecPort = &f.st;
    let before = vm_hwm_kib();
    let started = std::time::Instant::now();
    let mut s = p
        .execute_stream_as(
            f.ws,
            f.database_id,
            f.user,
            sql,
            &[],
            Limits {
                max_rows: 1_048_575,
                timeout: Duration::from_secs(600),
            },
        )
        .await
        .expect("stream starts");
    let (mut rows, mut batches) = (0usize, 0usize);
    while let Some(b) = s.rows.next().await {
        rows += b.expect("batch").len();
        batches += 1;
    }
    let after = vm_hwm_kib();
    let growth_mb = (after - before) as f64 / 1024.0;
    println!(
        "B7 live: rows={rows} batches={batches} truncated={} VmHWM before={before} kB after={after} kB growth={growth_mb:.1} MB in {:.1}s",
        s.truncated.is_truncated(),
        started.elapsed().as_secs_f64()
    );
    assert_eq!(rows, 1_000_000);
    assert!(!s.truncated.is_truncated());
    assert!(batches > 1, "streamed in pages, not one batch");
    assert!(growth_mb < 100.0, "peak RSS grew {growth_mb:.1} MB");
}
