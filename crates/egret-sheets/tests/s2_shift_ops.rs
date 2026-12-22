//! B8 — reference-shifting ops and fill series (S2 spec §6.3, S2-9) through `POST …/cells`, and
//! the tab-rename rewrite on PUT. DB-gated on `egret_test`; builds a real `CedarPdp`.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_metastore::Db;
use egret_sheets::sheet::content::{parse_ref, Grid, SheetContent};
use egret_sheets::sheet::SheetService;
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    db: Db,
    app: Router,
    slug: String,
    owner_tok: String,
    _audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
}

async fn fixture() -> Fixture {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("insert user");
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets B8', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(ws)
    .bind(owner)
    .execute(&db.pool)
    .await
    .expect("add member");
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
        sheets: SheetService::default(),
        ..SheetsApiState::default()
    };
    let owner_tok = sessions
        .create(egret_core::ids::UserId(owner), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token;
    Fixture {
        db,
        app: sheets_app(st),
        slug,
        owner_tok,
        _audit_rx: Arc::new(Mutex::new(rx)),
    }
}

fn tab(key: &str, name: &str, kind: &str) -> Value {
    let mut t = json!({
        "key": key, "name": name, "kind": kind,
        "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": []
    });
    if kind == "data" {
        t["source"] = json!({
            "type": "table", "database_id": "00000000-0000-0000-0000-000000000001",
            "catalog": "iceberg", "schema": "sales", "table": "orders"
        });
    }
    t
}

fn doc(tabs: Vec<Value>) -> Value {
    json!({ "schema": 1, "tabs": tabs, "active_tab": "in" })
}

/// Inputs (`in`) and Summary (`sum`) sheet tabs plus the data tab Orders (`d`).
fn base_tabs() -> Vec<Value> {
    vec![
        tab("in", "Inputs", "sheet"),
        tab("sum", "Summary", "sheet"),
        tab("d", "Orders", "data"),
    ]
}

