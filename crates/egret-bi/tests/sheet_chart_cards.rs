//! S3 B7 — dashboard `sheet_chart` tiles (spec §6.6, decisions O3 and O6): add a tile, validate it
//! on save, run it as the dashboard viewer. DB-gated like the other dashboard route tests; the
//! workbook side is a fake `SheetChartPort` (the real one is `egret-sheets`, tested in
//! `s3_port.rs`), so what is pinned here is `egret-bi`'s own rules: who may add, what the card
//! looks like, what a save accepts, what the viewer gets and with which identity.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Extension;
use egret_analytics_api::bi::SheetChartInfo;
use egret_analytics_api::{SheetChartError, SheetChartPort, SheetChartRun};
use egret_bi::{
    dashboard_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, SavedQueryRepo, SchemaService,
};
use egret_core::{ColumnMeta, WorkspaceContext};
use egret_metastore::Db;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use uuid::Uuid;

/// Test stub: object-scope tests use non-delegated DBs, so mint is never called.
struct NoMinter;
#[async_trait::async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for NoMinter {
    async fn mint(
        &self,
        _user: uuid::Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Err(egret_analytics_api::engine_token::BrokerError::NoRefreshToken)
    }
}

fn build_state(
    db: Db,
    pdp: Arc<dyn egret_core::authz::Pdp>,
    audit: egret_audit::AuditSink,
) -> BiState {
    BiState {
        db: db.clone(),
        users: egret_auth::users::UserRepo::new(db.clone()),
        engine_minter: Arc::new(NoMinter),
        saved: SavedQueryRepo::new(db.clone()),
        schema: SchemaService::new(),
        databases: egret_query::DatabaseRepo::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
            egret_secrets::WorkspaceSecretStore::new(
                db.clone(),
                egret_secrets::SecretStore::new(db.clone(), None),
            ),
        ),
        sessions: egret_auth::session::SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        charts: ChartRepo::new(db.clone()),
        datasets: DatasetRepo::new(db.clone()),
        dashboards: DashboardRepo::new(db.clone()),
        folders: egret_bi::folder::FolderRepo::new(db),
        audit,
    }
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn session_for(sessions: &egret_auth::session::SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Check {
        user: Uuid,
        workbook: Uuid,
        tab: String,
    },
    Run {
        user: Uuid,
        dashboard: Uuid,
        workbook: Uuid,
        tab: String,
    },
}

/// Answers per workbook id: `foreign` ids are another workspace's (NotFound), `gone` ones are
/// removed, `forbidden` ones the caller may not read; a tab named `pivot` is not a chart.
#[derive(Default)]
struct FakePort {
    seen: Mutex<Vec<Seen>>,
    foreign: Mutex<HashSet<Uuid>>,
    gone: Mutex<HashSet<Uuid>>,
    forbidden: Mutex<HashSet<Uuid>>,
    /// Workbooks whose chart needs more memory than the engine allows.
    heavy: Mutex<HashSet<Uuid>>,
}

impl FakePort {
    fn log(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    fn runs(&self) -> Vec<Seen> {
        self.log()
            .into_iter()
            .filter(|s| matches!(s, Seen::Run { .. }))
            .collect()
    }
}

#[async_trait::async_trait]
impl SheetChartPort for FakePort {
    async fn check(
        &self,
        ctx: &WorkspaceContext,
        workbook_id: Uuid,
        tab_key: &str,
    ) -> Result<(), SheetChartError> {
        self.seen.lock().unwrap().push(Seen::Check {
            user: ctx.principal.user_id.0,
            workbook: workbook_id,
            tab: tab_key.into(),
        });
        if self.foreign.lock().unwrap().contains(&workbook_id) {
            return Err(SheetChartError::NotFound);
        }
        if self.forbidden.lock().unwrap().contains(&workbook_id) {
            return Err(SheetChartError::Forbidden);
        }
        if self.gone.lock().unwrap().contains(&workbook_id) {
            return Err(SheetChartError::Gone {
                workbook: Some("Sales plan".into()),
            });
        }
        match tab_key {
            "pivot" => Err(SheetChartError::NotAChart),
            "missing" => Err(SheetChartError::NotFound),
            _ => Ok(()),
        }
    }

