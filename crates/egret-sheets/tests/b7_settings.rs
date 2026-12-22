//! B7 — admin settings and feature switch (spec §6 "Admin (workspace settings)").
//!
//! DB-gated on `egret_test`: the switch is the `sheets` workspace feature and
//! the limits are `workspace_settings` rows, so the HTTP tests exercise the real
//! database and the real Cedar PDP.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::AuditSink;
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::ids::{UserId, WorkspaceId};
use egret_core::Error;
use egret_metastore::Db;
use egret_sheets::settings::{self, SheetsSettings};
use egret_sheets::{doc, sheets_app, SheetsApiState, WindowRequest};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    db: Db,
    app: Router,
    ws: Uuid,
    slug: String,
    owner: Uuid,
    owner_tok: String,
}

async fn connect() -> Db {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    db
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn seed_workspace(db: &Db, owner: Uuid) -> (Uuid, String) {
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets Settings Test', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    (id, slug)
}

async fn add_member(db: &Db, ws: Uuid, uid: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3 ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(uid)
    .bind(role)
    .execute(&db.pool)
    .await
    .expect("add member");
}

async fn fixture() -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let (sink, _rx) = AuditSink::new(4096);
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
    };
    let owner_tok = sessions
        .create(UserId(owner), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    Fixture {
        db,
        app: sheets_app(st),
        ws,
        slug,
        owner,
        owner_tok,
    }
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("Cookie", format!("egret_session={t}"));
    }
    if body.is_some() {
        req = req.header("Content-Type", "application/json");
    }
    for (k, v) in extra_headers {
        req = req.header(*k, *v);
    }
    let bytes = body
        .map(|b| serde_json::to_vec(&b).expect("serialize body"))
        .unwrap_or_default();
    let resp = app
        .clone()
        .oneshot(req.body(Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into_owned()))
    };
    (status, headers, json)
}

fn tab(key: &str) -> Value {
    json!({
        "key": key,
        "name": key,
        "kind": "data",
        "source": {
            "type": "table",
            "database_id": "00000000-0000-0000-0000-000000000001",
            "catalog": "iceberg",
            "schema": "sales",
            "table": "orders"
        },
        "columns": [],
        "order": [],
        "frozen": { "columns": 0 },
        "sort": [],
        "filters": []
    })
}

fn doc_with_tabs(n: usize) -> Value {
    let tabs: Vec<Value> = (0..n).map(|i| tab(&format!("t{i}"))).collect();
    json!({
        "schema": 1,
        "tabs": tabs,
        "active_tab": "t0"
    })
}

/// Set the `sheets` workspace feature off or on for the fixture workspace.
async fn set_feature(f: &Fixture, on: bool) {
    egret_workspace::workspaces::WorkspaceRepo::new(f.db.clone())
        .set_features(
            WorkspaceId(f.ws),
            &[("sheets".to_string(), on)],
            Some(UserId(f.owner)),
        )
        .await
        .expect("set feature");
}

async fn create(f: &Fixture, name: &str, tabs: usize) -> (StatusCode, HeaderMap, Value) {
    send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": name, "doc": doc_with_tabs(tabs) })),
    )
    .await
}

const ID: &str = "00000000-0000-0000-0000-0000000000aa";

