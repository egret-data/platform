//! DB-gated revision ROUTE tests. Self-skip without DATABASE_URL ONLY under `EGRET_ALLOW_DB_SKIP`, and otherwise FAIL.
//!
//! Three behaviours, each of which is a way the feature can be wrong rather than absent:
//!
//!  1. a rejected PUT leaves no revision           — the capture point
//!  2. revert restores the earlier card set        — the round trip
//!  3. revert is itself recorded, as kind 'revert' — undo of an undo
//!
//! Written against the ROUTER rather than the repo because all three are properties of the
//! handler's statement ORDER, and a repo-level test cannot observe a request being rejected.
//!
//! The fixture mirrors `dashboard_object_scope.rs` (the crate's only in-process axum harness) but
//! is written out rather than `include!`d: including that file would compile its own
//! `#[tokio::test]` functions into this binary and run the whole object-scope suite a second time.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    dashboard_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, SavedQueryRepo, SchemaService,
};
use egret_metastore::Db;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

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

fn build_state(db: Db, pdp: Arc<dyn egret_core::authz::Pdp>) -> BiState {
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
        audit: egret_audit::AuditSink::new(16).0,
    }
}

struct Fx {
    app: axum::Router,
    slug: String,
    tok: String,
    dash: Uuid,
    st: BiState,
}

async fn setup() -> Option<Fx> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");

    let owner: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("insert user");
    let slug = format!("dbrev-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'DB Rev Test', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_editor' ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(owner)
    .execute(&db.pool)
    .await
    .expect("add member");

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let tok = st
        .sessions
        .create(egret_core::ids::UserId(owner), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token;
    let dash = st
        .dashboards
        .create(ws, "Rev", "", Some(owner))
        .await
        .unwrap()
        .id;
    let app = dashboard_router().with_state(st.clone());
    Some(Fx {
        app,
        slug,
        tok,
        dash,
        st,
    })
}

async fn put(fx: &Fx, body: &str) -> StatusCode {
    fx.app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/ws/{}/dashboards/{}", fx.slug, fx.dash))
                .header("Cookie", format!("egret_session={}", fx.tok))
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn json_get(fx: &Fx, path: &str) -> (StatusCode, serde_json::Value) {
    let res = fx
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("Cookie", format!("egret_session={}", fx.tok))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let v = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, v)
}

async fn revisions(fx: &Fx) -> Vec<serde_json::Value> {
    let (status, v) = json_get(
        fx,
        &format!("/ws/{}/dashboards/{}/revisions", fx.slug, fx.dash),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "revisions list: {v}");
    v.as_array().cloned().unwrap_or_default()
}

async fn dashboard(fx: &Fx) -> serde_json::Value {
    let (status, v) = json_get(fx, &format!("/ws/{}/dashboards/{}", fx.slug, fx.dash)).await;
    assert_eq!(status, StatusCode::OK, "dashboard get: {v}");
    v
}

async fn revert(fx: &Fx, revision_id: &str) -> StatusCode {
    fx.app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/ws/{}/dashboards/{}/revisions/{}/revert",
                    fx.slug, fx.dash, revision_id
                ))
                .header("Cookie", format!("egret_session={}", fx.tok))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

/// Assert that the revisions gained exactly one entry, it is now the newest, it has `kind`, and
/// the history stayed inside its 20-entry cap. Checks the newest revision id as well as the
/// length, since a capped history could replace an entry without growing.
async fn assert_one_new_revision(
    fx: &Fx,
    before: &[serde_json::Value],
    kind: &str,
    what: &str,
) -> Vec<serde_json::Value> {
    let after = revisions(fx).await;
    assert_eq!(
        after.len(),
        before.len() + 1,
        "{what}: must record exactly one revision"
    );
    assert!(after.len() <= 20, "{what}: stayed within the history cap");
    let prior_newest = before.first().and_then(|r| r["id"].as_str());
    assert_ne!(
        after[0]["id"].as_str(),
        prior_newest,
        "{what}: the new revision is the newest one"
    );
    assert_eq!(after[0]["kind"], kind, "{what}");
    assert_eq!(after[0]["is_current"], true, "{what}");
    if let Some(prior) = prior_newest {
        assert_eq!(
            after[1]["id"].as_str(),
            Some(prior),
            "{what}: the prior newest entry is kept"
        );
    }
    after
}