    async fn run(
        &self,
        ctx: &WorkspaceContext,
        dashboard_id: Uuid,
        workbook_id: Uuid,
        tab_key: &str,
    ) -> Result<SheetChartRun, SheetChartError> {
        let user = ctx.principal.user_id.0;
        self.seen.lock().unwrap().push(Seen::Run {
            user,
            dashboard: dashboard_id,
            workbook: workbook_id,
            tab: tab_key.into(),
        });
        if self.gone.lock().unwrap().contains(&workbook_id) {
            return Err(SheetChartError::Gone {
                workbook: Some("Sales plan".into()),
            });
        }
        if self.forbidden.lock().unwrap().contains(&workbook_id) {
            return Err(SheetChartError::Forbidden);
        }
        if self.heavy.lock().unwrap().contains(&workbook_id) {
            return Err(SheetChartError::TooHeavy);
        }
        // The rows are the viewer's: they carry the id of whoever the port was run as.
        Ok(SheetChartRun {
            columns: vec![
                ColumnMeta {
                    name: "region".into(),
                    ty: "varchar".into(),
                },
                ColumnMeta {
                    name: "sum:amount".into(),
                    ty: "decimal(38,2)".into(),
                },
            ],
            rows: vec![vec![json!("north"), json!(user.to_string())]],
            info: SheetChartInfo {
                workbook_id,
                workbook_name: Some("Sales plan".into()),
                tab_name: Some("Revenue".into()),
                viz_type: "bar".into(),
                params: json!({ "version": 2, "spec": { "metrics": ["sum:amount"] } }),
            },
        })
    }
}

struct Fx {
    db: Db,
    st: BiState,
    app: axum::Router,
    slug: String,
    port: Arc<FakePort>,
    owner: Uuid,
    editor: Uuid,
    editor_tok: String,
    viewer: Uuid,
    viewer_tok: String,
    other: Uuid,
    other_tok: String,
    ws: Uuid,
    dash: Uuid,
    audit_rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>>,
}

async fn fx_with_port(wire_port: bool) -> Fx {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner = seed_user(&db).await;
    let editor = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let other = seed_user(&db).await;
    let slug = format!("sc-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) VALUES ($1, 'Sheet charts', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    for (u, role) in [(editor, "ws_editor"), (viewer, "ws_viewer")] {
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
             SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r WHERE r.scope = 'workspace' AND r.name = $3",
        )
        .bind(ws)
        .bind(u)
        .bind(role)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let (audit, rx) = egret_audit::AuditSink::new(256);
    let st = build_state(db.clone(), pdp, audit);
    let dash = st
        .dashboards
        .create(ws, "Board", "", Some(owner))
        .await
        .unwrap()
        .id;
    let port = Arc::new(FakePort::default());
    let mut app = dashboard_router().with_state(st.clone());
    if wire_port {
        let p: Arc<dyn SheetChartPort> = port.clone();
        app = app.layer(Extension(p));
    }
    Fx {
        editor_tok: session_for(&st.sessions, editor).await,
        viewer_tok: session_for(&st.sessions, viewer).await,
        other_tok: session_for(&st.sessions, other).await,
        db,
        st,
        app,
        slug,
        port,
        owner,
        editor,
        viewer,
        other,
        ws,
        dash,
        audit_rx: tokio::sync::Mutex::new(rx),
    }
}

async fn fx() -> Fx {
    fx_with_port(true).await
}

impl Fx {
    async fn send(
        &self,
        method: &str,
        path: &str,
        tok: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/ws/{}{path}", self.slug));
        if let Some(t) = tok {
            req = req.header("Cookie", format!("egret_session={t}"));
        }
        let body = match body {
            Some(b) => {
                req = req.header("Content-Type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn add(&self, tok: Option<&str>, wb: Uuid, tab: &str) -> (StatusCode, Value) {
        self.send(
            "POST",
            &format!("/dashboards/{}/cards/sheet-chart", self.dash),
            tok,
            Some(json!({ "workbook_id": wb, "tab_key": tab })),
        )
        .await
    }

    /// A `sheet_chart` card straight into the table, as a save would leave it.
    async fn seed_tile(&self, wb: Uuid, tab: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO analytics.dashboard_cards \
             (dashboard_id, chart_id, card_type, grid_col, grid_row, size_x, size_y, options, ordinal) \
             VALUES ($1, NULL, 'sheet_chart', 0, 0, 6, 4, $2, 0) RETURNING id",
        )
        .bind(self.dash)
        .bind(json!({ "workbook_id": wb, "tab_key": tab }))
        .fetch_one(&self.db.pool)
        .await
        .unwrap()
    }

    async fn tile_data(&self, tok: &str, card: Uuid, body: Option<Value>) -> (StatusCode, Value) {
        self.send(
            "POST",
            &format!("/dashboards/{}/cards/{card}/data", self.dash),
            Some(tok),
            body,
        )
        .await
    }

    async fn put_layout(&self, tok: &str, cards: Value) -> (StatusCode, Value) {
        self.send(
            "PUT",
            &format!("/dashboards/{}", self.dash),
            Some(tok),
            Some(
                json!({ "name": "Board", "description": "", "parameters": [], "width": "fixed",
                         "tabs": [], "cards": cards }),
            ),
        )
        .await
    }

    async fn audit(&self) -> Vec<egret_audit::AuditEvent> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }

    async fn grant_viewer_on_dashboard(&self, user: Uuid) {
        self.grant_viewer_on(user, self.dash).await;
    }

    async fn grant_viewer_on(&self, user: Uuid, dash: Uuid) {
        let role: Uuid = sqlx::query_scalar(
            "SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_viewer'",
        )
        .fetch_one(&self.db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, object_type, scope_id, granted_by) \
             VALUES ('user', $1, $2, 'object', 'dashboard', $3, $4)",
        )
        .bind(user)
        .bind(role)
        .bind(dash)
        .bind(self.owner)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }
}

fn tile_card(wb: Uuid, tab: &str) -> Value {
    json!({ "card_type": "sheet_chart", "chart_id": null, "grid_col": 0, "grid_row": 0,
            "size_x": 6, "size_y": 4, "options": { "workbook_id": wb, "tab_key": tab },
            "tab_index": null })
}

// ── add a tile ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn an_editor_adds_a_chart_tab_as_a_tile_below_the_last_card() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO analytics.dashboard_cards (dashboard_id, card_type, grid_col, grid_row, size_x, size_y, options, ordinal) \
         VALUES ($1, 'text', 0, 0, 12, 3, '{}'::jsonb, 0)",
    )
    .bind(f.dash)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (s, v) = f.add(Some(&f.editor_tok), wb, "revenue").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["card_type"], "sheet_chart");
    assert_eq!(v["chart_id"], Value::Null);
    assert_eq!(
        v["options"],
        json!({ "workbook_id": wb, "tab_key": "revenue" })
    );
    assert_eq!(
        (v["size_x"].as_i64(), v["size_y"].as_i64()),
        (Some(6), Some(4))
    );
    assert_eq!(
        (v["grid_col"].as_i64(), v["grid_row"].as_i64()),
        (Some(0), Some(3)),
        "below the text card"
    );
    // Persisted, and the port was asked as the editor.
    let cards = f.st.dashboards.cards(f.dash).await.unwrap();
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[1].card_type, "sheet_chart");
    assert_eq!(cards[1].chart_id, None);
    assert_eq!(
        f.port.log(),
        vec![Seen::Check {
            user: f.editor,
            workbook: wb,
            tab: "revenue".into()
        }]
    );
}