async fn send(
    f: &Fixture,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("Cookie", format!("egret_session={}", f.owner_tok));
    if !body.is_null() {
        req = req.header("Content-Type", "application/json");
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let bytes = if body.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(&body).unwrap()
    };
    let resp = f
        .app
        .clone()
        .oneshot(req.body(Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let h = resp.headers().clone();
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    (status, h, json)
}

struct Wb {
    id: Uuid,
    etag: String,
}

async fn create(f: &Fixture) -> Wb {
    let (s, _, b) = send(
        f,
        "POST",
        &format!("/v1/ws/{}/sheets", f.slug),
        &[],
        json!({ "name": "Shift", "doc": doc(base_tabs()) }),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create: {b}");
    let id = b["id"].as_str().unwrap().parse().unwrap();
    let (_, etag) = get(f, id).await;
    Wb { id, etag }
}

async fn get(f: &Fixture, id: Uuid) -> (Value, String) {
    let (s, h, b) = send(
        f,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        &[],
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "get: {b}");
    (b, h["etag"].to_str().unwrap().to_string())
}

/// Apply ops on `tab`; panics unless 200. Moves the ETag on.
async fn ops(f: &Fixture, wb: &mut Wb, tab: &str, list: Value) -> Value {
    let (s, b) = try_ops(f, wb, tab, list).await;
    assert_eq!(s, StatusCode::OK, "ops: {b}");
    b
}

async fn try_ops(f: &Fixture, wb: &mut Wb, tab: &str, list: Value) -> (StatusCode, Value) {
    let (s, h, b) = send(
        f,
        "POST",
        &format!("/v1/ws/{}/sheets/{}/tabs/{tab}/cells", f.slug, wb.id),
        &[("If-Match", &wb.etag)],
        json!({ "ops": list }),
    )
    .await;
    if s == StatusCode::OK {
        wb.etag = h["etag"].to_str().unwrap().to_string();
    }
    (s, b)
}

/// Content refs of every sheet tab, in doc order.
async fn refs(f: &Fixture, wb: &Wb) -> Vec<String> {
    let (b, _) = get(f, wb.id).await;
    b["doc"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["content"].as_str().map(str::to_string))
        .collect()
}

async fn grid(f: &Fixture, wb: &Wb, key: &str) -> Grid {
    let (b, _) = get(f, wb.id).await;
    let r = b["doc"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == key)
        .and_then(|t| t["content"].as_str())
        .expect("content ref")
        .to_string();
    let hash = parse_ref(&r).unwrap();
    let c: Value = sqlx::query_scalar(
        "SELECT content FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = $2",
    )
    .bind(wb.id)
    .bind(hash.as_slice())
    .fetch_one(&f.db.pool)
    .await
    .expect("stored content");
    let c: SheetContent = serde_json::from_value(c).unwrap();
    Grid::from_content(&c).unwrap()
}

fn input(g: &Grid, r: u32, c: u32) -> &str {
    g.cells.get(&(r, c)).map_or("", |x| x.input.as_str())
}

fn bold(g: &Grid, r: u32, c: u32) -> bool {
    g.cells.get(&(r, c)).is_some_and(|x| x.style.b)
}

fn set(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

/// Apply `list`, undo it with its `inverse` (every content ref is back), then redo it.
async fn checked(f: &Fixture, wb: &mut Wb, tab: &str, list: Value) {
    let before = refs(f, wb).await;
    let b = ops(f, wb, tab, list.clone()).await;
    let after = refs(f, wb).await;
    let inverse = b["inverse"].clone();
    ops(f, wb, tab, inverse.clone()).await;
    assert_eq!(
        refs(f, wb).await,
        before,
        "inverse {inverse} restores the hashes"
    );
    ops(f, wb, tab, list).await;
    assert_eq!(refs(f, wb).await, after, "redo gives the same hashes");
}

// ── copy ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn copy_shifts_relative_parts_keeps_dollar_parts_and_tiles_a_larger_dst() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(&f, &mut wb, "in", json!([set(0, 1, "=A1+$A$1+A$2+$A2")])).await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "copy", "src": { "tab": "in", "range": range(0, 1, 0, 1) },
                 "dst": range(2, 2, 3, 3), "mode": "all" }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 2, 2), "=B3+$A$1+B$2+$A4");
    assert_eq!(input(&g, 2, 3), "=C3+$A$1+C$2+$A4");
    assert_eq!(input(&g, 3, 2), "=B4+$A$1+B$2+$A5");
    assert_eq!(input(&g, 3, 3), "=C4+$A$1+C$2+$A5");
}

#[tokio::test]
async fn copy_values_pastes_results_and_formulas_keeps_the_dst_style() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([set(0, 0, "4"), set(0, 1, "=A1*10"),
               { "op": "format", "range": range(1, 2, 1, 2), "style": { "b": true } }]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "copy", "src": { "tab": "in", "range": range(0, 1, 0, 1) },
                 "dst": range(0, 2, 0, 2), "mode": "values" }]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "copy", "src": { "tab": "in", "range": range(0, 1, 0, 1) },
                 "dst": range(1, 2, 1, 2), "mode": "formulas" }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 0, 2), "40", "values mode pastes the result");
    assert_eq!(input(&g, 1, 2), "=B2*10");
    assert!(
        bold(&g, 1, 2),
        "formulas mode keeps the destination's style"
    );
}

#[tokio::test]
async fn copy_across_tabs_keeps_the_other_tab_part() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(&f, &mut wb, "in", json!([set(0, 1, "=Summary!A1+A1")])).await;
    checked(
        &f,
        &mut wb,
        "sum",
        json!([{ "op": "copy", "src": { "tab": "in", "range": range(0, 1, 0, 1) },
                 "dst": range(1, 1, 1, 1), "mode": "all" }]),
    )
    .await;
    assert_eq!(input(&grid(&f, &wb, "sum").await, 1, 1), "=Summary!A2+A2");
}

