//! B9 — S2 limits, settings and audit (S2 spec §7.3, §7.4, decision O2).
//! DB-gated on `egret_test`; builds a real `CedarPdp` after the migrations.
//!
//! Every limit is changed through the admin route on the running app and checked at its
//! boundary (n accepted, n + 1 refused), so a test also proves a change applies without a
//! restart.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::ids::{UserId, WorkspaceId};
use egret_metastore::Db;
use egret_sheets::settings::{self, PasteFromData};
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    db: Db,
    app: Router,
    ws: Uuid,
    slug: String,
    owner: Uuid,
    owner_tok: String,
    admin_tok: String,
    audit_rx: Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>,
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
    let admin = seed_user(&db).await;
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets B9', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, admin, "ws_admin").await;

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
    let (sink, rx) = AuditSink::new(4096);
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        ..SheetsApiState::default()
    };
    let tok = |uid| {
        let sessions = sessions.clone();
        async move {
            sessions
                .create(UserId(uid), "test", "127.0.0.1")
                .await
                .expect("session")
                .token
        }
    };
    Fixture {
        owner_tok: tok(owner).await,
        admin_tok: tok(admin).await,
        db,
        app: sheets_app(st),
        ws,
        slug,
        owner,
        audit_rx: Mutex::new(rx),
    }
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    token: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("Cookie", format!("egret_session={token}"));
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

impl Fixture {
    fn settings_uri(&self) -> String {
        format!("/v1/ws/{}/sheets/settings", self.slug)
    }

    async fn put_settings_as(&self, token: &str, body: Value) -> (StatusCode, Value) {
        let (s, _, b) = send(
            &self.app,
            "PUT",
            &self.settings_uri(),
            token,
            &[],
            Some(body),
        )
        .await;
        (s, b)
    }

    /// Admin PUT that must succeed; drains the `sheet.settings_update` event.
    async fn set(&self, body: Value) -> Value {
        let (s, b) = self.put_settings_as(&self.admin_tok, body).await;
        assert_eq!(s, StatusCode::OK, "admin PUT settings: {b}");
        self.drain().await;
        b
    }

