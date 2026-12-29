//! Sheets folders: moving a workbook between folders, folder shares following the move,
//! duplicate keeping only a writable folder, folder deletion, and per-user bookmarks.
//! DB-gated on `egret_test`; builds a real `CedarPdp` after the migrations.

mod common;
mod s5_common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{fixture, sheet_mutation, Fixture};
use egret_auth::pdp::CedarPdp;
use egret_bi::BiState;
use egret_events::EventBus;
use egret_sheets::sheets_app;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

async fn seed_user(f: &Fixture) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&f.db.pool)
        .await
        .expect("insert user")
}

async fn token_for(f: &Fixture, uid: Uuid) -> String {
    f.state
        .sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

async fn ws_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .expect("workspace id")
}

async fn insert_folder(f: &Fixture, kind: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name, created_by) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(ws_id(f).await)
    .bind(kind)
    .bind(name)
    .bind(f.owner)
    .fetch_one(&f.db.pool)
    .await
    .expect("insert folder")
}

async fn grant_object(f: &Fixture, principal: Uuid, kind: &str, scope_id: Uuid, role: &str) {
    grant_with(f, principal, kind, scope_id, role, "allow").await;
}

async fn grant_with(
    f: &Fixture,
    principal: Uuid,
    kind: &str,
    scope_id: Uuid,
    role: &str,
    effect: &str,
) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, \
            effect, granted_by) \
         SELECT 'user', $2, r.id, 'object', $3, $4, $5, $6 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $1",
    )
    .bind(role)
    .bind(principal)
    .bind(kind)
    .bind(scope_id)
    .bind(effect)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .expect("grant object");
}

async fn rebuild(f: &mut Fixture) {
    let pdp = Arc::new(
        CedarPdp::build(f.db.clone(), &EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let mut st = f.state.clone();
    st.pdp = pdp;
    f.state = st.clone();
    f.app = sheets_app(st);
}

async fn set_folder(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    folder_id: Option<Uuid>,
) -> (StatusCode, Value) {
    f.call(
        "PATCH",
        &format!("/{wb}/folder"),
        tok,
        Some(json!({ "folder_id": folder_id })),
    )
    .await
}

async fn folder_of(f: &Fixture, wb: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT folder_id FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .expect("read folder_id")
}

/// The workbook row's concurrency counters and document, as stored.
async fn stored_version(f: &Fixture, wb: Uuid) -> (i64, i64, i64, i64, Value) {
    sqlx::query_as(
        "SELECT w.version, w.rev, w.layout_rev, w.doc_rev, v.doc FROM sheets.workbooks w \
           JOIN sheets.workbook_versions v ON v.workbook_id = w.id AND v.version = w.version \
          WHERE w.id = $1",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .expect("read workbook state")
}

#[tokio::test]
async fn set_folder_permissions_and_target_validation() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Sheets").await;

    // Viewer: reads, cannot move.
    let (s, v) = set_folder(&f, wb, &f.viewer_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "viewer move: {v}");
    assert_eq!(folder_of(&f, wb).await, None);

    // Editor who is not the owner and lacks sheet:manage: forbidden.
    let (s, v) = set_folder(&f, wb, &f.editor_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "editor without manage: {v}");
    assert_eq!(folder_of(&f, wb).await, None);

    // Owner moves it in, and the answer is the Ack shape.
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "owner move: {v}");
    assert_eq!(v, json!({ "ok": true }));
    assert_eq!(folder_of(&f, wb).await, Some(folder));

    // A manager (ws_admin, holds sheet:manage) moves it out.
    let (s, v) = set_folder(&f, wb, &f.admin_tok, None).await;
    assert_eq!(s, StatusCode::OK, "manage move to null: {v}");
    assert_eq!(folder_of(&f, wb).await, None);
    let (s, v) = set_folder(&f, wb, &f.admin_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "manage move in: {v}");

    // A person with only an object grant (Editor) reads the workbook but cannot move it.
    let guest = seed_user(&f).await;
    let guest_tok = token_for(&f, guest).await;
    grant_object(&f, guest, "sheet", wb, "ws_editor").await;
    let (s, v) = f.call("GET", &format!("/{wb}"), &guest_tok, None).await;
    assert_eq!(s, StatusCode::OK, "object grant reads: {v}");
    let (s, v) = set_folder(&f, wb, &guest_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "object grant cannot manage: {v}");
    assert_eq!(folder_of(&f, wb).await, Some(folder));

    // A chart folder is not a sheet folder.
    let chart_folder = insert_folder(&f, "chart", "Charts").await;
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(chart_folder)).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "chart folder: {v}");
    assert_eq!(folder_of(&f, wb).await, Some(folder));

    // A folder in another workspace is not visible.
    let other_owner = seed_user(&f).await;
    let other_slug = format!("ws-{}", Uuid::new_v4().simple());
    let other_ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Other', $2, 'active') RETURNING id",
    )
    .bind(&other_slug)
    .bind(other_owner)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let other_folder: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name) \
         VALUES ($1, 'sheet', 'Other sheets') RETURNING id",
    )
    .bind(other_ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(other_folder)).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "foreign workspace folder: {v}");
    assert_eq!(folder_of(&f, wb).await, Some(folder));

    // A missing folder id is 404.
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(Uuid::new_v4())).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "missing folder: {v}");
    assert_eq!(folder_of(&f, wb).await, Some(folder));

    // The list filters by folder for the caller.
    let (s, list) = f
        .call("GET", &format!("?folder_id={folder}"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK, "list: {list}");
    let items = list["items"].as_array().unwrap();
    assert!(
        items.iter().any(|i| i["id"] == wb.to_string()),
        "workbook is listed in its folder: {list}"
    );
}