/// Every operation in spec §6, with the body the route parses (if any).
fn routes() -> Vec<(&'static str, String, Option<Value>)> {
    let base = "/v1/ws/{slug}/sheets".to_string();
    let one = format!("{base}/{ID}");
    let session = json!({ "session": null });
    vec![
        ("GET", base.clone(), None),
        (
            "POST",
            base.clone(),
            Some(json!({ "name": "Book", "doc": doc_with_tabs(1) })),
        ),
        ("GET", one.clone(), None),
        ("PUT", one.clone(), Some(json!({ "doc": doc_with_tabs(1) }))),
        ("DELETE", one.clone(), None),
        (
            "POST",
            format!("{one}/duplicate"),
            Some(json!({ "name": "Copy" })),
        ),
        ("POST", format!("{one}/trash"), None),
        ("POST", format!("{one}/restore"), None),
        ("GET", format!("{one}/versions"), None),
        ("GET", format!("{one}/versions/1"), None),
        ("POST", format!("{one}/versions/1/restore"), None),
        ("POST", format!("{one}/tabs/t1/open"), None),
        (
            "POST",
            format!("{one}/tabs/t1/window"),
            Some(json!({ "offset": 0, "limit": 100, "session": "s" })),
        ),
        ("DELETE", format!("{one}/tabs/t1/window-build"), None),
        (
            "POST",
            format!("{one}/tabs/t1/count"),
            Some(session.clone()),
        ),
        (
            "POST",
            format!("{one}/tabs/t1/summary"),
            Some(json!({ "session": "s", "column": "c", "rows": "all" })),
        ),
        (
            "POST",
            format!("{one}/tabs/t1/edge"),
            Some(json!({ "session": "s", "column": "c", "from_row": 0, "dir": "down" })),
        ),
        ("POST", format!("{one}/tabs/t1/refresh"), None),
    ]
}

#[tokio::test]
async fn sheets_off_answers_503_sheets_not_enabled_on_every_route() {
    let f = fixture().await;
    set_feature(&f, false).await;

    let all = routes();
    assert_eq!(all.len(), 18, "precondition: 18 operations in spec §6");
    let mut problems = Vec::new();
    for (method, uri, body) in all {
        let uri = uri.replace("{slug}", &f.slug);
        let (status, _, resp) = send(&f.app, method, &uri, Some(&f.owner_tok), &[], body).await;
        if status != StatusCode::SERVICE_UNAVAILABLE || resp["code"] != "sheets_not_enabled" {
            problems.push(format!("{method} {uri}: got {status} body={resp}"));
        }
    }
    assert!(
        problems.is_empty(),
        "routes that answered despite the feature being off:\n{}",
        problems.join("\n")
    );
}

#[tokio::test]
async fn unauthenticated_gets_401_before_the_feature_state_is_revealed() {
    let f = fixture().await;
    set_feature(&f, false).await;
    for (method, uri, body) in routes() {
        let uri = uri.replace("{slug}", &f.slug);
        let (status, _, resp) = send(&f.app, method, &uri, None, &[], body).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {uri} must be 401, never leak the switch: {resp}"
        );
    }
}