    async fn drain(&self) -> Vec<AuditEvent> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }

    async fn create(&self, doc: Value) -> (StatusCode, Value, String) {
        let (s, h, b) = send(
            &self.app,
            "POST",
            &format!("/v1/ws/{}/sheets", self.slug),
            &self.owner_tok,
            &[],
            Some(json!({ "name": "Budget", "doc": doc })),
        )
        .await;
        let etag = h
            .get("etag")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        (s, b, etag)
    }

    /// A workbook with a sheet tab `s` and a data tab `d`; returns (id, etag).
    async fn workbook(&self) -> (Uuid, String) {
        let (s, b, _) = self
            .create(doc(vec![sheet_tab("s"), data_tab("d", 0)]))
            .await;
        assert_eq!(s, StatusCode::CREATED, "create: {b}");
        let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
        let (_, etag) = self.get(id).await;
        self.drain().await;
        (id, etag)
    }

    async fn get(&self, id: Uuid) -> (Value, String) {
        let (s, h, b) = send(
            &self.app,
            "GET",
            &format!("/v1/ws/{}/sheets/{id}", self.slug),
            &self.owner_tok,
            &[],
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "get: {b}");
        (b, h["etag"].to_str().unwrap().to_string())
    }

    async fn put_doc(&self, id: Uuid, etag: &str, doc: Value) -> (StatusCode, Value) {
        let (s, _, b) = send(
            &self.app,
            "PUT",
            &format!("/v1/ws/{}/sheets/{id}", self.slug),
            &self.owner_tok,
            &[("If-Match", etag)],
            Some(json!({ "doc": doc })),
        )
        .await;
        (s, b)
    }

    async fn ops(&self, id: Uuid, etag: &str, list: Value) -> (StatusCode, HeaderMap, Value) {
        send(
            &self.app,
            "POST",
            &format!("/v1/ws/{}/sheets/{id}/tabs/s/cells", self.slug),
            &self.owner_tok,
            &[("If-Match", etag)],
            Some(json!({ "ops": list })),
        )
        .await
    }

    async fn version_count(&self, id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    async fn content_count(&self, id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM sheets.tab_contents WHERE workbook_id = $1")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }
}

fn sheet_tab(key: &str) -> Value {
    json!({
        "key": key, "name": "Plan", "kind": "sheet",
        "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": []
    })
}

fn data_tab(key: &str, calc_columns: usize) -> Value {
    let calculated: Vec<Value> = (0..calc_columns)
        .map(|i| json!({ "id": format!("c_{i}"), "name": format!("Calc {i}"), "formula": "=1" }))
        .collect();
    json!({
        "key": key, "name": "Orders", "kind": "data",
        "source": {
            "type": "table",
            "database_id": "00000000-0000-0000-0000-000000000001",
            "catalog": "iceberg", "schema": "sales", "table": "orders"
        },
        "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [],
        "calculated": calculated
    })
}

fn doc(tabs: Vec<Value>) -> Value {
    json!({ "schema": 1, "tabs": tabs, "active_tab": tabs[0]["key"] })
}

fn set(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

fn etag_of(h: &HeaderMap) -> String {
    h["etag"].to_str().unwrap().to_string()
}

fn mutation(ev: &AuditEvent) -> (&str, Option<Uuid>, Option<&str>, &Value) {
    match ev {
        AuditEvent::Mutation {
            action,
            actor,
            resource_id,
            detail,
            ..
        } => (action, *actor, resource_id.as_deref(), detail),
        other => panic!("expected a mutation, got {other:?}"),
    }
}

// ── Settings ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn get_settings_lists_the_s2_keys_with_the_spec_defaults() {
    let f = fixture().await;
    let (s, _, b) = send(&f.app, "GET", &f.settings_uri(), &f.owner_tok, &[], None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["max_cells"], 200_000, "{b}");
    assert_eq!(b["max_calc_columns"], 50, "{b}");
    assert_eq!(b["max_sheet_rows"], 100_000, "{b}");
    assert_eq!(b["paste_from_data"], "allow", "{b}");
}

#[tokio::test]
async fn put_settings_validates_the_s2_keys_and_names_the_field() {
    let f = fixture().await;
    for (field, body) in [
        ("max_cells", json!({ "max_cells": 0 })),
        ("max_cells", json!({ "max_cells": 200_001 })),
        ("max_calc_columns", json!({ "max_calc_columns": 0 })),
        ("max_calc_columns", json!({ "max_calc_columns": 51 })),
        ("max_sheet_rows", json!({ "max_sheet_rows": 0 })),
        ("max_sheet_rows", json!({ "max_sheet_rows": 100_001 })),
        ("paste_from_data", json!({ "paste_from_data": "never" })),
        ("paste_from_data", json!({ "paste_from_data": false })),
        (
            "paste_from_data",
            json!({ "max_cells": 5, "paste_from_data": 1 }),
        ),
    ] {
        let (s, b) = f.put_settings_as(&f.admin_tok, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {b}");
        assert_eq!(b["details"]["field"], field, "{body}: {b}");
    }
    let loaded = settings::load(&f.db, WorkspaceId(f.ws)).await.unwrap();
    assert_eq!(
        loaded,
        settings::SheetsSettings::default(),
        "a refused batch writes nothing"
    );

    let b = f
        .set(
            json!({ "max_cells": 200_000, "max_calc_columns": 50, "max_sheet_rows": 100_000,
                     "paste_from_data": "block" }),
        )
        .await;
    assert_eq!(b["paste_from_data"], "block", "{b}");
    let loaded = settings::load(&f.db, WorkspaceId(f.ws)).await.unwrap();
    assert_eq!(loaded.paste_from_data, PasteFromData::Block);
}

#[tokio::test]
async fn a_non_admin_cannot_change_the_s2_settings() {
    let f = fixture().await;
    for body in [
        json!({ "paste_from_data": "block" }),
        json!({ "max_cells": 10 }),
        json!({ "max_calc_columns": 1 }),
        json!({ "max_sheet_rows": 10 }),
    ] {
        let (s, b) = f.put_settings_as(&f.owner_tok, body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{body}: {b}");
    }
    assert_eq!(
        settings::load(&f.db, WorkspaceId(f.ws)).await.unwrap(),
        settings::SheetsSettings::default()
    );
}

// ── Limits at their boundary ────────────────────────────────────────────────

#[tokio::test]
async fn max_cells_admits_n_filled_cells_and_refuses_n_plus_one_and_follows_a_change() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    f.set(json!({ "max_cells": 4 })).await;

    let (s, h, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "set_range", "r": 0, "c": 0, "inputs": [["1", "2"], ["3", "4"]] }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "4 cells at max_cells 4: {b}");
    let etag = etag_of(&h);

    let (s, _, b) = f.ops(id, &etag, json!([set(5, 0, "5")])).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "5th cell: {b}");
    assert_eq!(b["code"], "sheet_too_large", "{b}");
    assert_eq!(b["details"]["limit"], 4, "{b}");
    assert_eq!(b["details"]["would"], 5, "{b}");

    // No restart: the raised limit applies to the next request.
    f.set(json!({ "max_cells": 5 })).await;
    let (s, _, b) = f.ops(id, &etag, json!([set(5, 0, "5")])).await;
    assert_eq!(s, StatusCode::OK, "5th cell at max_cells 5: {b}");
}

