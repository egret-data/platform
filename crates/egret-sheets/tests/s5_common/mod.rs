//! Shared helpers of the S5 lease tests (B2), over the S4 fixture in `common`. Tests change the
//! lease row's timestamps with `clock_timestamp()`; they never sleep.
#![allow(dead_code)]

use axum::http::{HeaderMap, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::Fixture;

pub const LEASE: &str = "x-egret-sheet-lease";
pub const WRITE: &str = "x-egret-sheet-write";

pub fn sheet_tab(key: &str, name: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "sheet", "columns": [], "order": [],
            "frozen": { "columns": 0 }, "sort": [], "filters": [] })
}

/// A workbook the owner creates with one sheet tab `s1`.
pub async fn sheet_workbook(f: &Fixture) -> Uuid {
    let doc = json!({ "schema": 1, "active_tab": "s1", "tabs": [sheet_tab("s1", "Sheet 1")] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
}

pub async fn start(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> (StatusCode, Value) {
    f.call(
        "POST",
        &format!("/{wb}/edit/start"),
        tok,
        Some(json!({ "client": client })),
    )
    .await
}

/// Start and return the lease id; panics unless granted.
pub async fn take(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> Uuid {
    let (s, v) = start(f, wb, tok, client).await;
    assert_eq!(s, StatusCode::OK, "start: {v}");
    Uuid::parse_str(v["lease_id"].as_str().unwrap()).unwrap()
}

pub async fn renew(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    client: Uuid,
    lease: Uuid,
) -> (StatusCode, Value) {
    f.call(
        "POST",
        &format!("/{wb}/edit/renew"),
        tok,
        Some(json!({ "client": client, "lease_id": lease })),
    )
    .await
}

pub async fn release(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    client: Uuid,
    lease: Uuid,
) -> (StatusCode, Value) {
    f.call(
        "POST",
        &format!("/{wb}/edit/release"),
        tok,
        Some(json!({ "client": client, "lease_id": lease })),
    )
    .await
}

pub async fn edit_state(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> (StatusCode, Value) {
    f.call("GET", &format!("/{wb}/edit?client={client}"), tok, None)
        .await
}

/// The workbook as `tok` reads it, and its ETag.
pub async fn get_wb(f: &Fixture, wb: Uuid, tok: &str) -> (Value, String) {
    let (s, h, v) = f.call_with("GET", &format!("/{wb}"), tok, &[], None).await;
    assert_eq!(s, StatusCode::OK, "get: {v}");
    (v, h["etag"].to_str().unwrap().to_string())
}

/// Lease headers for a request.
pub fn heads<'a>(
    etag: &'a str,
    lease: Option<&'a str>,
    write: Option<&'a str>,
) -> Vec<(&'static str, &'a str)> {
    let mut h = vec![("if-match", etag)];
    if let Some(l) = lease {
        h.push((LEASE, l));
    }
    if let Some(w) = write {
        h.push((WRITE, w));
    }
    h
}

/// PUT the stored document back renamed (a guarded write that changes no tab key).
pub async fn put_named(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    extra: &[(&'static str, &str)],
    name: &str,
) -> (StatusCode, HeaderMap, Value) {
    let (cur, etag) = get_wb(f, wb, tok).await;
    let mut h: Vec<(&str, &str)> = vec![("if-match", etag.as_str())];
    h.extend(extra.iter().copied());
    f.call_with(
        "PUT",
        &format!("/{wb}"),
        tok,
        &h,
        Some(json!({ "name": name, "doc": cur["doc"] })),
    )
    .await
}

/// PUT with lease headers and the current ETag.
pub async fn put_with(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    lease: Option<Uuid>,
    write: Option<Uuid>,
) -> (StatusCode, Value) {
    let l = lease.map(|u| u.to_string());
    let w = write.map(|u| u.to_string());
    let mut extra = Vec::new();
    if let Some(l) = &l {
        extra.push((LEASE, l.as_str()));
    }
    if let Some(w) = &w {
        extra.push((WRITE, w.as_str()));
    }
    let (s, _, v) = put_named(f, wb, tok, &extra, &format!("n {}", Uuid::new_v4())).await;
    (s, v)
}

/// The holder's lease ran out `secs` seconds ago (negative: runs out in `-secs`).
pub async fn expire(f: &Fixture, wb: Uuid, secs: f64) {
    sqlx::query(
        "UPDATE sheets.edit_leases \
            SET expires_at = clock_timestamp() - make_interval(secs => $2) \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .bind(secs)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

/// Seconds until the stored lease expires (by the database clock).
pub async fn expires_in(f: &Fixture, wb: Uuid) -> Option<f64> {
    sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM (expires_at - clock_timestamp()))::float8 \
           FROM sheets.edit_leases WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_optional(&f.db.pool)
    .await
    .unwrap()
    .flatten()
}

pub async fn lease_rows(f: &Fixture, wb: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.edit_leases WHERE workbook_id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// `(rev, version, layout_rev, doc_rev)` as stored.
pub async fn revs(f: &Fixture, wb: Uuid) -> (i64, i64, i64, i64) {
    sqlx::query_as("SELECT rev, version, layout_rev, doc_rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

pub async fn versions(f: &Fixture, wb: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// A hand-over of B3, written by hand: reserved for `to` (user, client) after a release
/// `ago` seconds back.
pub async fn reserve_for(f: &Fixture, wb: Uuid, to: Uuid, client: Uuid, ago: f64) {
    sqlx::query(
        "INSERT INTO sheets.edit_leases (workbook_id, to_user, to_client, to_reason, to_deadline) \
         VALUES ($1, $2, $3, 'request', clock_timestamp() - make_interval(secs => $4)) \
         ON CONFLICT (workbook_id) DO UPDATE SET lease_id = NULL, holder_user = NULL, \
             holder_client = NULL, expires_at = NULL, to_user = EXCLUDED.to_user, \
             to_client = EXCLUDED.to_client, to_reason = EXCLUDED.to_reason, \
             to_deadline = EXCLUDED.to_deadline",
    )
    .bind(wb)
    .bind(to)
    .bind(client)
    .bind(ago)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

/// A user outside the workspace who holds a viewer grant on another workbook only, so the
/// workspace admits them as a guest and this workbook is one they cannot read.
pub async fn guest(f: &Fixture, other_wb: Uuid) -> (Uuid, String) {
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("g_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    grant_object(f, other_wb, uid, "ws_viewer").await;
    let tok = f
        .state
        .sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .unwrap()
        .token;
    (uid, tok)
}

pub async fn grant_object(f: &Fixture, wb: Uuid, uid: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, scope_id, object_type) \
         SELECT 'user', $2, r.id, 'object', $1, 'sheet' FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3",
    )
    .bind(wb)
    .bind(uid)
    .bind(role)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

/// Move `uid`'s workspace role to `role` (e.g. revoke `sheet:write` with `ws_viewer`).
pub async fn set_ws_role(f: &Fixture, uid: Uuid, role: &str) {
    sqlx::query(
        "UPDATE access_grants SET role_id = (SELECT id FROM roles \
                WHERE scope = 'workspace' AND name = $2) \
          WHERE principal_id = $1 AND scope_type = 'workspace'",
    )
    .bind(uid)
    .bind(role)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

/// A workbook in a second workspace, inserted directly.
pub async fn foreign_workbook(f: &Fixture) -> Uuid {
    let ws2: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Other', $2, 'active') RETURNING id",
    )
    .bind(format!("ws-{}", Uuid::new_v4().simple()))
    .bind(f.owner)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let id = Uuid::new_v4();
    let doc = json!({ "schema": 1, "active_tab": "s1", "tabs": [sheet_tab("s1", "Sheet 1")] });
    sqlx::query(
        "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by, version) \
         VALUES ($1, $2, 'Other', $3, 1)",
    )
    .bind(id)
    .bind(ws2)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author) \
         VALUES ($1, 1, $2, $3)",
    )
    .bind(id)
    .bind(doc)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    id
}