/// Assert that no revision was added or replaced: same length and same newest revision id.
fn assert_revisions_unchanged(
    before: &[serde_json::Value],
    after: &[serde_json::Value],
    what: &str,
) {
    assert_eq!(after.len(), before.len(), "{what}");
    assert_eq!(
        after.first().and_then(|r| r["id"].as_str()),
        before.first().and_then(|r| r["id"].as_str()),
        "{what}: no new newest revision"
    );
}

fn text_card(col: i32) -> String {
    format!(
        r#"{{"chart_id":null,"card_type":"text","grid_col":{col},"grid_row":0,"size_x":6,"size_y":4,"options":{{}},"tab_index":null}}"#
    )
}

fn put_body(cards: &[String]) -> String {
    format!(
        r#"{{"name":"Rev","description":"","parameters":[],"width":"fixed","tabs":[],"cards":[{}]}}"#,
        cards.join(",")
    )
}

#[tokio::test]
async fn put_with_a_bad_tab_index_leaves_no_revision() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    // One tab, and a card pointing at tab_index 7 — rejected by validate_layout, which runs
    // AFTER authz and after require_cards_in_ws. This is the capture-point assertion: if the
    // revision write moved above validation, this dashboard would gain history from an edit that
    // never happened.
    let bad = r#"{"name":"Rev","description":"","parameters":[],"width":"fixed","tabs":[{"name":"A","position":0}],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{},"tab_index":7}]}"#;
    assert_eq!(put(&fx, bad).await, StatusCode::BAD_REQUEST);
    assert!(
        revisions(&fx).await.is_empty(),
        "a rejected PUT must not record a revision"
    );

    // An invalid width is rejected by a different statement; it must also record nothing.
    let bad_width =
        r#"{"name":"Rev","description":"","parameters":[],"width":"wide","tabs":[],"cards":[]}"#;
    assert_eq!(put(&fx, bad_width).await, StatusCode::BAD_REQUEST);
    assert!(revisions(&fx).await.is_empty());

    // And a VALID put does record — otherwise the two assertions above would pass against a
    // feature that simply never writes anything.
    assert_eq!(put(&fx, &put_body(&[text_card(0)])).await, StatusCode::OK);
    assert!(!revisions(&fx).await.is_empty());
    // Cleanup so the dashboard does not leak into the shared test database.
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

#[tokio::test]
async fn revert_restores_the_earlier_card_set() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    assert_eq!(
        put(&fx, &put_body(&[text_card(0), text_card(6)])).await,
        StatusCode::OK
    );
    assert_eq!(put(&fx, &put_body(&[text_card(0)])).await, StatusCode::OK);
    assert_eq!(dashboard(&fx).await["cards"].as_array().unwrap().len(), 1);

    // Newest first: [0] is the one-card save, [1] is the two-card save, [2] is the baseline.
    let revs = revisions(&fx).await;
    let two_card = revs[1]["id"].as_str().unwrap().to_string();
    assert_eq!(revert(&fx, &two_card).await, StatusCode::OK);
    assert_eq!(
        dashboard(&fx).await["cards"].as_array().unwrap().len(),
        2,
        "revert must restore the earlier card set"
    );
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

#[tokio::test]
async fn revert_is_recorded_as_a_revision_of_kind_revert() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    assert_eq!(
        put(&fx, &put_body(&[text_card(0), text_card(6)])).await,
        StatusCode::OK
    );
    assert_eq!(put(&fx, &put_body(&[text_card(0)])).await, StatusCode::OK);
    let revs = revisions(&fx).await;
    let two_card = revs[1]["id"].as_str().unwrap().to_string();
    assert_eq!(revert(&fx, &two_card).await, StatusCode::OK);

    let after = revisions(&fx).await;
    assert_eq!(after.len(), revs.len() + 1, "the revert is itself recorded");
    assert_eq!(after[0]["kind"], "revert");
    assert_eq!(after[0]["is_current"], true);
    // is_current is true on EXACTLY one row, so the client can key the revert action off it.
    assert_eq!(after.iter().filter(|r| r["is_current"] == true).count(), 1);
    // The oldest entry is the baseline: the pre-feature state, so even the first edit is undoable.
    assert_eq!(after.last().unwrap()["kind"], "baseline");
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