#[tokio::test]
async fn max_sheet_rows_admits_the_last_row_and_refuses_the_next_at_its_op_index() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    f.set(json!({ "max_sheet_rows": 10 })).await;

    let (s, h, b) = f.ops(id, &etag, json!([set(9, 0, "last row")])).await;
    assert_eq!(s, StatusCode::OK, "row index 9 of 10: {b}");
    let etag = etag_of(&h);

    let before = f.version_count(id).await;
    let (s, _, b) = f
        .ops(id, &etag, json!([set(0, 0, "ok"), set(10, 0, "row 11")]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "row index 10 of 10: {b}");
    assert_eq!(b["code"], "invalid_op", "{b}");
    assert_eq!(b["details"]["index"], 1, "{b}");
    assert!(
        b["details"]["reason"].as_str().unwrap().contains("10 rows"),
        "{b}"
    );
    assert_eq!(f.version_count(id).await, before, "nothing written");

    // A paste that spills past the limit and an insert that pushes a cell past it.
    let (s, _, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "set_range", "r": 8, "c": 0, "inputs": [["a"], ["b"], ["c"]] }]),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "paste spills to row 11: {b}");
    let (s, _, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "insert_rows", "at": 0, "count": 1 }]),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "insert pushes row 10 to 11: {b}"
    );

    f.set(json!({ "max_sheet_rows": 11 })).await;
    let (s, _, b) = f.ops(id, &etag, json!([set(10, 0, "row 11")])).await;
    assert_eq!(s, StatusCode::OK, "raised to 11: {b}");
}

#[tokio::test]
async fn max_calc_columns_admits_n_per_data_tab_and_refuses_n_plus_one_with_the_field_path() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    f.set(json!({ "max_calc_columns": 2 })).await;

    let (s, b) = f
        .put_doc(id, &etag, doc(vec![sheet_tab("s"), data_tab("d", 2)]))
        .await;
    assert_eq!(s, StatusCode::OK, "2 calc columns at 2: {b}");
    let (_, etag) = f.get(id).await;

    let (s, b) = f
        .put_doc(id, &etag, doc(vec![sheet_tab("s"), data_tab("d", 3)]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "3 calc columns at 2: {b}");
    assert_eq!(b["code"], "invalid_input", "{b}");
    assert_eq!(b["details"]["field"], "tabs[1].calculated", "{b}");

    let (s, b, _) = f.create(doc(vec![data_tab("d", 3), sheet_tab("s")])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "create with 3 at 2: {b}");
    assert_eq!(b["details"]["field"], "tabs[0].calculated", "{b}");

    f.set(json!({ "max_calc_columns": 3 })).await;
    let (s, b) = f
        .put_doc(id, &etag, doc(vec![sheet_tab("s"), data_tab("d", 3)]))
        .await;
    assert_eq!(s, StatusCode::OK, "raised to 3: {b}");
}

// ── Paste from a data tab (O2) ──────────────────────────────────────────────

fn data_paste() -> Value {
    json!({
        "op": "set_range", "r": 2, "c": 0, "from_data_tab": "d",
        "inputs": [["secret-north", "1200"], ["secret-south", "=SUM(1,2)"], ["x", "y"]]
    })
}

