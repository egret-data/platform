//! B7 — admin settings and feature switch (spec §6 "Admin (workspace settings)").
//!
//! DB-gated on `egret_test`: the switch is the `sheets` workspace feature and
//! the limits live in `workspaces.settings.sheets`, so the HTTP tests exercise the real
//! database and the real Cedar PDP.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::AuditSink;
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::ids::{UserId, WorkspaceId};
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
    admin: Uuid,
    owner_tok: String,
    admin_tok: String,
    viewer_tok: String,
    nosheet_tok: String,
    audit_rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>>,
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
    let admin = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    add_member(&db, ws, admin, "ws_admin").await;

    let nosheet = seed_user(&db).await;
    let role_name = format!("ws_nosheet_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO roles (scope, name) VALUES ('workspace', $1)")
        .bind(&role_name)
        .execute(&db.pool)
        .await
        .expect("role");
    sqlx::query(
        "INSERT INTO role_permissions (role_id, permission) \
         SELECT id, 'workflow:read' FROM roles WHERE name = $1",
    )
    .bind(&role_name)
    .execute(&db.pool)
    .await
    .expect("role perm");
    add_member(&db, ws, nosheet, &role_name).await;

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
    let (sink, audit_rx) = AuditSink::new(4096);
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        ..SheetsApiState::default()
    };
    let owner_tok = sessions
        .create(UserId(owner), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    let admin_tok = sessions
        .create(UserId(admin), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    let viewer_tok = sessions
        .create(UserId(viewer), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    let nosheet_tok = sessions
        .create(UserId(nosheet), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    Fixture {
        db,
        app: sheets_app(st),
        ws,
        slug,
        owner,
        admin,
        owner_tok,
        admin_tok,
        viewer_tok,
        nosheet_tok,
        audit_rx: tokio::sync::Mutex::new(audit_rx),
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

fn settings_uri(f: &Fixture) -> String {
    format!("/v1/ws/{}/sheets/settings", f.slug)
}

/// `PUT` the settings as the workspace admin and require success.
async fn put_settings(f: &Fixture, body: Value) -> Value {
    let (status, _, resp) = send(
        &f.app,
        "PUT",
        &settings_uri(f),
        Some(&f.admin_tok),
        &[],
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    resp
}

const ID: &str = "00000000-0000-0000-0000-0000000000aa";

/// Every operation in spec §6, with the body the route parses (if any).
fn routes() -> Vec<(&'static str, String, Option<Value>)> {
    let base = "/v1/ws/{slug}/sheets".to_string();
    let one = format!("{base}/{ID}");
    let session = json!({ "session": null });
    vec![
        ("GET", base.clone(), None),
        ("GET", format!("{base}/settings"), None),
        (
            "PUT",
            format!("{base}/settings"),
            Some(json!({ "max_tabs": 5 })),
        ),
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
    assert_eq!(
        all.len(),
        20,
        "precondition: 18 operations in spec §6 plus GET and PUT settings"
    );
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

    put_settings(&f, json!({ "max_tabs": 1 })).await;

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
    put_settings(&f, json!({ "window_max_rows": 100 })).await;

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
async fn get_settings_returns_defaults_then_the_stored_values() {
    let f = fixture().await;
    let (status, _, body) = send(
        &f.app,
        "GET",
        &settings_uri(&f),
        Some(&f.viewer_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "max_tabs": 20, "window_max_rows": 500, "copy_max_cells": 100_000,
                "max_cells": 200_000, "max_calc_columns": 50, "max_sheet_rows": 100_000,
                "viz_max_rows": 10_000,
                "paste_from_data": "allow",
                "import_max_mb": 100, "export_max_rows": 1_000_000,
                "refresh_schedules": "allow" })
    );

    put_settings(&f, json!({ "copy_max_cells": 5_000 })).await;
    let (status, _, body) = send(
        &f.app,
        "GET",
        &settings_uri(&f),
        Some(&f.viewer_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["copy_max_cells"], 5_000, "{body}");
    assert_eq!(
        body["max_tabs"], 20,
        "an untouched key keeps its default: {body}"
    );
}

#[tokio::test]
async fn put_settings_is_workspace_admin_only() {
    let f = fixture().await;
    for (who, tok) in [("editor", &f.owner_tok), ("viewer", &f.viewer_tok)] {
        let (status, _, body) = send(
            &f.app,
            "PUT",
            &settings_uri(&f),
            Some(tok),
            &[],
            Some(json!({ "max_tabs": 2 })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {body}");
    }
    let loaded = settings::load(&f.db, WorkspaceId(f.ws))
        .await
        .expect("load");
    assert_eq!(loaded.max_tabs, 20, "a refused PUT writes nothing");

    let resp = put_settings(&f, json!({ "max_tabs": 2 })).await;
    assert_eq!(resp["max_tabs"], 2, "{resp}");
    let loaded = settings::load(&f.db, WorkspaceId(f.ws))
        .await
        .expect("load");
    assert_eq!(loaded.max_tabs, 2);
}

#[tokio::test]
async fn get_settings_needs_sheet_read() {
    let f = fixture().await;
    // A member whose role carries no `sheet:*` permission: admitted by
    // `WsContext`, so only the handler's own `sheet:read` check can refuse.
    let (status, _, body) = send(
        &f.app,
        "GET",
        &settings_uri(&f),
        Some(&f.nosheet_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn put_settings_rejects_unknown_fields_and_values_out_of_range_naming_the_field() {
    let f = fixture().await;
    for (field, body) in [
        ("nope", json!({ "nope": 1 })),
        ("max_tabs", json!({ "max_tabs": 0 })),
        ("max_tabs", json!({ "max_tabs": 21 })),
        ("window_max_rows", json!({ "window_max_rows": 0 })),
        ("window_max_rows", json!({ "window_max_rows": 501 })),
        ("copy_max_cells", json!({ "copy_max_cells": -1 })),
        ("copy_max_cells", json!({ "copy_max_cells": "lots" })),
        ("copy_max_cells", json!({ "copy_max_cells": 1.5 })),
        // One bad field refuses the whole batch: the good one is not written.
        (
            "copy_max_cells",
            json!({ "max_tabs": 3, "copy_max_cells": 0 }),
        ),
    ] {
        let (status, _, resp) = send(
            &f.app,
            "PUT",
            &settings_uri(&f),
            Some(&f.admin_tok),
            &[],
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {resp}");
        assert_eq!(resp["details"]["field"], field, "{body}: {resp}");
    }
    let loaded = settings::load(&f.db, WorkspaceId(f.ws))
        .await
        .expect("load");
    assert_eq!(
        loaded,
        SheetsSettings::default(),
        "refused batches write nothing"
    );
}

#[tokio::test]
async fn settings_follow_the_feature_gate_and_the_session_check() {
    let f = fixture().await;
    let uri = settings_uri(&f);
    set_feature(&f, false).await;
    for (method, tok, body) in [
        ("GET", Some(&f.admin_tok), None),
        ("PUT", Some(&f.admin_tok), Some(json!({ "max_tabs": 2 }))),
    ] {
        let (status, _, resp) =
            send(&f.app, method, &uri, tok.map(String::as_str), &[], body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{method}: {resp}");
        assert_eq!(resp["code"], "sheets_not_enabled", "{method}: {resp}");
    }
    for (method, body) in [("GET", None), ("PUT", Some(json!({ "max_tabs": 2 })))] {
        let (status, _, resp) = send(&f.app, method, &uri, None, &[], body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method}: {resp}");
    }
}

#[tokio::test]
async fn put_settings_stores_under_workspaces_settings_sheets_and_is_audited() {
    let f = fixture().await;
    put_settings(&f, json!({ "max_tabs": 4 })).await;
    let stored: Value =
        sqlx::query_scalar("SELECT settings->'sheets' FROM workspaces WHERE id = $1")
            .bind(f.ws)
            .fetch_one(&f.db.pool)
            .await
            .expect("row");
    assert_eq!(
        stored,
        json!({ "max_tabs": 4 }),
        "stored under settings.sheets"
    );

    let ev = f.audit_rx.lock().await.try_recv().expect("an audit event");
    let egret_audit::AuditEvent::Mutation {
        actor,
        workspace_id,
        action,
        detail,
        ..
    } = ev
    else {
        panic!("expected a mutation event, got {ev:?}");
    };
    assert_eq!(action, "sheet.settings_update");
    assert_eq!(workspace_id, Some(f.ws));
    assert_eq!(actor, Some(f.admin));
    assert_eq!(detail["before"]["max_tabs"], 20, "{detail}");
    assert_eq!(detail["after"]["max_tabs"], 4, "{detail}");

    // A refused PUT is not an audited change.
    let (status, ..) = send(
        &f.app,
        "PUT",
        &settings_uri(&f),
        Some(&f.admin_tok),
        &[],
        Some(json!({ "max_tabs": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(f.audit_rx.lock().await.try_recv().is_err());
}

#[tokio::test]
async fn a_stored_value_that_this_build_cannot_validate_falls_back_to_the_default() {
    let f = fixture().await;
    // Written by hand, not through PUT: it must not widen the limit.
    sqlx::query("UPDATE workspaces SET settings = $2 WHERE id = $1")
        .bind(f.ws)
        .bind(
            json!({ "sheets": { "max_tabs": 10_000, "copy_max_cells": 7, "junk": 1 }, "other": 1 }),
        )
        .execute(&f.db.pool)
        .await
        .expect("hand write");

    let loaded = settings::load(&f.db, WorkspaceId(f.ws))
        .await
        .expect("load");
    assert_eq!(loaded.max_tabs, doc::MAX_TABS);
    assert_eq!(loaded.copy_max_cells, 7, "a valid sibling still applies");

    // A PUT merges into the sheets object and leaves other workspace settings alone.
    put_settings(&f, json!({ "window_max_rows": 50 })).await;
    let all: Value = sqlx::query_scalar("SELECT settings FROM workspaces WHERE id = $1")
        .bind(f.ws)
        .fetch_one(&f.db.pool)
        .await
        .expect("row");
    assert_eq!(all["other"], 1, "other keys survive: {all}");
    assert_eq!(all["sheets"]["window_max_rows"], 50, "{all}");
    assert_eq!(all["sheets"]["copy_max_cells"], 7, "{all}");
}

#[tokio::test]
async fn a_put_that_changes_nothing_is_200_but_not_audited() {
    let f = fixture().await;
    // `{}` on a fresh workspace.
    let resp = put_settings(&f, json!({})).await;
    assert_eq!(resp["max_tabs"], 20);
    assert!(
        f.audit_rx.lock().await.try_recv().is_err(),
        "an empty PUT is not a change"
    );

    // A real change is audited.
    put_settings(&f, json!({ "max_tabs": 4 })).await;
    assert!(f.audit_rx.lock().await.try_recv().is_ok(), "real change");

    // The same value again, and a default-equal value, change nothing.
    put_settings(&f, json!({ "max_tabs": 4 })).await;
    put_settings(&f, json!({ "window_max_rows": 500 })).await;
    assert!(
        f.audit_rx.lock().await.try_recv().is_err(),
        "values equal to the current ones are not audited"
    );

    // A different value after a no-op is still audited.
    put_settings(&f, json!({ "max_tabs": 5 })).await;
    assert!(f.audit_rx.lock().await.try_recv().is_ok());

    // A change confined to another key is audited too.
    put_settings(&f, json!({ "window_max_rows": 300 })).await;
    assert!(f.audit_rx.lock().await.try_recv().is_ok());
    put_settings(&f, json!({ "copy_max_cells": 999 })).await;
    assert!(f.audit_rx.lock().await.try_recv().is_ok());
}

#[tokio::test]
async fn concurrent_puts_of_different_keys_both_survive() {
    let f = fixture().await;
    let uri = settings_uri(&f);
    let a = send(
        &f.app,
        "PUT",
        &uri,
        Some(&f.admin_tok),
        &[],
        Some(json!({ "max_tabs": 7 })),
    );
    let b = send(
        &f.app,
        "PUT",
        &uri,
        Some(&f.admin_tok),
        &[],
        Some(json!({ "copy_max_cells": 1234 })),
    );
    let ((sa, ..), (sb, ..)) = tokio::join!(a, b);
    assert_eq!(sa, StatusCode::OK);
    assert_eq!(sb, StatusCode::OK);
    let stored: Value =
        sqlx::query_scalar("SELECT settings->'sheets' FROM workspaces WHERE id = $1")
            .bind(f.ws)
            .fetch_one(&f.db.pool)
            .await
            .expect("row");
    assert_eq!(stored, json!({ "max_tabs": 7, "copy_max_cells": 1234 }));
}

/// Plan B4: the `/window` handler enforces the workspace `window_max_rows`
/// over HTTP, not just in `WindowRequest::validate_with`.
#[tokio::test]
async fn window_route_enforces_the_workspace_window_max_rows() {
    let f = fixture().await;
    let (status, _, wb) = create(&f, "rows", 1).await;
    assert_eq!(status, StatusCode::CREATED, "{wb}");
    let id = wb["id"].as_str().expect("workbook id").to_string();
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/t0/window", f.slug);
    let window = |limit: u32| {
        send(
            &f.app,
            "POST",
            &uri,
            Some(&f.owner_tok),
            &[],
            Some(json!({ "offset": 0, "limit": limit, "session": "not-a-session" })),
        )
    };
    let names_limit = |body: &Value| body["details"]["field"] == "limit";

    // Default (500): 200 rows is within the limit, so the request gets past
    // the limit check and fails later on the bogus session instead.
    let (status, _, body) = window(200).await;
    assert!(!names_limit(&body), "200 <= default 500: {status} {body}");

    put_settings(&f, json!({ "window_max_rows": 100 })).await;

    let (status, _, body) = window(200).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(names_limit(&body), "must name `limit`: {body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("100"),
        "must state the workspace limit: {body}"
    );

    let (status, _, body) = window(101).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(names_limit(&body), "101 > 100: {body}");

    // Exactly the workspace limit is allowed.
    let (status, _, body) = window(100).await;
    assert!(!names_limit(&body), "100 == limit: {status} {body}");
}

/// The OpenAPI schema marks `SheetsSettingsUpdate` fields non-nullable; the
/// route must agree and refuse an explicit `null` instead of ignoring it.
#[tokio::test]
async fn put_settings_refuses_null_naming_the_field() {
    let f = fixture().await;
    for field in [
        "max_tabs",
        "window_max_rows",
        "copy_max_cells",
        "max_cells",
        "max_calc_columns",
        "max_sheet_rows",
        "paste_from_data",
    ] {
        let (status, _, resp) = send(
            &f.app,
            "PUT",
            &settings_uri(&f),
            Some(&f.admin_tok),
            &[],
            Some(json!({ field: null })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {resp}");
        assert_eq!(resp["details"]["field"], field, "{resp}");
    }
}