#[tokio::test]
async fn a_shift_past_row_100000_or_column_zz_is_ref_error() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([set(0, 0, "=A2+$B$1"), set(0, 1, "=C1")]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([
            { "op": "copy", "src": { "tab": "in", "range": range(0, 0, 0, 0) },
              "dst": range(99_999, 0, 99_999, 0), "mode": "all" },
            { "op": "copy", "src": { "tab": "in", "range": range(0, 1, 0, 1) },
              "dst": range(0, 701, 0, 701), "mode": "all" }
        ]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 99_999, 0), "=#REF!+$B$1");
    assert_eq!(input(&g, 0, 701), "=#REF!");
}

// ── set_all ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn set_all_adjusts_relative_refs_from_the_top_left() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "set_all", "range": range(0, 0, 1, 1), "input": "=C1+$C$1+C$1" }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 0, 0), "=C1+$C$1+C$1");
    assert_eq!(input(&g, 0, 1), "=D1+$C$1+D$1");
    assert_eq!(input(&g, 1, 0), "=C2+$C$1+C$1");
    assert_eq!(input(&g, 1, 1), "=D2+$C$1+D$1");
}

// ── move ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn move_rewrites_dependents_to_the_new_place_and_leaves_the_source_empty() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([set(0, 0, "5"), set(0, 1, "=A1+1"),
               { "op": "format", "range": range(0, 0, 0, 0), "style": { "b": true } },
               { "tab": "sum", "op": "set", "r": 0, "c": 0, "input": "=Inputs!A1*2" }]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "move", "src": { "tab": "in", "range": range(0, 0, 0, 0) },
                 "dst": { "r": 2, "c": 2 } }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 0, 0), "", "the source is empty");
    assert!(!bold(&g, 0, 0), "and has no style left");
    assert_eq!(input(&g, 2, 2), "5");
    assert!(bold(&g, 2, 2), "the style moves with the cell");
    assert_eq!(input(&g, 0, 1), "=C3+1", "a dependent on the same tab");
    assert_eq!(
        input(&grid(&f, &wb, "sum").await, 0, 0),
        "=Inputs!C3*2",
        "a dependent on another tab"
    );
}

#[tokio::test]
async fn move_to_another_tab_qualifies_refs_and_follows_dependents() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([set(0, 0, "5"), set(1, 0, "=A1+B9"), set(0, 1, "=A2")]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "sum",
        json!([{ "op": "move", "src": { "tab": "in", "range": range(0, 0, 1, 0) },
                 "dst": { "r": 0, "c": 3 } }]),
    )
    .await;
    let s = grid(&f, &wb, "sum").await;
    assert_eq!(input(&s, 0, 3), "5");
    assert_eq!(input(&s, 1, 3), "=Summary!D1+Inputs!B9");
    assert_eq!(input(&grid(&f, &wb, "in").await, 0, 1), "=Summary!D2");
}

// ── insert / delete ─────────────────────────────────────────────────────────

#[tokio::test]
async fn insert_rows_moves_cells_and_shifts_refs_on_every_tab() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([set(0, 0, "1"), set(1, 0, "2"), set(2, 0, "=SUM(A1:A2)"), set(0, 1, "=A2"),
               { "tab": "sum", "op": "set", "r": 0, "c": 0, "input": "=Inputs!A2+A2" }]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "insert_rows", "at": 1, "count": 1 }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 1, 0), "");
    assert_eq!(input(&g, 2, 0), "2");
    assert_eq!(input(&g, 3, 0), "=SUM(A1:A3)", "the range grows");
    assert_eq!(input(&g, 0, 1), "=A3");
    assert_eq!(
        input(&grid(&f, &wb, "sum").await, 0, 0),
        "=Inputs!A3+A2",
        "refs to Summary itself stay"
    );
}