#[tokio::test]
async fn adding_a_tile_is_audited_on_the_workbook_without_values() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    f.audit().await;
    let (s, _) = f.add(Some(&f.editor_tok), wb, "revenue").await;
    assert_eq!(s, StatusCode::CREATED);
    let adds: Vec<_> = f
        .audit()
        .await
        .into_iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation {
                action,
                actor,
                resource_type,
                resource_id,
                detail,
                ..
            } if action == "sheet.dashboard_add" => {
                Some((actor, resource_type, resource_id, detail))
            }
            _ => None,
        })
        .collect();
    assert_eq!(adds.len(), 1);
    let (actor, rtype, rid, detail) = &adds[0];
    assert_eq!(*actor, Some(f.editor));
    assert_eq!(rtype, "sheet");
    assert_eq!(rid.as_deref(), Some(wb.to_string().as_str()));
    assert_eq!(detail["tab"], "revenue");
    assert_eq!(detail["dashboard_id"], json!(f.dash));
}

#[tokio::test]
async fn a_dashboard_reader_cannot_add_and_the_workbook_is_never_asked() {
    let f = fx().await;
    let (s, _) = f.add(Some(&f.viewer_tok), Uuid::new_v4(), "revenue").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(
        f.port.log().is_empty(),
        "rights on the dashboard come first"
    );
    assert!(f.st.dashboards.cards(f.dash).await.unwrap().is_empty());
}