#[tokio::test]
async fn a_revision_of_another_dashboard_is_a_404_not_a_cross_object_restore() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    assert_eq!(put(&fx, &put_body(&[text_card(0)])).await, StatusCode::OK);
    let foreign = revisions(&fx).await[0]["id"].as_str().unwrap().to_string();

    // A second dashboard in the same workspace, which this caller may also manage. The revision
    // id is valid — it just belongs to someone else's dashboard — so only the SCOPE in
    // DashboardRepo::revision stands between this and a cross-object restore.
    let Some(other) = setup().await else { return };
    assert_eq!(revert(&other, &foreign).await, StatusCode::NOT_FOUND);
    fx.st.dashboards.delete(fx.dash).await.unwrap();
    other.st.dashboards.delete(other.dash).await.unwrap();
}

/// A card that re-sends the id it already has — what the browser sends for every card that was
/// already on the dashboard.
fn text_card_with_id(id: &str, col: i32) -> String {
    format!(
        r#"{{"id":"{id}","chart_id":null,"card_type":"text","grid_col":{col},"grid_row":0,"size_x":6,"size_y":4,"options":{{}},"tab_index":null}}"#
    )
}

async fn card_ids(fx: &Fx) -> Vec<String> {
    dashboard(fx).await["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect()
}

/// REVERTING MUST NOT RENUMBER THE DASHBOARD.
///
/// Saving keeps card ids; if a revert dropped them it would be the one remaining operation that
/// silently renumbers everything, and the cache, bookmarks and any stored card reference would go
/// stale on an undo — the exact failure that made an ordinary save fetch five cards into 404s.
#[tokio::test]
async fn revert_keeps_the_id_of_a_card_that_still_exists() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    assert_eq!(
        put(&fx, &put_body(&[text_card(0), text_card(6)])).await,
        StatusCode::OK
    );
    let ids = card_ids(&fx).await;
    assert_eq!(ids.len(), 2);

    // A real re-save (second card moved) that re-sends both ids: an unchanged re-save would be a
    // no-op and add no revision, so move the second card to make this revision exist with ids.
    assert_eq!(
        put(
            &fx,
            &put_body(&[text_card_with_id(&ids[0], 0), text_card_with_id(&ids[1], 7)])
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        card_ids(&fx).await,
        ids,
        "the re-save itself must keep them"
    );
    let two_card = revisions(&fx).await[0]["id"].as_str().unwrap().to_string();

    // Now drop the second card, then undo that.
    assert_eq!(
        put(&fx, &put_body(&[text_card_with_id(&ids[0], 0)])).await,
        StatusCode::OK
    );
    assert_eq!(card_ids(&fx).await, vec![ids[0].clone()]);

    assert_eq!(revert(&fx, &two_card).await, StatusCode::OK);
    let after = card_ids(&fx).await;
    assert_eq!(after.len(), 2, "revert must restore the earlier card set");
    assert_eq!(
        after[0], ids[0],
        "the card that survived must keep its id through the revert"
    );
    // The second one CANNOT keep its id: that row was deleted, so the id is no longer one this
    // dashboard owns and `replace_layout` refuses it rather than resurrecting a deleted row. It
    // comes back as a new card, which is the honest outcome and worth pinning so nobody later
    // "fixes" it into an insert-with-supplied-id.
    assert_ne!(after[1], ids[1]);
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

/// Revisions recorded before snapshots carried ids still revert, exactly as they always did.
#[tokio::test]
async fn a_legacy_id_free_snapshot_still_reverts() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    assert_eq!(put(&fx, &put_body(&[text_card(0)])).await, StatusCode::OK);

    // Hand-written in the OLD shape — no `id` on the card, no `id` on the tab — which is what
    // every revision stored before this change looks like. `serde(default)` is what makes it
    // still parse; without it this is a 400 and every pre-existing revision becomes unrevertable.
    let legacy = serde_json::json!({
        "name": "Rev", "description": "", "parameters": [], "width": "fixed", "tabs": [],
        "cards": [{
            "chart_id": null, "card_type": "text", "grid_col": 0, "grid_row": 0,
            "size_x": 6, "size_y": 4, "options": {}, "tab_index": null
        }, {
            "chart_id": null, "card_type": "text", "grid_col": 6, "grid_row": 0,
            "size_x": 6, "size_y": 4, "options": {}, "tab_index": null
        }]
    });
    fx.st
        .dashboards
        .insert_revision(fx.dash, None, "edit", &legacy, None)
        .await
        .unwrap();
    let legacy_id = revisions(&fx).await[0]["id"].as_str().unwrap().to_string();

    assert_eq!(revert(&fx, &legacy_id).await, StatusCode::OK);
    assert_eq!(
        card_ids(&fx).await.len(),
        2,
        "a snapshot with no ids must still restore its card set"
    );
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

async fn put_status(fx: &Fx, body: &str) -> (StatusCode, serde_json::Value) {
    let res = fx
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/ws/{}/dashboards/{}", fx.slug, fx.dash))
                .header("Cookie", format!("egret_session={}", fx.tok))
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let v = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, v)
}

#[tokio::test]
async fn identical_put_returns_200_and_adds_no_revision() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    let body = put_body(&[text_card(0), text_card(6)]);
    assert_eq!(put(&fx, &body).await, StatusCode::OK);
    let before = dashboard(&fx).await;
    let revs_before = revisions(&fx).await;
    assert_eq!(revs_before.len(), 2, "baseline + first edit");

    let (status, reply) = put_status(&fx, &body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["name"], before["name"]);
    let revs_after = revisions(&fx).await;
    assert_revisions_unchanged(
        &revs_before,
        &revs_after,
        "an unchanged PUT adds no revision",
    );
    assert_eq!(revs_after[0]["kind"], revs_before[0]["kind"]);
    let after = dashboard(&fx).await;
    assert_eq!(
        after["updated_at"], before["updated_at"],
        "an unchanged PUT must not bump updated_at"
    );
    assert_eq!(after["cards"], before["cards"]);
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

#[tokio::test]
async fn noop_put_ignores_key_order_float_format_and_server_fields() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    let first = r#"{"name":"Rev","description":"","parameters":[],"width":"fixed","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{"threshold":1,"nested":{"b":2,"a":[1,2]}},"tab_index":null}]}"#;
    assert_eq!(put(&fx, first).await, StatusCode::OK);
    let before = dashboard(&fx).await;
    let revs_before = revisions(&fx).await;

    // Reordered keys, 1.0 for 1, and server-managed fields the PUT does not own.
    let second = r#"{"updated_at":"1999-01-01T00:00:00Z","updated_by":"someone","revision":99,"width":"fixed","parameters":[],"description":"","name":"Rev","tabs":[],"cards":[{"tab_index":null,"options":{"nested":{"a":[1.0,2.0],"b":2.0},"threshold":1.0},"size_y":4,"size_x":6,"grid_row":0,"grid_col":0,"card_type":"text","chart_id":null}]}"#;
    let (status, _) = put_status(&fx, second).await;
    assert_eq!(status, StatusCode::OK);
    let revs_after = revisions(&fx).await;
    assert_revisions_unchanged(
        &revs_before,
        &revs_after,
        "formatting and server fields are not a change",
    );
    assert_eq!(dashboard(&fx).await["updated_at"], before["updated_at"]);
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

#[tokio::test]
async fn missing_optional_fields_equal_their_write_defaults() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    let explicit = r#"{"name":"Rev","description":"","parameters":[],"width":"fixed","tabs":[],"cards":[{"chart_id":null,"card_type":"chart","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{},"tab_index":null}]}"#;
    assert_eq!(put(&fx, explicit).await, StatusCode::OK);
    let revs_before = revisions(&fx).await;

    // Omitting the fields the API defaults on write: chart_id -> null, card_type -> "chart",
    // options -> {}, tab_index -> null, plus description/parameters/width.
    let minimal = r#"{"name":"Rev","cards":[{"grid_col":0,"grid_row":0,"size_x":6,"size_y":4}]}"#;
    assert_eq!(put(&fx, minimal).await, StatusCode::OK);
    let revs_after = revisions(&fx).await;
    assert_revisions_unchanged(
        &revs_before,
        &revs_after,
        "missing fields with write defaults are not a change",
    );
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

#[tokio::test]
async fn stacked_array_order_is_a_real_change() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    let first = r#"{"name":"Rev","description":"","parameters":[],"width":"fixed","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{"cols":["a","b"]},"tab_index":null}]}"#;
    let swapped = r#"{"name":"Rev","description":"","parameters":[],"width":"fixed","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{"cols":["b","a"]},"tab_index":null}]}"#;
    assert_eq!(put(&fx, first).await, StatusCode::OK);
    let revs_before = revisions(&fx).await;
    assert_eq!(put(&fx, swapped).await, StatusCode::OK);
    let revs = assert_one_new_revision(
        &fx,
        &revs_before,
        "edit",
        "array order inside options is meaningful",
    )
    .await;

    // Card order is meaningful too.
    let two = put_body(&[text_card(0), text_card(6)]);
    assert_eq!(put(&fx, &two).await, StatusCode::OK);
    let revs = assert_one_new_revision(&fx, &revs, "edit", "adding a card").await;
    let reversed = put_body(&[text_card(6), text_card(0)]);
    assert_eq!(put(&fx, &reversed).await, StatusCode::OK);
    assert_one_new_revision(&fx, &revs, "edit", "reordering cards").await;
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

#[tokio::test]
async fn noop_put_does_not_disturb_a_later_real_change() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    let body = put_body(&[text_card(0)]);
    assert_eq!(put(&fx, &body).await, StatusCode::OK);
    let revs_before = revisions(&fx).await;
    assert_eq!(revs_before.len(), 2, "baseline + first edit");
    assert_eq!(put(&fx, &body).await, StatusCode::OK);
    let revs_after_noop = revisions(&fx).await;
    assert_revisions_unchanged(&revs_before, &revs_after_noop, "a repeated identical PUT");

    let changed = r#"{"name":"Rev renamed","description":"","parameters":[],"width":"fixed","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{},"tab_index":null}]}"#;
    assert_eq!(put(&fx, changed).await, StatusCode::OK);
    assert_one_new_revision(&fx, &revs_after_noop, "edit", "a real change after a no-op").await;
    assert_eq!(dashboard(&fx).await["name"], "Rev renamed");
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

/// A revert records a revision even when the target revision's content matches the current
/// dashboard. Only the PUT (`edit`) path has the no-op shortcut; revert is always an event.
#[tokio::test]
async fn revert_to_the_current_content_still_records_a_revision() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    assert_eq!(
        put(&fx, &put_body(&[text_card(0), text_card(6)])).await,
        StatusCode::OK
    );
    let revs = revisions(&fx).await;
    assert_eq!(revs.len(), 2, "baseline + first edit");
    let edit_id = revs[0]["id"].as_str().unwrap().to_string();

    // The PUT snapshot carried no card ids, so compare the layout content, not the ids the
    // revert generated.
    let without_ids = |cards: serde_json::Value| -> Vec<serde_json::Value> {
        cards
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let mut c = c.clone();
                c.as_object_mut().unwrap().remove("id");
                c
            })
            .collect()
    };
    let cards_before = without_ids(dashboard(&fx).await["cards"].clone());

    // Current dashboard is exactly this revision's content.
    assert_eq!(revert(&fx, &edit_id).await, StatusCode::OK);
    let after =
        assert_one_new_revision(&fx, &revs, "revert", "revert to the current content").await;
    assert_eq!(after[0]["kind"], "revert");
    assert_eq!(after[0]["is_current"], true);
    assert_eq!(
        without_ids(dashboard(&fx).await["cards"].clone()),
        cards_before
    );
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