#[tokio::test]
async fn delete_rows_turns_refs_into_ref_errors_and_its_inverse_restores_styles() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([set(0, 0, "1"), set(1, 0, "2"), set(2, 0, "3"),
               set(0, 1, "=A2"), set(1, 1, "=SUM(A1:A3)"),
               { "op": "format", "range": range(1, 0, 1, 3), "style": { "b": true, "num_fmt": "0.00" } },
               { "op": "resize", "rows": { "1": 40 } },
               { "tab": "sum", "op": "set", "r": 0, "c": 0, "input": "=Inputs!A3" }]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "delete_rows", "at": 1, "count": 1 }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 0, 1), "=#REF!");
    assert_eq!(input(&g, 1, 0), "3");
    assert_eq!(input(&g, 1, 1), "", "the deleted row's cells are gone");
    assert!(!bold(&g, 1, 0), "and its styles");
    assert_eq!(input(&g, 0, 0), "1");
    assert_eq!(
        input(&grid(&f, &wb, "sum").await, 0, 0),
        "=Inputs!A2",
        "a ref below the deleted row moves up"
    );
}

#[tokio::test]
async fn insert_and_delete_cols_shift_refs_and_ranges_shrink() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([
            set(0, 0, "1"),
            set(0, 1, "2"),
            set(0, 2, "3"),
            set(1, 0, "=SUM(A1:C1)+$C$1+B1")
        ]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "insert_cols", "at": 1, "count": 2 }]),
    )
    .await;
    assert_eq!(
        input(&grid(&f, &wb, "in").await, 1, 0),
        "=SUM(A1:E1)+$E$1+D1"
    );
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "delete_cols", "at": 3, "count": 1 }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 1, 0), "=SUM(A1:D1)+$D$1+#REF!");
    assert_eq!(input(&g, 0, 3), "3");
}

#[tokio::test]
async fn insert_rows_that_would_push_filled_cells_off_the_sheet_is_invalid() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(&f, &mut wb, "in", json!([set(99_999, 0, "last")])).await;
    let (s, b) = try_ops(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "insert_rows", "at": 0, "count": 1 }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op");
    assert_eq!(b["details"]["index"], 0);
}

// ── fill and series ─────────────────────────────────────────────────────────

async fn fill_down(f: &Fixture, wb: &mut Wb, seed: &[&str], to: u32, series: bool) -> Vec<String> {
    let mut list: Vec<Value> = seed
        .iter()
        .enumerate()
        .map(|(r, v)| set(r as u32, 4, v))
        .collect();
    list.push(json!({ "op": "clear", "range": range(seed.len() as u32, 4, 40, 4), "what": "all" }));
    ops(f, wb, "in", Value::Array(list)).await;
    checked(
        f,
        wb,
        "in",
        json!([{ "op": "fill", "src": range(0, 4, seed.len() as u32 - 1, 4),
                 "dst": range(0, 4, to, 4), "series": series }]),
    )
    .await;
    let g = grid(f, wb, "in").await;
    (seed.len() as u32..=to)
        .map(|r| input(&g, r, 4).to_string())
        .collect()
}

#[tokio::test]
async fn fill_series_rules() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    let w = &mut wb;
    assert_eq!(
        fill_down(&f, w, &["1"], 2, false).await,
        ["1", "1"],
        "one number copies"
    );
    assert_eq!(
        fill_down(&f, w, &["1"], 2, true).await,
        ["2", "3"],
        "Ctrl counts up"
    );
    assert_eq!(fill_down(&f, w, &["1", "3"], 3, false).await, ["5", "7"]);
    assert_eq!(
        fill_down(&f, w, &["0.5", "1"], 3, false).await,
        ["1.5", "2"]
    );
    assert_eq!(
        fill_down(&f, w, &["2026-01-30"], 2, false).await,
        ["2026-01-31", "2026-02-01"],
        "dates by day"
    );
    assert_eq!(
        fill_down(&f, w, &["Sat"], 2, false).await,
        ["Sun", "Mon"],
        "weekdays wrap"
    );
    assert_eq!(fill_down(&f, w, &["Monday"], 1, false).await, ["Tuesday"]);
    assert_eq!(
        fill_down(&f, w, &["November"], 2, false).await,
        ["December", "January"]
    );
    assert_eq!(fill_down(&f, w, &["Jan"], 1, false).await, ["Feb"]);
    assert_eq!(
        fill_down(&f, w, &["Item1"], 2, false).await,
        ["Item2", "Item3"]
    );
    assert_eq!(fill_down(&f, w, &["Item09"], 1, false).await, ["Item10"]);
    assert_eq!(
        fill_down(&f, w, &["Q3"], 3, false).await,
        ["Q4", "Q1", "Q2"],
        "quarters wrap at Q4"
    );
    assert_eq!(
        fill_down(&f, w, &["a", "b"], 3, false).await,
        ["a", "b"],
        "text repeats"
    );
    assert_eq!(
        fill_down(&f, w, &["=D1*2"], 2, false).await,
        ["=D2*2", "=D3*2"],
        "formulas shift"
    );
}