#[tokio::test]
async fn no_session_is_401_and_a_stranger_is_403() {
    let f = fx().await;
    let (s, _) = f.add(None, Uuid::new_v4(), "revenue").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = f.add(Some(&f.other_tok), Uuid::new_v4(), "revenue").await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    assert!(f.port.log().is_empty());
}

#[tokio::test]
async fn the_port_refusals_become_403_400_404_410() {
    let f = fx().await;
    let (forb, gone, foreign) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    f.port.forbidden.lock().unwrap().insert(forb);
    f.port.gone.lock().unwrap().insert(gone);
    f.port.foreign.lock().unwrap().insert(foreign);
    let (s, v) = f.add(Some(&f.editor_tok), forb, "revenue").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let (s, v) = f.add(Some(&f.editor_tok), Uuid::new_v4(), "pivot").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "not a chart tab: {v}");
    let (s, v) = f.add(Some(&f.editor_tok), Uuid::new_v4(), "missing").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, v) = f.add(Some(&f.editor_tok), foreign, "revenue").await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "another workspace's workbook: {v}"
    );
    let (s, v) = f.add(Some(&f.editor_tok), gone, "revenue").await;
    assert_eq!(s, StatusCode::GONE, "{v}");
    assert_eq!(v["code"], "sheet_chart_gone");
    assert_eq!(
        v["error"],
        "This chart was removed from the workbook Sales plan"
    );
    assert!(
        f.st.dashboards.cards(f.dash).await.unwrap().is_empty(),
        "nothing was added"
    );
}

#[tokio::test]
async fn a_dashboard_tab_of_another_dashboard_is_400() {
    let f = fx().await;
    let (s, v) = f
        .send(
            "POST",
            &format!("/dashboards/{}/cards/sheet-chart", f.dash),
            Some(&f.editor_tok),
            Some(json!({ "workbook_id": Uuid::new_v4(), "tab_key": "revenue", "dashboard_tab_id": Uuid::new_v4() })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn without_the_sheets_module_wired_adding_says_so() {
    let f = fx_with_port(false).await;
    let (s, v) = f.add(Some(&f.editor_tok), Uuid::new_v4(), "revenue").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], "sheets_not_enabled");
}

// ── save a layout with tiles ────────────────────────────────────────────────

#[tokio::test]
async fn a_save_accepts_a_tile_the_port_accepts() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let (s, v) = f
        .put_layout(&f.editor_tok, json!([tile_card(wb, "revenue")]))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["cards"][0]["card_type"], "sheet_chart");
    assert_eq!(
        f.port.log(),
        vec![Seen::Check {
            user: f.editor,
            workbook: wb,
            tab: "revenue".into()
        }]
    );
}

/// QA B8 S3: `Uuid::parse` takes uppercase, braced and hyphenless spellings, but the usage list
/// (and the trash / tab-delete warnings built on it) compares `options->>'workbook_id'` as text
/// against the canonical spelling, so a tile must be stored canonical whatever the client sent.
#[tokio::test]
async fn a_tile_saved_with_an_odd_workbook_id_spelling_is_stored_canonical_and_listed() {
    let f = fx().await;
    for spell in [
        |wb: Uuid| wb.to_string().to_uppercase(),
        |wb: Uuid| format!("{{{wb}}}"),
        |wb: Uuid| wb.simple().to_string(),
    ] {
        let wb = Uuid::new_v4();
        let mut card = tile_card(wb, "revenue");
        card["options"]["workbook_id"] = json!(spell(wb));
        let (s, v) = f.put_layout(&f.editor_tok, json!([card])).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let cards = f.st.dashboards.cards(f.dash).await.unwrap();
        assert_eq!(
            cards[0].options["workbook_id"],
            json!(wb.to_string()),
            "stored as sent: {}",
            spell(wb)
        );
        let usage = f.st.dashboards.sheet_chart_usage(f.ws, wb).await.unwrap();
        assert_eq!(
            usage.iter().map(|u| u.dashboard_id).collect::<Vec<_>>(),
            vec![f.dash],
            "the usage list misses a tile saved as {}",
            spell(wb)
        );
    }
}