#[tokio::test]
async fn a_folder_share_reads_a_workbook_only_while_it_is_inside() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Shared").await;
    let guest = seed_user(&f).await;
    let guest_tok = token_for(&f, guest).await;
    // Only a folder share (Viewer); no workspace membership, no object grant on the workbook.
    grant_object(&f, guest, "folder", folder, "ws_viewer").await;

    let (s, _) = f.call("GET", &format!("/{wb}"), &guest_tok, None).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "outside the shared folder the guest cannot read it"
    );

    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "move in: {v}");
    let (s, v) = f.call("GET", &format!("/{wb}"), &guest_tok, None).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "inside the shared folder the guest reads: {v}"
    );

    let (s, v) = set_folder(&f, wb, &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK, "move out: {v}");
    let (s, _) = f.call("GET", &format!("/{wb}"), &guest_tok, None).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "moved out of the shared folder the guest can no longer read it"
    );
}

#[tokio::test]
async fn a_trashed_workbook_moves_as_charts_do() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Folder").await;
    let (s, v) = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "trash: {v}");
    let before = stored_version(&f, wb).await;

    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "trashed workbook moves like charts: {v}");
    assert_eq!(folder_of(&f, wb).await, Some(folder));
    let after = stored_version(&f, wb).await;
    assert_eq!(
        (after.0, after.1, after.2, after.3, &after.4),
        (before.0, before.1, before.2, before.3, &before.4),
        "a folder move changes no version, rev, layout/doc counter or document"
    );

    // A viewer still cannot move a trashed workbook.
    let (s, _) = set_folder(&f, wb, &f.viewer_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn two_moves_at_once_leave_one_folder_and_keep_the_counters() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let a = insert_folder(&f, "sheet", "A").await;
    let b = insert_folder(&f, "sheet", "B").await;
    let before = stored_version(&f, wb).await;

    for round in 0..5 {
        let (a1, b1) = tokio::join!(
            set_folder(&f, wb, &f.owner_tok, Some(a)),
            set_folder(&f, wb, &f.owner_tok, Some(b)),
        );
        assert_eq!(a1.0, StatusCode::OK, "round {round} move a: {}", a1.1);
        assert_eq!(b1.0, StatusCode::OK, "round {round} move b: {}", b1.1);
        let landed = folder_of(&f, wb).await;
        assert!(
            landed == Some(a) || landed == Some(b),
            "round {round}: final folder {landed:?} is one of the two targets"
        );
        let after = stored_version(&f, wb).await;
        assert_eq!(
            (after.0, after.1, after.2, after.3, &after.4),
            (before.0, before.1, before.2, before.3, &before.4),
            "round {round}: counters and document stay"
        );
    }
}