fn text_card_on_tab(col: i32, tab_index: Option<usize>) -> String {
    let tab_index = tab_index
        .map(|i| i.to_string())
        .unwrap_or_else(|| "null".into());
    format!(
        r#"{{"chart_id":null,"card_type":"text","grid_col":{col},"grid_row":0,"size_x":6,"size_y":4,"options":{{}},"tab_index":{tab_index}}}"#
    )
}

/// Every real layout field that the no-op comparison must notice records exactly one revision:
/// dashboard `width`, `description`, `parameters`, `tabs` (including a tab rename that leaves
/// every card's `tab_index` untouched), and a card move to another tab (`tab_index`). Each step
/// is a separate PUT, so a field the comparison ignored fails its own assertion instead of
/// riding on a later change.
#[tokio::test]
async fn each_real_field_change_records_exactly_one_revision() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    let base = r#"{"name":"Rev","description":"d0","parameters":[{"a":1}],"width":"fixed","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{},"tab_index":null}]}"#;
    assert_eq!(put(&fx, base).await, StatusCode::OK);
    let mut revs = revisions(&fx).await;
    assert_eq!(revs.len(), 2, "baseline + first edit");

    let tabs = r#"[{"name":"A","position":0},{"name":"B","position":1}]"#;
    let renamed_tabs = r#"[{"name":"A2","position":0},{"name":"B","position":1}]"#;
    let steps: [(&str, String); 6] = [
        (
            "width",
            r#"{"name":"Rev","description":"d0","parameters":[{"a":1}],"width":"full","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{},"tab_index":null}]}"#.to_string(),
        ),
        (
            "description",
            r#"{"name":"Rev","description":"d1","parameters":[{"a":1}],"width":"full","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{},"tab_index":null}]}"#.to_string(),
        ),
        (
            "parameters",
            r#"{"name":"Rev","description":"d1","parameters":[{"a":2}],"width":"full","tabs":[],"cards":[{"chart_id":null,"card_type":"text","grid_col":0,"grid_row":0,"size_x":6,"size_y":4,"options":{},"tab_index":null}]}"#.to_string(),
        ),
        (
            "tabs",
            format!(
                r#"{{"name":"Rev","description":"d1","parameters":[{{"a":2}}],"width":"full","tabs":{tabs},"cards":[{}]}}"#,
                text_card_on_tab(0, Some(0))
            ),
        ),
        (
            "tab_index",
            format!(
                r#"{{"name":"Rev","description":"d1","parameters":[{{"a":2}}],"width":"full","tabs":{tabs},"cards":[{}]}}"#,
                text_card_on_tab(0, Some(1))
            ),
        ),
        (
            "tab_name",
            format!(
                r#"{{"name":"Rev","description":"d1","parameters":[{{"a":2}}],"width":"full","tabs":{renamed_tabs},"cards":[{}]}}"#,
                text_card_on_tab(0, Some(1))
            ),
        ),
    ];
    for (field, body) in steps {
        assert_eq!(put(&fx, &body).await, StatusCode::OK, "{field}");
        revs = assert_one_new_revision(&fx, &revs, "edit", field).await;
    }
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}