#[tokio::test]
async fn paste_blocked_refuses_at_the_op_index_and_writes_nothing() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    f.set(json!({ "paste_from_data": "block" })).await;
    let (wb_before, _) = f.get(id).await;
    let versions = f.version_count(id).await;
    let contents = f.content_count(id).await;

    let (s, _, b) = f
        .ops(id, &etag, json!([set(0, 0, "typed"), data_paste()]))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "paste_blocked", "{b}");
    assert_eq!(b["details"]["index"], 1, "{b}");
    assert_eq!(
        b["error"],
        "Your admin does not allow pasting data-tab values into sheet tabs; use SUMIFS or XLOOKUP instead",
        "{b}"
    );

    let (wb_after, etag_after) = f.get(id).await;
    assert_eq!(etag_after, etag, "rev unchanged");
    assert_eq!(wb_after["doc"], wb_before["doc"], "doc unchanged");
    assert_eq!(f.version_count(id).await, versions, "no version");
    assert_eq!(f.content_count(id).await, contents, "no content row");
    let events = f.drain().await;
    assert!(events.is_empty(), "no audit on a refused paste: {events:?}");

    // A paste without `from_data_tab` (an external paste) is not blocked.
    let (s, _, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "set_range", "r": 0, "c": 0, "inputs": [["ext"]] }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "external paste: {b}");
}

#[tokio::test]
async fn an_allowed_data_paste_is_written_and_audited_without_values() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;

    let (s, _, b) = f
        .ops(id, &etag, json!([set(0, 0, "secret-typed"), data_paste()]))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let version = b["version"].as_i64().unwrap();

    let events = f.drain().await;
    let update = events
        .iter()
        .map(mutation)
        .find(|e| e.0 == "sheet.update")
        .expect("sheet.update");
    let paste = events
        .iter()
        .map(mutation)
        .find(|e| e.0 == "sheet.paste")
        .expect("sheet.paste");

    let wb = id.to_string();
    assert_eq!(update.1, Some(f.owner), "actor");
    assert_eq!(update.2, Some(wb.as_str()));
    assert_eq!(
        update.3,
        &json!({ "version": version, "tab": "s", "ops": 2, "cells_touched": 7 }),
        "sheet.update detail"
    );
    assert_eq!(paste.1, Some(f.owner), "actor");
    assert_eq!(paste.2, Some(wb.as_str()));
    assert_eq!(
        paste.3,
        &json!({ "version": version, "tab": "s", "from_data_tab": "d", "cells": 6 }),
        "sheet.paste detail"
    );

    let all = format!("{events:?}");
    for value in ["secret", "1200", "SUM"] {
        assert!(!all.contains(value), "`{value}` in an audit row: {all}");
    }
}

#[tokio::test]
async fn one_sheet_paste_event_per_data_paste_op_and_none_for_an_external_paste() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, _, b) = f
        .ops(
            id,
            &etag,
            json!([
                { "op": "set_range", "r": 0, "c": 0, "inputs": [["ext"]] },
                data_paste(),
                { "op": "set_range", "r": 9, "c": 0, "from_data_tab": "d", "inputs": [["a", "b"]] }
            ]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let cells: Vec<Value> = f
        .drain()
        .await
        .iter()
        .map(mutation)
        .filter(|e| e.0 == "sheet.paste")
        .map(|e| e.3["cells"].clone())
        .collect();
    assert_eq!(cells, vec![json!(6), json!(2)]);
}

// ── B9 QA fixes: lowered limits on duplicate / restore, oversized tabs, S4 ─────

impl Fixture {
    async fn duplicate(&self, id: Uuid) -> (StatusCode, Value) {
        let (s, _, b) = send(
            &self.app,
            "POST",
            &format!("/v1/ws/{}/sheets/{id}/duplicate", self.slug),
            &self.owner_tok,
            &[],
            Some(json!({ "name": "Copy" })),
        )
        .await;
        (s, b)
    }

    async fn restore(&self, id: Uuid, v: i64) -> (StatusCode, Value) {
        let (s, _, b) = send(
            &self.app,
            "POST",
            &format!("/v1/ws/{}/sheets/{id}/versions/{v}/restore", self.slug),
            &self.owner_tok,
            &[],
            None,
        )
        .await;
        (s, b)
    }

    async fn put_named(&self, id: Uuid, etag: &str, name: &str, doc: Value) -> (StatusCode, Value) {
        let (s, _, b) = send(
            &self.app,
            "PUT",
            &format!("/v1/ws/{}/sheets/{id}", self.slug),
            &self.owner_tok,
            &[("If-Match", etag)],
            Some(json!({ "name": name, "doc": doc })),
        )
        .await;
        (s, b)
    }

    async fn workbook_count(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbooks WHERE workspace_id = $1")
            .bind(self.ws)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }
}

fn five_cells() -> Value {
    json!([{ "op": "set_range", "r": 0, "c": 0, "inputs": [["1", "2", "3", "4", "5"]] }])
}

#[tokio::test]
async fn duplicate_and_restore_refuse_a_doc_over_a_lowered_max_cells() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, _, b) = f.ops(id, &etag, five_cells()).await; // v2: 5 cells
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = f.restore(id, 1).await; // v3: empty
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_cells": 4 })).await;

    let before = f.version_count(id).await;
    let (s, b) = f.restore(id, 2).await;
    assert_eq!(
        s,
        StatusCode::PAYLOAD_TOO_LARGE,
        "restore 5 cells at 4: {b}"
    );
    assert_eq!(b["code"], "sheet_too_large", "{b}");
    assert_eq!(b["details"]["kind"], "filled", "{b}");
    assert_eq!(b["details"]["limit"], 4, "{b}");
    assert_eq!(b["details"]["would"], 5, "{b}");
    assert_eq!(f.version_count(id).await, before, "nothing written");

    let (id2, etag2) = f.workbook().await;
    f.set(json!({ "max_cells": 5 })).await;
    let (s, _, b) = f.ops(id2, &etag2, five_cells()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_cells": 4 })).await;
    let workbooks = f.workbook_count().await;
    let (s, b) = f.duplicate(id2).await;
    assert_eq!(
        s,
        StatusCode::PAYLOAD_TOO_LARGE,
        "duplicate 5 cells at 4: {b}"
    );
    assert_eq!(b["details"]["kind"], "filled", "{b}");
    assert_eq!(b["details"]["would"], 5, "{b}");
    assert_eq!(f.workbook_count().await, workbooks, "no copy created");

    f.set(json!({ "max_cells": 5 })).await;
    let (s, b) = f.duplicate(id2).await;
    assert_eq!(s, StatusCode::CREATED, "duplicate 5 cells at 5: {b}");
    let (s, b) = f.restore(id, 2).await;
    assert_eq!(s, StatusCode::OK, "restore 5 cells at 5: {b}");
}