#[tokio::test]
async fn a_move_does_not_touch_an_open_editing_lease_or_its_rev() {
    let f = fixture().await;
    let wb = s5_common::sheet_workbook(&f).await;
    let folder = insert_folder(&f, "sheet", "Folder").await;
    let client = Uuid::new_v4();
    let lease = s5_common::take(&f, wb, &f.editor_tok, client).await;
    let (before, etag_before) = s5_common::get_wb(&f, wb, &f.owner_tok).await;

    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "move: {v}");

    // The document, history version and ETag did not move.
    let (after, etag_after) = s5_common::get_wb(&f, wb, &f.owner_tok).await;
    assert_eq!(etag_after, etag_before, "the ETag (rev) stays");
    assert_eq!(
        after["version"], before["version"],
        "the history version stays"
    );
    assert_eq!(after["doc"], before["doc"], "the document stays");
    assert_eq!(after["folder_id"], json!(folder));

    // The editor still holds the lease and can save.
    let (s, state) = s5_common::edit_state(&f, wb, &f.editor_tok, client).await;
    assert_eq!(s, StatusCode::OK, "edit state: {state}");
    assert_eq!(state["status"], "held", "lease stays held: {state}");
    assert_eq!(state["holder"]["you"], true, "{state}");
    let (s, v) = s5_common::put_with(&f, wb, &f.editor_tok, Some(lease), None).await;
    assert_eq!(s, StatusCode::OK, "the holder still saves: {v}");
}

#[tokio::test]
async fn duplicate_keeps_the_folder_only_when_the_caller_may_write_there() {
    let mut f = fixture().await;
    let folder = insert_folder(&f, "sheet", "Shared").await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "move into folder: {v}");

    // A workspace Editor may write there: the copy keeps the folder.
    let (s, copy) = f
        .call(
            "POST",
            &format!("/{wb}/duplicate"),
            &f.editor_tok,
            Some(json!({ "name": "Copy keeps folder" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "duplicate: {copy}");
    assert_eq!(copy["folder_id"], json!(folder));

    // A deny grant that forbids only `sheet:write` on the folder: the caller may still read
    // the source and duplicate (workspace write), but may not write in the folder.
    let role_id: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) \
         VALUES ('workspace', $1, 'test deny sheet:write') RETURNING id",
    )
    .bind(format!("ws_deny_sheet_write_{}", Uuid::new_v4().simple()))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, 'sheet:write')")
        .bind(role_id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, \
            effect, granted_by) \
         VALUES ('user', $2, $1, 'object', 'folder', $3, 'deny', $4)",
    )
    .bind(role_id)
    .bind(f.editor)
    .bind(folder)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();

    // Rebuild the app's PDP so it carries the new role template.
    let pdp = Arc::new(
        CedarPdp::build(f.db.clone(), &EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let mut st = f.state.clone();
    st.pdp = pdp;
    f.state = st.clone();
    f.app = sheets_app(st);

    let (s, copy) = f
        .call(
            "POST",
            &format!("/{wb}/duplicate"),
            &f.editor_tok,
            Some(json!({ "name": "Copy drops folder" })),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "duplicate still works without write in the folder: {copy}"
    );
    assert_eq!(
        copy["folder_id"],
        Value::Null,
        "the copy does not keep a folder the caller may not write in"
    );
}

#[tokio::test]
async fn deleting_a_folder_leaves_its_workbooks_without_a_folder() {
    let f = fixture().await;
    let folder = insert_folder(&f, "sheet", "To delete").await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "move in: {v}");
    assert_eq!(folder_of(&f, wb).await, Some(folder));

    sqlx::query("DELETE FROM analytics.folders WHERE id = $1")
        .bind(folder)
        .execute(&f.db.pool)
        .await
        .expect("delete folder");

    assert_eq!(
        folder_of(&f, wb).await,
        None,
        "the workbook stays and becomes Uncategorized"
    );
    let (s, got) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK, "the workbook still reads: {got}");
    assert_eq!(got["folder_id"], Value::Null);
}

