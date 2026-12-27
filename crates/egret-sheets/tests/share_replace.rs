//! Changing a workbook share from Editor to Viewer takes write access away: the real share
//! route (`egret_bi::shares_router`), the real workbook routes and a real `CedarPdp` over one
//! test database. The rules of the route itself are in `egret-bi/tests/share_replace.rs`.

mod common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{fixture, Fixture};
use egret_bi::BiState;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

struct NoMinter;
#[async_trait::async_trait]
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

/// The share routes over the fixture's database, sessions and PDP.
fn shares(f: &Fixture) -> axum::Router {
    let db = f.db.clone();
    let secrets = egret_secrets::SecretStore::new(db.clone(), None);
    egret_bi::shares_router().with_state(BiState {
        db: db.clone(),
        users: egret_auth::users::UserRepo::new(db.clone()),
        engine_minter: Arc::new(NoMinter),
        saved: egret_bi::SavedQueryRepo::new(db.clone()),
        schema: egret_bi::SchemaService::new(),
        databases: egret_query::DatabaseRepo::new(
            db.clone(),
            secrets.clone(),
            egret_secrets::WorkspaceSecretStore::new(db.clone(), secrets),
        ),
        sessions: f.state.sessions.clone(),
        workspaces: f.state.workspaces.clone(),
        authz: f.state.authz.clone(),
        pdp: f.state.pdp.clone(),
        charts: egret_bi::ChartRepo::new(db.clone()),
        datasets: egret_bi::DatasetRepo::new(db.clone()),
        dashboards: egret_bi::DashboardRepo::new(db.clone()),
        folders: egret_bi::folder::FolderRepo::new(db),
        audit: f.state.audit.clone(),
    })
}

async fn share(f: &Fixture, wb: Uuid, guest: Uuid, role: &str) {
    let resp = shares(f)
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/ws/{}/objects/sheet/{wb}/grants", f.slug))
                .header("Cookie", format!("egret_session={}", f.admin_tok))
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "principal_type": "user", "principal_id": guest, "role": role })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "share as {role}");
}

/// Read the workbook and save it back unchanged: `(GET status, PUT status, PUT body)`.
async fn read_and_save(f: &Fixture, wb: Uuid, tok: &str) -> (StatusCode, StatusCode, Value) {
    let path = format!("/{wb}");
    let (read, headers, v) = f.call_with("GET", &path, tok, &[], None).await;
    let etag = headers
        .get("ETag")
        .and_then(|e| e.to_str().ok())
        .unwrap_or("\"1\"")
        .to_string();
    let (write, _, body) = f
        .call_with(
            "PUT",
            &path,
            tok,
            &[("If-Match", &etag)],
            Some(json!({ "doc": v["doc"] })),
        )
        .await;
    (read, write, body)
}

#[tokio::test]
async fn editor_to_viewer_removes_write_access_to_a_workbook() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let guest: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("g_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&f.db.pool)
            .await
            .expect("insert guest");
    let tok = f
        .state
        .sessions
        .create(egret_core::ids::UserId(guest), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token;

    share(&f, wb, guest, "ws_editor").await;
    let (read, write, body) = read_and_save(&f, wb, &tok).await;
    assert_eq!(read, StatusCode::OK);
    assert_eq!(write, StatusCode::OK, "an Editor saves: {body}");

    share(&f, wb, guest, "ws_viewer").await;
    let (read, write, body) = read_and_save(&f, wb, &tok).await;
    assert_eq!(read, StatusCode::OK, "a Viewer still reads");
    assert_eq!(
        write,
        StatusCode::FORBIDDEN,
        "changed to Viewer, the person must not save any more: {body}"
    );
}