#[tokio::test]
async fn duplicate_and_restore_refuse_a_doc_over_a_lowered_max_calc_columns() {
    let f = fixture().await;
    let (s, b, _) = f.create(doc(vec![sheet_tab("s"), data_tab("d", 3)])).await; // v1: 3 calc
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    let (_, etag) = f.get(id).await;
    let (s, b) = f
        .put_doc(id, &etag, doc(vec![sheet_tab("s"), data_tab("d", 0)]))
        .await; // v2: none
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_calc_columns": 2 })).await;

    let before = f.version_count(id).await;
    let (s, b) = f.restore(id, 1).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "restore 3 calc at 2: {b}");
    assert_eq!(b["code"], "invalid_input", "{b}");
    assert_eq!(b["details"]["field"], "tabs[1].calculated", "{b}");
    assert_eq!(f.version_count(id).await, before, "nothing written");

    f.set(json!({ "max_calc_columns": 3 })).await;
    let (s, b, _) = f.create(doc(vec![sheet_tab("s"), data_tab("d", 3)])).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id2: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    f.set(json!({ "max_calc_columns": 2 })).await;
    let workbooks = f.workbook_count().await;
    let (s, b) = f.duplicate(id2).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "duplicate 3 calc at 2: {b}");
    assert_eq!(b["details"]["field"], "tabs[1].calculated", "{b}");
    assert_eq!(f.workbook_count().await, workbooks, "no copy created");

    f.set(json!({ "max_calc_columns": 3 })).await;
    let (s, b) = f.duplicate(id2).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (s, b) = f.restore(id, 1).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn duplicate_and_restore_refuse_a_doc_over_a_lowered_max_sheet_rows() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, _, b) = f.ops(id, &etag, json!([set(20, 0, "row 21")])).await; // v2
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = f.restore(id, 1).await; // v3: empty
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_sheet_rows": 10 })).await;

    let before = f.version_count(id).await;
    let (s, b) = f.restore(id, 2).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "restore row 21 at 10: {b}");
    assert_eq!(b["code"], "invalid_input", "{b}");
    assert_eq!(b["details"]["field"], "tabs[0].content", "{b}");
    assert_eq!(f.version_count(id).await, before, "nothing written");

    let (s, b) = f.restore(id, 3).await; // the current, empty tab copies fine
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_sheet_rows": 21 })).await;
    let (s, b) = f.restore(id, 2).await;
    assert_eq!(s, StatusCode::OK, "restore row 21 at 21: {b}");
    f.set(json!({ "max_sheet_rows": 20 })).await;
    let workbooks = f.workbook_count().await;
    let (s, b) = f.duplicate(id).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "duplicate row 21 at 20: {b}");
    assert_eq!(b["details"]["field"], "tabs[0].content", "{b}");
    assert_eq!(f.workbook_count().await, workbooks, "no copy created");
}