#[tokio::test]
async fn bookmarks_are_per_user_and_idempotent() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;

    let listed_for = |tok: String| {
        let f = &f;
        async move {
            let (s, list) = f.call("GET", "", &tok, None).await;
            assert_eq!(s, StatusCode::OK, "{list}");
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["id"] == wb.to_string())
                .cloned()
                .expect("workbook listed")
        }
    };
    assert_eq!(listed_for(f.viewer_tok.clone()).await["bookmarked"], false);

    // A viewer may bookmark what they can read; adding twice is idempotent.
    for _ in 0..2 {
        let (s, v) = f
            .call("POST", &format!("/{wb}/bookmark"), &f.viewer_tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "bookmark: {v}");
        assert_eq!(v, json!({ "ok": true }));
    }
    assert_eq!(
        listed_for(f.viewer_tok.clone()).await["bookmarked"],
        true,
        "the viewer sees their own bookmark"
    );
    assert_eq!(
        listed_for(f.editor_tok.clone()).await["bookmarked"],
        false,
        "another person's list is not bookmarked"
    );

    // Removing twice is also fine.
    for _ in 0..2 {
        let (s, v) = f
            .call("DELETE", &format!("/{wb}/bookmark"), &f.viewer_tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "unbookmark: {v}");
        assert_eq!(v, json!({ "ok": true }));
    }
    assert_eq!(listed_for(f.viewer_tok.clone()).await["bookmarked"], false);

    // A missing workbook is 404.
    let missing = Uuid::new_v4();
    let (s, _) = f
        .call("POST", &format!("/{missing}/bookmark"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Permanently deleting a workbook removes its bookmarks.
    let (s, _) = f
        .call("POST", &format!("/{wb}/bookmark"), &f.viewer_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK);
    for step in ["trash", ""] {
        let path = if step.is_empty() {
            format!("/{wb}")
        } else {
            format!("/{wb}/trash")
        };
        let method = if step.is_empty() { "DELETE" } else { "POST" };
        let (s, v) = f.call(method, &path, &f.owner_tok, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{method} {path}: {v}");
    }
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM analytics.bookmarks WHERE entity_type = 'sheet' AND entity_id = $1",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(rows, 0, "permanent delete purges the workbook's bookmarks");
}

#[tokio::test]
async fn moving_a_workbook_is_audited_with_its_version_and_folder() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Audited").await;
    f.drain_audit().await;

    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "move: {v}");
    let events = f.drain_audit().await;
    let detail = sheet_mutation(&events, "sheet.folder", wb)
        .unwrap_or_else(|| panic!("missing sheet.folder audit for {wb}: {events:?}"));
    assert_eq!(detail["version"], 1);
    assert_eq!(detail["folder_id"], json!(folder));
    assert_eq!(
        detail.get("old_folder_id"),
        Some(&Value::Null),
        "the audit names the old folder too: {detail}"
    );
    assert!(
        detail.get("doc").is_none(),
        "no document in audit: {detail}"
    );

    let (s, v) = set_folder(&f, wb, &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK, "move out: {v}");
    let events = f.drain_audit().await;
    let detail = sheet_mutation(&events, "sheet.folder", wb)
        .unwrap_or_else(|| panic!("missing sheet.folder audit out: {events:?}"));
    assert_eq!(detail["folder_id"], Value::Null);
    assert_eq!(detail["old_folder_id"], json!(folder));
}

#[tokio::test]
async fn a_creator_blocked_on_the_folder_cannot_move_the_workbook_out() {
    let mut f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Blocked for owner").await;
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "move in: {v}");

    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, \
            effect, granted_by) \
         SELECT 'user', $1, r.id, 'object', 'folder', $2, 'deny', $1 FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(f.owner)
    .bind(folder)
    .execute(&f.db.pool)
    .await
    .expect("deny the owner on the folder");
    rebuild(&mut f).await;

    let (s, v) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "blocked from reading: {v}");
    let (s, v) = set_folder(&f, wb, &f.owner_tok, None).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "a blocked creator cannot move the workbook out: {v}"
    );
    assert_eq!(
        folder_of(&f, wb).await,
        Some(folder),
        "the workbook stays in the folder"
    );
    let (s, v) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "still blocked after the refused move: {v}"
    );
}