#[tokio::test]
async fn a_save_with_a_workbook_of_another_workspace_is_400_naming_the_card() {
    let f = fx().await;
    let foreign = Uuid::new_v4();
    f.port.foreign.lock().unwrap().insert(foreign);
    let (s, v) = f
        .put_layout(&f.editor_tok, json!([tile_card(foreign, "revenue")]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("cards[0]"), "{v}");
    assert!(f.st.dashboards.cards(f.dash).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_save_rejects_a_tile_that_is_not_a_chart_or_has_no_target() {
    let f = fx().await;
    let (s, v) = f
        .put_layout(&f.editor_tok, json!([tile_card(Uuid::new_v4(), "pivot")]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("cards[0]"));
    let mut bad = tile_card(Uuid::new_v4(), "revenue");
    bad["options"] = json!({ "workbook_id": "not-a-uuid" });
    let (s, v) = f.put_layout(&f.editor_tok, json!([json!({"card_type":"text","chart_id":null,"grid_col":0,"grid_row":0,"size_x":6,"size_y":2,"options":{},"tab_index":null}), bad])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("cards[1]"), "{v}");
}

#[tokio::test]
async fn a_tile_whose_workbook_was_trashed_does_not_block_saving_the_rest() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let card = f.seed_tile(wb, "revenue").await;
    f.port.gone.lock().unwrap().insert(wb);
    f.port.forbidden.lock().unwrap().insert(wb);
    f.port.seen.lock().unwrap().clear();
    // The editor moves the tile; it keeps its id and its target.
    let mut c = tile_card(wb, "revenue");
    c["id"] = json!(card);
    c["grid_row"] = json!(2);
    let (s, v) = f.put_layout(&f.editor_tok, json!([c])).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        f.port.log().is_empty(),
        "an unchanged tile is not re-checked"
    );
    // A new tile for the same dead workbook is refused.
    let (s, _) = f
        .put_layout(&f.editor_tok, json!([tile_card(wb, "revenue")]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn re_pointing_a_tile_to_a_workbook_the_editor_cannot_read_is_refused() {
    let f = fx().await;
    let (readable, secret) = (Uuid::new_v4(), Uuid::new_v4());
    let card = f.seed_tile(readable, "revenue").await;
    f.port.forbidden.lock().unwrap().insert(secret);
    f.port.seen.lock().unwrap().clear();
    // Same card id, another workbook: a new target, so it is checked as the editor.
    let mut c = tile_card(secret, "revenue");
    c["id"] = json!(card);
    let (s, v) = f.put_layout(&f.editor_tok, json!([c])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v.to_string()
            .contains("cards[0]: you cannot read this workbook"),
        "{v}"
    );
    assert_eq!(
        f.port.log(),
        vec![Seen::Check {
            user: f.editor,
            workbook: secret,
            tab: "revenue".into()
        }]
    );
    // Same card id and workbook, another tab: checked too.
    let mut c = tile_card(readable, "pivot");
    c["id"] = json!(card);
    let (s, v) = f.put_layout(&f.editor_tok, json!([c])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    // The tile still points where it did.
    let options: Value =
        sqlx::query_scalar("SELECT options FROM analytics.dashboard_cards WHERE id = $1")
            .bind(card)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(
        options,
        json!({ "workbook_id": readable, "tab_key": "revenue" })
    );
}

// ── view a tile ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_tile_runs_as_the_dashboard_viewer_not_the_author() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let card = f.seed_tile(wb, "revenue").await;
    // O3: `dashboard:read` is enough; no grant on the workbook is looked for.
    let (s, v) = f.tile_data(&f.viewer_tok, card, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["columns"][0]["name"], "region");
    assert_eq!(
        v["rows"],
        json!([["north", f.viewer.to_string()]]),
        "the rows are the viewer's"
    );
    assert_eq!(v["sheet_chart"]["workbook_name"], "Sales plan");
    assert_eq!(v["sheet_chart"]["tab_name"], "Revenue");
    assert_eq!(v["sheet_chart"]["viz_type"], "bar");
    assert_eq!(v["sheet_chart"]["workbook_id"], json!(wb));
    // A second viewer gets their own.
    let (_, v2) = f.tile_data(&f.editor_tok, card, None).await;
    assert_eq!(v2["rows"], json!([["north", f.editor.to_string()]]));
    assert_eq!(
        f.port.runs(),
        vec![
            Seen::Run {
                user: f.viewer,
                dashboard: f.dash,
                workbook: wb,
                tab: "revenue".into()
            },
            Seen::Run {
                user: f.editor,
                dashboard: f.dash,
                workbook: wb,
                tab: "revenue".into()
            },
        ]
    );
}

#[tokio::test]
async fn dashboard_filters_and_temporal_units_are_ignored_for_a_tile() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let card = f.seed_tile(wb, "revenue").await;
    let body = json!({ "filters": [{ "col": "region", "op": "eq", "value": "south" }],
                       "temporal_units": { "day": "month" } });
    let (s, v) = f.tile_data(&f.viewer_tok, card, Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(f.port.runs().len(), 1);
    // Not a parse error either: an empty body works too.
    let (s, _) = f.tile_data(&f.viewer_tok, card, None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_removed_chart_is_410_sheet_chart_gone_with_the_workbook_name() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let card = f.seed_tile(wb, "revenue").await;
    f.port.gone.lock().unwrap().insert(wb);
    let (s, v) = f.tile_data(&f.viewer_tok, card, None).await;
    assert_eq!(s, StatusCode::GONE, "{v}");
    assert_eq!(v["code"], "sheet_chart_gone");
    assert_eq!(
        v["error"],
        "This chart was removed from the workbook Sales plan"
    );
}

#[tokio::test]
async fn a_source_the_viewer_cannot_read_is_403_source_forbidden() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let card = f.seed_tile(wb, "revenue").await;
    f.port.forbidden.lock().unwrap().insert(wb);
    let (s, v) = f.tile_data(&f.viewer_tok, card, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "source_forbidden");
}

/// L1: a tile over the engine's memory limit is a 422 `viz_too_heavy` the dashboard can show,
/// not the 502 of an engine that failed.
#[tokio::test]
async fn a_tile_over_the_engine_memory_limit_is_422_viz_too_heavy() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let card = f.seed_tile(wb, "revenue").await;
    f.port.heavy.lock().unwrap().insert(wb);
    let (s, v) = f.tile_data(&f.viewer_tok, card, None).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["code"], "viz_too_heavy", "{v}");
    assert_eq!(
        v["error"],
        "This chart needs more memory than the engine allows. Remove a count distinct or add a filter."
    );
}

#[tokio::test]
async fn someone_who_cannot_read_the_dashboard_never_reaches_the_workbook() {
    let f = fx().await;
    let card = f.seed_tile(Uuid::new_v4(), "revenue").await;
    // A non-member is stopped at the workspace door.
    let (s, _) = f.tile_data(&f.other_tok, card, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // A guest of ANOTHER dashboard gets in the workspace but has no read on this one.
    let elsewhere =
        f.st.dashboards
            .create(f.ws, "Elsewhere", "", Some(f.owner))
            .await
            .unwrap()
            .id;
    f.grant_viewer_on(f.other, elsewhere).await;
    let (s, _) = f.tile_data(&f.other_tok, card, None).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "no read on this dashboard, so no workbook either"
    );
    assert!(f.port.log().is_empty());
    // An outside user granted the dashboard reaches the tile (O3: no workbook grant needed).
    f.grant_viewer_on_dashboard(f.other).await;
    let (s, v) = f.tile_data(&f.other_tok, card, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_tile_with_broken_options_is_400_and_a_foreign_card_is_404() {
    let f = fx().await;
    let bad: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.dashboard_cards (dashboard_id, card_type, grid_col, grid_row, size_x, size_y, options, ordinal) \
         VALUES ($1, 'sheet_chart', 0, 0, 6, 4, '{}'::jsonb, 0) RETURNING id",
    )
    .bind(f.dash)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (s, v) = f.tile_data(&f.viewer_tok, bad, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = f.tile_data(&f.viewer_tok, Uuid::new_v4(), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(f.port.log().is_empty());
}

#[tokio::test]
async fn a_text_card_still_has_no_chart_and_no_sheet_chart_field() {
    // Explore cards are untouched: the additive field is absent, not null.
    let f = fx().await;
    let card = f.seed_tile(Uuid::new_v4(), "revenue").await;
    let (_, v) = f.tile_data(&f.viewer_tok, card, None).await;
    assert!(v.get("sheet_chart").is_some());
    let text: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.dashboard_cards (dashboard_id, card_type, grid_col, grid_row, size_x, size_y, options, ordinal) \
         VALUES ($1, 'text', 0, 0, 6, 4, '{}'::jsonb, 1) RETURNING id",
    )
    .bind(f.dash)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (s, v) = f.tile_data(&f.viewer_tok, text, None).await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "a text card still has no chart: {v}"
    );
    assert!(v.get("sheet_chart").is_none());
}

// ── revert ──────────────────────────────────────────────────────────────────

impl Fx {
    /// Save a layout holding a tile for `wb`/`tab`, then a layout without it, and return the id of
    /// the revision that still holds the tile.
    async fn revision_with_tile_then_removed(&self, wb: Uuid, tab: &str) -> String {
        let (s, v) = self
            .put_layout(&self.editor_tok, json!([tile_card(wb, tab)]))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (s, v) = self.put_layout(&self.editor_tok, json!([])).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (s, revs) = self
            .send(
                "GET",
                &format!("/dashboards/{}/revisions", self.dash),
                Some(&self.editor_tok),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{revs}");
        // Newest first: [0] is the empty save, [1] the one with the tile.
        revs[1]["id"].as_str().unwrap().to_string()
    }

    async fn revert(&self, rev: &str) -> (StatusCode, Value) {
        self.send(
            "POST",
            &format!("/dashboards/{}/revisions/{rev}/revert", self.dash),
            Some(&self.editor_tok),
            None,
        )
        .await
    }

    async fn stored_tiles(&self) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT options FROM analytics.dashboard_cards WHERE dashboard_id = $1 AND card_type = 'sheet_chart'",
        )
        .bind(self.dash)
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_revert_restores_a_tile_whose_workbook_was_trashed_since() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let rev = f.revision_with_tile_then_removed(wb, "revenue").await;
    f.port.gone.lock().unwrap().insert(wb);
    let (s, v) = f.revert(&rev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.stored_tiles().await,
        vec![json!({ "workbook_id": wb.to_string(), "tab_key": "revenue" })]
    );
    // It renders as the fixed "gone" answer, like any live tile whose workbook was trashed.
    let card = v["cards"][0]["id"].as_str().unwrap().parse().unwrap();
    let (s, _) = f.tile_data(&f.editor_tok, card, None).await;
    assert_eq!(s, StatusCode::GONE);
}

#[tokio::test]
async fn a_revert_restores_a_tile_whose_tab_was_deleted_since() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    // The tab is fine when saved; "missing" stands for the tab deleted since.
    let rev = f.revision_with_tile_then_removed(wb, "revenue").await;
    let snap: Value = sqlx::query_scalar(
        "SELECT snapshot FROM analytics.dashboard_revisions WHERE id = $1::uuid",
    )
    .bind(&rev)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let patched = snap.to_string().replace("\"revenue\"", "\"missing\"");
    sqlx::query(
        "UPDATE analytics.dashboard_revisions SET snapshot = $2::jsonb WHERE id = $1::uuid",
    )
    .bind(&rev)
    .bind(patched)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (s, v) = f.revert(&rev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.stored_tiles().await,
        vec![json!({ "workbook_id": wb.to_string(), "tab_key": "missing" })]
    );
}

/// #1316: a tab that changed kind since (a chart tab turned into a pivot) is handled as a tab
/// deleted since: the revert is stored, the tile is no longer a chart, and nothing else stops.
#[tokio::test]
async fn a_revert_restores_a_tile_whose_tab_changed_kind_since() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let rev = f.revision_with_tile_then_removed(wb, "revenue").await;
    let snap: Value = sqlx::query_scalar(
        "SELECT snapshot FROM analytics.dashboard_revisions WHERE id = $1::uuid",
    )
    .bind(&rev)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    // "pivot" stands for the chart tab that is a pivot now.
    let patched = snap.to_string().replace("\"revenue\"", "\"pivot\"");
    sqlx::query(
        "UPDATE analytics.dashboard_revisions SET snapshot = $2::jsonb WHERE id = $1::uuid",
    )
    .bind(&rev)
    .bind(patched)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (s, v) = f.revert(&rev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.stored_tiles().await,
        vec![json!({ "workbook_id": wb.to_string(), "tab_key": "pivot" })]
    );
}

#[tokio::test]
async fn a_revert_still_refuses_a_tile_the_reverting_editor_cannot_read() {
    let f = fx().await;
    let wb = Uuid::new_v4();
    let rev = f.revision_with_tile_then_removed(wb, "revenue").await;
    f.port.forbidden.lock().unwrap().insert(wb);
    f.port.gone.lock().unwrap().insert(wb);
    let (s, v) = f.revert(&rev).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v.to_string()
            .contains("cards[0]: you cannot read this workbook"),
        "{v}"
    );
    assert!(f.stored_tiles().await.is_empty());
}