#[tokio::test]
async fn an_oversized_tab_refuses_new_cells_below_its_last_row_but_allows_edits_and_shrinking() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, h, b) = f
        .ops(id, &etag, json!([set(49, 0, "last"), set(30, 0, "old")]))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let etag = etag_of(&h);
    f.set(json!({ "max_sheet_rows": 10 })).await;

    // A new cell past the limit but at or below the old last row (QA S3b).
    let before = f.version_count(id).await;
    let (s, _, b) = f.ops(id, &etag, json!([set(39, 0, "new")])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "new cell at row 40 of 10: {b}");
    assert_eq!(b["code"], "invalid_op", "{b}");
    assert_eq!(b["details"]["index"], 0, "{b}");
    let (s, _, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "set_range", "r": 29, "c": 0, "inputs": [["new"], ["old2"]] }]),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "paste adds a cell at row 30: {b}"
    );
    assert_eq!(f.version_count(id).await, before, "nothing written");

    // Editing an existing cell past the limit still works.
    let (s, h, b) = f.ops(id, &etag, json!([set(30, 0, "edited")])).await;
    assert_eq!(s, StatusCode::OK, "edit existing row 31: {b}");
    let etag = etag_of(&h);
    // Shrinking: delete rows (shifts cells up) and clear.
    let (s, h, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "delete_rows", "at": 0, "count": 5 }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "delete rows shifts cells up: {b}");
    let etag = etag_of(&h);
    let (s, _, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "clear", "range": { "r0": 25, "c0": 0, "r1": 44, "c1": 0 }, "what": "all" }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "clear: {b}");
}

#[tokio::test]
async fn the_two_sheet_too_large_variants_name_their_kind() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, _, b) = f
        .ops(
            id,
            &etag,
            json!([{ "op": "clear", "range": { "r0": 0, "c0": 0, "r1": 1000, "c1": 99 }, "what": "all" }]),
        )
        .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["code"], "sheet_too_large", "{b}");
    assert_eq!(b["details"]["kind"], "touched", "{b}");
    assert_eq!(b["details"]["limit"], 100_000, "{b}");
    assert_eq!(b["details"]["would"], 100_100, "{b}");

    f.set(json!({ "max_cells": 4 })).await;
    let (s, _, b) = f.ops(id, &etag, five_cells()).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["details"]["kind"], "filled", "{b}");
}