#[tokio::test]
async fn a_creator_demoted_to_viewer_cannot_move_into_a_folder_shared_as_editor() {
    let mut f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Shared as editor").await;
    let ws = ws_id(&f).await;
    sqlx::query(
        "UPDATE access_grants SET role_id = \
           (SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_viewer') \
         WHERE principal_type = 'user' AND principal_id = $1 \
           AND scope_type = 'workspace' AND scope_id = $2",
    )
    .bind(f.owner)
    .bind(ws)
    .execute(&f.db.pool)
    .await
    .expect("demote the creator to viewer");
    grant_object(&f, f.owner, "folder", folder, "ws_editor").await;
    rebuild(&mut f).await;

    let (s, v) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK, "a viewer still reads the workbook: {v}");
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "a viewer creator cannot move the workbook into the folder shared as Editor: {v}"
    );
    assert_eq!(
        folder_of(&f, wb).await,
        None,
        "the workbook stays Uncategorized"
    );
}

#[tokio::test]
async fn the_folder_fk_migration_clears_a_dangling_folder_and_runs_twice() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let orphan = Uuid::new_v4();
    let migration = include_str!("../../../migrations/0317_sheets_folder_fk.sql");

    let mut tx = f.db.pool.begin().await.expect("begin");
    sqlx::query("ALTER TABLE sheets.workbooks DROP CONSTRAINT workbooks_folder_id_fkey")
        .execute(&mut *tx)
        .await
        .expect("drop fk to recreate the pre-migration state");
    sqlx::query("UPDATE sheets.workbooks SET folder_id = $1 WHERE id = $2")
        .bind(orphan)
        .bind(wb)
        .execute(&mut *tx)
        .await
        .expect("point the workbook at a folder that is gone");

    sqlx::raw_sql(migration)
        .execute(&mut *tx)
        .await
        .expect("a dangling folder_id must not fail the constraint");
    sqlx::raw_sql(migration)
        .execute(&mut *tx)
        .await
        .expect("the migration runs twice");

    let folder: Option<Uuid> =
        sqlx::query_scalar("SELECT folder_id FROM sheets.workbooks WHERE id = $1")
            .bind(wb)
            .fetch_one(&mut *tx)
            .await
            .expect("read folder_id");
    assert_eq!(
        folder, None,
        "a workbook whose folder is gone becomes Uncategorized"
    );
    let on_delete: Option<String> = sqlx::query_scalar(
        "SELECT confdeltype::text FROM pg_constraint \
          WHERE conrelid = 'sheets.workbooks'::regclass \
            AND conname = 'workbooks_folder_id_fkey'",
    )
    .fetch_one(&mut *tx)
    .await
    .expect("the foreign key is back");
    assert_eq!(on_delete.as_deref(), Some("n"), "ON DELETE SET NULL");
    tx.rollback().await.expect("rollback");
}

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