#[tokio::test]
async fn fill_right_up_and_dragging_back_inside_clears() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "in",
        json!([set(5, 1, "Mon"), set(5, 2, "=B5"), set(6, 1, "2"), set(7, 1, "3"),
               { "op": "format", "range": range(5, 1, 5, 1), "style": { "b": true } }]),
    )
    .await;
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "fill", "src": range(5, 1, 5, 1), "dst": range(5, 1, 5, 2), "series": false }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 5, 2), "Tue", "fill right overwrites");
    assert!(bold(&g, 5, 2), "and copies the style");
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "fill", "src": range(6, 1, 7, 1), "dst": range(3, 1, 7, 1), "series": false }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(
        input(&g, 5, 1),
        "1",
        "fill up continues the trend backwards"
    );
    assert_eq!(input(&g, 4, 1), "0");
    assert_eq!(input(&g, 3, 1), "-1");
    checked(
        &f,
        &mut wb,
        "in",
        json!([{ "op": "fill", "src": range(3, 1, 7, 1), "dst": range(3, 1, 4, 1), "series": false }]),
    )
    .await;
    let g = grid(&f, &wb, "in").await;
    assert_eq!(input(&g, 3, 1), "-1");
    assert_eq!(input(&g, 4, 1), "0");
    assert_eq!(input(&g, 5, 1), "", "dragging back inside clears the rest");
    assert_eq!(input(&g, 7, 1), "");
}

// ── tab rename ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn renaming_a_tab_rewrites_formulas_in_every_sheet_content() {
    let f = fixture().await;
    let mut wb = create(&f).await;
    ops(
        &f,
        &mut wb,
        "sum",
        json!([set(0, 0, "=Inputs!A1+'Inputs'!B1+inputs!C1"),
               set(1, 0, "=SUM(Orders[Revenue])+\"Inputs!A1\""),
               { "tab": "in", "op": "set", "r": 0, "c": 0, "input": "=Summary!A1" }]),
    )
    .await;
    let before = refs(&f, &wb).await;
    let mut tabs = base_tabs();
    tabs[0]["name"] = json!("Q1 plan");
    tabs[2]["name"] = json!("Sales 2026");
    let (b, _) = get(&f, wb.id).await;
    for (t, stored) in tabs.iter_mut().zip(b["doc"]["tabs"].as_array().unwrap()) {
        if let Some(c) = stored.get("content") {
            t["content"] = c.clone();
        }
    }
    let (s, h, b) = send(
        &f,
        "PUT",
        &format!("/v1/ws/{}/sheets/{}", f.slug, wb.id),
        &[("If-Match", &wb.etag)],
        json!({ "doc": doc(tabs) }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "rename: {b}");
    wb.etag = h["etag"].to_str().unwrap().to_string();
    let after = refs(&f, &wb).await;
    assert_eq!(after[0], before[0], "Inputs has no ref to a renamed tab");
    assert_ne!(after[1], before[1], "Summary's content gets a new hash");
    let s = grid(&f, &wb, "sum").await;
    assert_eq!(input(&s, 0, 0), "='Q1 plan'!A1+'Q1 plan'!B1+'Q1 plan'!C1");
    assert_eq!(
        input(&s, 1, 0),
        "=SUM('Sales 2026'[Revenue])+\"Inputs!A1\"",
        "data-tab refs follow; text in strings does not"
    );
}