#[tokio::test]
async fn sheets_is_on_by_default_and_a_false_row_switches_it_off() {
    let f = fixture().await;
    let uri = format!("/v1/ws/{}/sheets", f.slug);
    let (status, _, body) = send(&f.app, "GET", &uri, Some(&f.owner_tok), &[], None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    set_feature(&f, false).await;
    let (status, _, body) = send(&f.app, "GET", &uri, Some(&f.owner_tok), &[], None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "sheets_not_enabled", "{body}");

    set_feature(&f, true).await;
    let (status, _, body) = send(&f.app, "GET", &uri, Some(&f.owner_tok), &[], None).await;
    assert_eq!(status, StatusCode::OK, "back on: {body}");
}

#[tokio::test]
async fn max_tabs_comes_from_the_workspace_setting() {
    let f = fixture().await;

    // Default: the spec §5 limit of 20 tabs, so 2 tabs save fine.
    let (status, _, body) = create(&f, "Two tabs", 2).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    settings::set(
        &f.db,
        WorkspaceId(f.ws),
        &[("sheets.max_tabs".to_string(), json!(1))],
        Some(UserId(f.owner)),
    )
    .await
    .expect("set max_tabs");

    let (status, _, body) = create(&f, "Two tabs", 2).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_input", "{body}");
    assert_eq!(body["details"]["field"], "tabs", "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("at most 1 tabs"),
        "{body}"
    );

    // The save path (PUT) enforces it too, not just create.
    let (status, _, body) = create(&f, "One tab", 1).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().expect("id");
    let (status, _, body) = send(
        &f.app,
        "PUT",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[("If-Match", "\"1\"")],
        Some(json!({ "doc": doc_with_tabs(2) })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["details"]["field"], "tabs", "{body}");
}

#[tokio::test]
async fn window_max_rows_comes_from_the_workspace_setting() {
    let f = fixture().await;
    settings::set(
        &f.db,
        WorkspaceId(f.ws),
        &[("sheets.window_max_rows".to_string(), json!(100))],
        Some(UserId(f.owner)),
    )
    .await
    .expect("set window_max_rows");

    let loaded = settings::load(&f.db, WorkspaceId(f.ws))
        .await
        .expect("load");
    assert_eq!(
        loaded.window_max_rows, 100,
        "stored value must be read back"
    );
    assert_eq!(loaded.max_tabs, 20, "a default the workspace never set");
    assert_eq!(loaded.copy_max_cells, 100_000);

    let ok = WindowRequest {
        offset: 0,
        limit: 100,
        session: Some("s".into()),
    };
    assert!(ok.validate_with(loaded.window_max_rows).is_ok());
    let too_big = WindowRequest {
        offset: 0,
        limit: 101,
        session: Some("s".into()),
    };
    let err = too_big
        .validate_with(loaded.window_max_rows)
        .expect_err("101 > the workspace limit of 100");
    assert_eq!(err.field, "limit");

    // The API maximum still binds: a wider stored value cannot widen it.
    assert!(too_big.validate_with(500).is_ok());
    let wider = WindowRequest {
        offset: 0,
        limit: 501,
        session: Some("s".into()),
    };
    assert!(wider.validate_with(9_999).is_err());
}

#[tokio::test]
async fn settings_reject_unknown_keys_and_values_out_of_range() {
    let f = fixture().await;
    let ws = WorkspaceId(f.ws);

    let unknown = settings::set(&f.db, ws, &[("sheets.nope".to_string(), json!(1))], None).await;
    match unknown {
        Err(Error::InvalidInput(m)) => assert!(m.contains("sheets.nope"), "{m}"),
        other => panic!("unknown key must be refused: {other:?}"),
    }

    for (key, value) in [
        ("sheets.max_tabs", json!(0)),
        ("sheets.max_tabs", json!(21)),
        ("sheets.window_max_rows", json!(0)),
        ("sheets.window_max_rows", json!(501)),
        ("sheets.copy_max_cells", json!(-1)),
        ("sheets.copy_max_cells", json!("lots")),
    ] {
        let err = settings::set(&f.db, ws, &[(key.to_string(), value.clone())], None)
            .await
            .expect_err("out of range must be refused");
        let Error::InvalidInput(m) = err else {
            panic!("{key}={value}: expected InvalidInput, got {err:?}");
        };
        assert!(
            m.contains(key),
            "{key}={value}: message must name the field: {m}"
        );
    }

    // Nothing was written by any refused batch.
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workspace_settings WHERE workspace_id = $1")
            .bind(f.ws)
            .fetch_one(&f.db.pool)
            .await
            .expect("count");
    assert_eq!(rows, 0, "a refused batch must write nothing");
}

#[tokio::test]
async fn a_stored_value_that_this_build_cannot_validate_falls_back_to_the_default() {
    let f = fixture().await;
    // A row written by hand (not through `set`): it must not widen the limit.
    sqlx::query(
        "INSERT INTO workspace_settings (workspace_id, key, value) VALUES ($1, 'sheets.max_tabs', $2)",
    )
    .bind(f.ws)
    .bind(json!(10_000))
    .execute(&f.db.pool)
    .await
    .expect("hand write");

    let loaded = settings::load(&f.db, WorkspaceId(f.ws))
        .await
        .expect("load");
    assert_eq!(loaded.max_tabs, doc::MAX_TABS);
    assert_eq!(loaded, SheetsSettings::default());
}