fn folder_app(f: &Fixture) -> axum::Router {
    let db = f.db.clone();
    let secrets = egret_secrets::SecretStore::new(db.clone(), None);
    egret_bi::folder_router().with_state(BiState {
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

async fn folder_call(
    f: &Fixture,
    method: &str,
    path: &str,
    tok: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(format!("/ws/{}/folders/sheets{path}", f.slug))
        .header("Cookie", format!("egret_session={tok}"));
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = folder_app(f)
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, json)
}

async fn deny_folder(f: &Fixture, uid: Uuid, folder: Uuid) {
    grant_with(f, uid, "folder", folder, "ws_editor", "deny").await;
}

async fn folder_name(f: &Fixture, folder: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT name FROM analytics.folders WHERE id = $1")
        .bind(folder)
        .fetch_optional(&f.db.pool)
        .await
        .expect("read folder name")
}

#[tokio::test]
async fn a_blocked_editor_cannot_delete_or_rename_a_sheet_folder_and_stays_blocked() {
    let mut f = fixture().await;
    let folder = insert_folder(&f, "sheet", "Locked").await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::OK, "move in: {v}");
    deny_folder(&f, f.owner, folder).await;
    rebuild(&mut f).await;

    let (s, v) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "blocked before: {v}");

    let (s, v) = folder_call(&f, "DELETE", &format!("/{folder}"), &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "blocked delete: {v}");
    assert_eq!(
        folder_name(&f, folder).await.as_deref(),
        Some("Locked"),
        "folder still exists after the refused delete"
    );

    let (s, v) = folder_call(
        &f,
        "PATCH",
        &format!("/{folder}"),
        &f.owner_tok,
        Some(json!({ "name": "Renamed" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "blocked rename: {v}");
    assert_eq!(
        folder_name(&f, folder).await.as_deref(),
        Some("Locked"),
        "folder name unchanged"
    );

    let (s, v) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "still blocked: {v}");
    assert_eq!(folder_of(&f, wb).await, Some(folder));

    // An admin may delete it, but only once the folder carries no active block:
    // deleting it with the block still on it would give the blocked person access.
    let (s, v) = folder_call(&f, "DELETE", &format!("/{folder}"), &f.admin_tok, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "delete with active block: {v}");
    assert_eq!(v["code"], "folder_has_blocks", "{v}");
    let sentence = v["error"].as_str().unwrap_or("").to_lowercase();
    assert!(
        sentence.contains("blocked") && sentence.contains("remove"),
        "the refusal names what to do: {v}"
    );
    assert_eq!(folder_name(&f, folder).await.as_deref(), Some("Locked"));
    let (s, v) = folder_call(&f, "DELETE", &format!("/{folder}"), &f.admin_tok, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "still refused: {v}");

    sqlx::query(
        "DELETE FROM access_grants \
         WHERE scope_type = 'object' AND object_type = 'folder' AND scope_id = $1 AND effect = 'deny'",
    )
    .bind(folder)
    .execute(&f.db.pool)
    .await
    .expect("remove block");
    rebuild(&mut f).await;
    let (s, v) = folder_call(&f, "DELETE", &format!("/{folder}"), &f.admin_tok, None).await;
    assert_eq!(s, StatusCode::OK, "delete after removing block: {v}");
    assert_eq!(folder_name(&f, folder).await, None);
    assert_eq!(folder_of(&f, wb).await, None);
    let (s, v) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK, "unblocked then deleted: {v}");
}

#[tokio::test]
async fn a_blocked_creator_cannot_create_a_workbook_inside_the_folder() {
    let mut f = fixture().await;
    let folder = insert_folder(&f, "sheet", "Blocked for creation").await;
    deny_folder(&f, f.owner, folder).await;
    rebuild(&mut f).await;
    let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [f.tab("t1", "orders")] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": "planted", "folder_id": folder, "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "create in blocked folder: {v}");
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbooks WHERE folder_id = $1")
            .bind(folder)
            .fetch_one(&f.db.pool)
            .await
            .expect("count workbooks");
    assert_eq!(count, 0, "nothing was planted in the blocked folder");

    let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [f.tab("t1", "orders")] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.editor_tok,
            Some(json!({ "name": "allowed", "folder_id": folder, "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "an unblocked editor creates: {v}");
}

#[tokio::test]
async fn a_blocked_creator_cannot_move_a_workbook_into_the_folder() {
    let mut f = fixture().await;
    let folder = insert_folder(&f, "sheet", "Blocked target").await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    deny_folder(&f, f.owner, folder).await;
    rebuild(&mut f).await;
    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "move into blocked folder: {v}");
    assert_eq!(
        folder_of(&f, wb).await,
        None,
        "workbook stays Uncategorized"
    );
}

#[tokio::test]
async fn a_folder_the_caller_may_not_write_answers_folder_write_required() {
    let mut f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Closed").await;
    deny_folder(&f, f.owner, folder).await;
    rebuild(&mut f).await;

    let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [f.tab("t1", "orders")] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": "Planted", "folder_id": folder, "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "create: {v}");
    assert_eq!(v["code"], "folder_write_required", "create: {v}");
    assert_eq!(v["error"], "You need write access to this folder.");

    let (s, v) = set_folder(&f, wb, &f.owner_tok, Some(folder)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "move: {v}");
    assert_eq!(v["code"], "folder_write_required", "move: {v}");
    assert_eq!(folder_of(&f, wb).await, None);
}

#[tokio::test]
async fn a_move_into_a_folder_being_deleted_is_404() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let folder = insert_folder(&f, "sheet", "Going").await;
    let held = egret_test_db::FolderBeingDeleted::start(&f.db.pool, folder).await;
    let ((s, v), ()) = tokio::join!(
        set_folder(&f, wb, &f.owner_tok, Some(folder)),
        held.commit_when_awaited(&f.db.pool)
    );
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(folder_of(&f, wb).await, None);
}