/// The same guarantee for a BASELINE revision, whose snapshot comes from `snapshot_current`
/// rather than from a request body.
///
/// This exists because a mutation check found the gap: deleting the card id from
/// `snapshot_current` left `revert_keeps_the_id_of_a_card_that_still_exists` green, since that
/// revision was recorded from the client's PUT. Without this test the snapshot path was pinned
/// only by a shape assertion, and shape assertions do not notice a revert renumbering a dashboard.
#[tokio::test]
async fn revert_to_a_baseline_keeps_the_ids_it_snapshotted() {
    let Some(fx) = setup().await else {
        eprintln!("skip");
        return;
    };
    // Place two cards WITHOUT going through the route, so no revision exists yet — that is what
    // makes the next PUT capture a baseline, and the baseline is a snapshot of this state.
    let card = |col: i32| egret_bi::NewCard {
        id: None,
        chart_id: None,
        card_type: "text".into(),
        grid_col: col,
        grid_row: 0,
        size_x: 6,
        size_y: 4,
        options: serde_json::json!({}),
        tab_index: None,
    };
    fx.st
        .dashboards
        .replace_layout(fx.dash, &[], &[card(0), card(6)])
        .await
        .unwrap();
    let ids = card_ids(&fx).await;
    assert_eq!(ids.len(), 2);

    // First routed save: a real change (second card moved) so it captures the baseline (the two
    // cards above) and keeps their ids. An identical re-save is a no-op and records nothing.
    assert_eq!(
        put(
            &fx,
            &put_body(&[text_card_with_id(&ids[0], 0), text_card_with_id(&ids[1], 7)])
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(card_ids(&fx).await, ids);

    let revs = revisions(&fx).await;
    let baseline = revs
        .iter()
        .find(|r| r["kind"] == "baseline")
        .expect("the first save must record a baseline")["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Drop one card, then revert to the baseline.
    assert_eq!(
        put(&fx, &put_body(&[text_card_with_id(&ids[0], 0)])).await,
        StatusCode::OK
    );
    assert_eq!(revert(&fx, &baseline).await, StatusCode::OK);

    let after = card_ids(&fx).await;
    assert_eq!(after.len(), 2);
    assert_eq!(
        after[0], ids[0],
        "the surviving card must keep its id through a baseline revert"
    );
    fx.st.dashboards.delete(fx.dash).await.unwrap();
}