#[tokio::test]
async fn a_lowered_max_calc_columns_blocks_only_saves_that_grow_or_rewrite_calc_columns() {
    let f = fixture().await;
    let (s, b, _) = f.create(doc(vec![sheet_tab("s"), data_tab("d", 3)])).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    f.set(json!({ "max_calc_columns": 1 })).await;

    // Workbook rename with the same doc.
    let (_, etag) = f.get(id).await;
    let (s, b) = f
        .put_named(
            id,
            &etag,
            "Renamed",
            doc(vec![sheet_tab("s"), data_tab("d", 3)]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "workbook rename at 3 of 1: {b}");

    // Tab rename and a calc column renamed (formulas unchanged).
    let (_, etag) = f.get(id).await;
    let mut tab = data_tab("d", 3);
    tab["name"] = json!("Orders 2");
    tab["calculated"][0]["name"] = json!("Margin");
    let (s, b) = f.put_doc(id, &etag, doc(vec![sheet_tab("s"), tab])).await;
    assert_eq!(s, StatusCode::OK, "tab rename at 3 of 1: {b}");

    // Adding one, or rewriting a formula while still over, is refused.
    let (_, etag) = f.get(id).await;
    let (s, b) = f
        .put_doc(id, &etag, doc(vec![sheet_tab("s"), data_tab("d", 4)]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "4 of 1: {b}");
    assert_eq!(b["details"]["field"], "tabs[1].calculated", "{b}");
    let mut tab = data_tab("d", 3);
    tab["calculated"][1]["formula"] = json!("=2");
    let (s, b) = f.put_doc(id, &etag, doc(vec![sheet_tab("s"), tab])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "formula change at 3 of 1: {b}");
    assert_eq!(b["details"]["field"], "tabs[1].calculated", "{b}");

    // Reducing the count passes even if still over and a formula changes.
    let mut tab = data_tab("d", 2);
    tab["calculated"][0]["formula"] = json!("=5");
    let (s, b) = f.put_doc(id, &etag, doc(vec![sheet_tab("s"), tab])).await;
    assert_eq!(s, StatusCode::OK, "3 -> 2 of 1: {b}");

    // A new data tab over the limit has no previous count to keep.
    let (_, etag) = f.get(id).await;
    let mut kept = data_tab("d", 2);
    kept["calculated"][0]["formula"] = json!("=5");
    let (s, b) = f
        .put_doc(id, &etag, doc(vec![sheet_tab("s"), kept, data_tab("e", 2)]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "new tab with 2 of 1: {b}");
    assert_eq!(b["details"]["field"], "tabs[2].calculated", "{b}");
}

// ── B9 QA follow-up: PUT over a lowered max_cells, duplicated sheet tabs ─────

/// The stored doc with sheet tab `s` copied as a new tab `s2` (same content ref).
fn with_tab_copy(stored: &Value) -> Value {
    let mut d = stored["doc"].clone();
    let mut copy = d["tabs"][0].clone();
    assert_eq!(copy["key"], "s", "{d}");
    copy["key"] = json!("s2");
    copy["name"] = json!("Plan copy");
    d["tabs"].as_array_mut().unwrap().push(copy);
    d
}

#[tokio::test]
async fn a_put_over_a_lowered_max_cells_passes_unless_it_adds_filled_cells() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, _, b) = f.ops(id, &etag, five_cells()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_cells": 4 })).await;

    let (stored, etag) = f.get(id).await;
    let (s, b) = f
        .put_named(id, &etag, "Renamed", stored["doc"].clone())
        .await;
    assert_eq!(s, StatusCode::OK, "rename at 5 of 4 cells: {b}");

    let (stored, etag) = f.get(id).await;
    let before = f.version_count(id).await;
    let (s, b) = f.put_doc(id, &etag, with_tab_copy(&stored)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "tab copy 10 of 4: {b}");
    assert_eq!(b["details"]["kind"], "filled", "{b}");
    assert_eq!(b["details"]["would"], 10, "{b}");
    assert_eq!(f.version_count(id).await, before, "nothing written");
}

#[tokio::test]
async fn a_put_copying_a_sheet_tab_is_held_to_max_cells_at_its_boundary() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, _, b) = f.ops(id, &etag, five_cells()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_cells": 9 })).await;
    let (stored, etag) = f.get(id).await;
    let (s, b) = f.put_doc(id, &etag, with_tab_copy(&stored)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "tab copy 10 of 9: {b}");
    assert_eq!(b["details"]["limit"], 9, "{b}");

    f.set(json!({ "max_cells": 10 })).await;
    let (s, b) = f.put_doc(id, &etag, with_tab_copy(&stored)).await;
    assert_eq!(s, StatusCode::OK, "tab copy 10 of 10: {b}");
}

#[tokio::test]
async fn a_put_copying_a_sheet_tab_past_a_lowered_max_sheet_rows_is_refused() {
    let f = fixture().await;
    let (id, etag) = f.workbook().await;
    let (s, _, b) = f.ops(id, &etag, json!([set(20, 0, "row 21")])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    f.set(json!({ "max_sheet_rows": 20 })).await;

    // The oversized tab itself may still be saved (renamed) as it is.
    let (stored, etag) = f.get(id).await;
    let (s, b) = f
        .put_named(id, &etag, "Renamed", stored["doc"].clone())
        .await;
    assert_eq!(s, StatusCode::OK, "rename with row 21 of 20: {b}");

    let (stored, etag) = f.get(id).await;
    let before = f.version_count(id).await;
    let (s, b) = f.put_doc(id, &etag, with_tab_copy(&stored)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "copy with row 21 of 20: {b}");
    assert_eq!(b["code"], "invalid_input", "{b}");
    assert_eq!(b["details"]["field"], "tabs[2].content", "{b}");
    assert_eq!(f.version_count(id).await, before, "nothing written");

    f.set(json!({ "max_sheet_rows": 21 })).await;
    let (s, b) = f.put_doc(id, &etag, with_tab_copy(&stored)).await;
    assert_eq!(s, StatusCode::OK, "copy with row 21 of 21: {b}");
}
