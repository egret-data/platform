//! S5 B7a: mention candidates, mentions in comments, the caller's mention list and retention
//! (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §7.4, §7.5, §9.1). DB-gated.
//!
//! The one rule that matters most: a person who cannot read the workbook gets exactly the answer
//! an unknown id gets, and nothing is written (no comment, no mention row, no audit row).

mod common;
mod s5_common;

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use egret_auth::pdp::CedarPdp;
use egret_core::authz::{Decision, Pdp, Resource, Subject};
use egret_sheets::audit;
use egret_sheets::collab::mentions::{can_read_as, prune_mentions};
use egret_sheets::sheets_app;
use serde_json::{json, Value};
use uuid::Uuid;

use common::{fixture, fixture_fresh, sheet_mutation, Fixture};
use s5_common::*;

const CANARY: &str = "CANARY_7f3a";

fn cell(r: u32, c: u32) -> Value {
    json!({ "kind": "cell", "tab": "s1", "r": r, "c": c })
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or("")
}

async fn workspace_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

async fn rebuild(f: &mut Fixture) {
    f.state.pdp = Arc::new(
        CedarPdp::build(f.db.clone(), &egret_events::EventBus::new())
            .await
            .unwrap(),
    );
    f.app = sheets_app(f.state.clone());
}

/// A workspace member named `name` with the built-in role `role`.
async fn member(f: &Fixture, name: &str, role: &str) -> (Uuid, String) {
    let ws = workspace_id(f).await;
    let uid: Uuid = sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, $2) RETURNING id",
    )
    .bind(format!("m_{}@egret.local", Uuid::new_v4().simple()))
    .bind(name)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = $3",
    )
    .bind(ws)
    .bind(uid)
    .bind(role)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let tok = f
        .state
        .sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .unwrap()
        .token;
    (uid, tok)
}

/// `uid` may not read `wb` although the workspace role would let them.
async fn deny_read(f: &mut Fixture, wb: Uuid, uid: Uuid) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
         SELECT 'user', $1, r.id, 'object', 'sheet', $2, 'deny' FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_viewer'",
    )
    .bind(uid)
    .bind(wb)
    .execute(&f.db.pool)
    .await
    .unwrap();
    rebuild(f).await;
}

fn mark(id: Uuid) -> String {
    format!("@[{id}]")
}

async fn post(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    body: &str,
    mentions: &[Uuid],
) -> (StatusCode, Value) {
    let rev = revs(f, wb).await.0;
    f.call(
        "POST",
        &format!("/{wb}/comments"),
        tok,
        Some(json!({ "rev": rev, "anchor": cell(0, 0), "body": body, "mentions": mentions })),
    )
    .await
}

async fn reply(
    f: &Fixture,
    wb: Uuid,
    th: &str,
    tok: &str,
    body: &str,
    mentions: &[Uuid],
) -> (StatusCode, Value) {
    f.call(
        "POST",
        &format!("/{wb}/comments/{th}/replies"),
        tok,
        Some(json!({ "body": body, "mentions": mentions })),
    )
    .await
}

async fn edit(
    f: &Fixture,
    wb: Uuid,
    th: &str,
    c: &str,
    tok: &str,
    body: &str,
    mentions: &[Uuid],
) -> (StatusCode, Value) {
    f.call(
        "PUT",
        &format!("/{wb}/comments/{th}/replies/{c}"),
        tok,
        Some(json!({ "body": body, "mentions": mentions })),
    )
    .await
}

async fn candidates(f: &Fixture, wb: Uuid, tok: &str, q: &str) -> (StatusCode, Value) {
    f.call(
        "GET",
        &format!("/{wb}/mention-candidates?q={}", q.replace('%', "%25")),
        tok,
        None,
    )
    .await
}

fn people(v: &Value) -> Vec<Uuid> {
    v["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| Uuid::parse_str(p["id"].as_str().unwrap()).unwrap())
        .collect()
}

async fn count(f: &Fixture, sql: &'static str, id: Uuid) -> i64 {
    sqlx::query_scalar(sql)
        .bind(id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

const COMMENTS_OF_WB: &str = "SELECT count(*) FROM sheets.comments c \
     JOIN sheets.comment_threads t ON t.id = c.thread_id WHERE t.workbook_id = $1";
const MENTIONS_OF_WB: &str = "SELECT count(*) FROM sheets.comment_mentions m \
     JOIN sheets.comments c ON c.id = m.comment_id \
     JOIN sheets.comment_threads t ON t.id = c.thread_id WHERE t.workbook_id = $1";

// ---------------------------------------------------------------------------------------------
// Policies for the tests
// ---------------------------------------------------------------------------------------------

/// Answers like `inner`, and keeps the subject of every audited `authorize`. Like the real
/// auditing decorator, `probe` is not audited.
struct Recording {
    inner: Arc<dyn Pdp>,
    asked: Arc<Mutex<Vec<Uuid>>>,
}

#[async_trait::async_trait]
impl Pdp for Recording {
    async fn authorize(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        self.asked.lock().unwrap().push(subject.user_id.0);
        self.inner.authorize(subject, action, resource).await
    }

    async fn probe(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        self.inner.authorize(subject, action, resource).await
    }
}

/// Fails for `user`, answers like `inner` for everyone else: a lookup that breaks for the one
/// person the author names.
struct FailsFor {
    inner: Arc<dyn Pdp>,
    user: Uuid,
}

#[async_trait::async_trait]
impl Pdp for FailsFor {
    async fn authorize(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        if subject.user_id.0 == self.user {
            return Err(egret_core::Error::Internal(anyhow::anyhow!(
                "lookup failed"
            )));
        }
        self.inner.authorize(subject, action, resource).await
    }

    async fn probe(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        self.authorize(subject, action, resource).await
    }
}

// ---------------------------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn candidates_are_active_members_who_can_read_this_workbook() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let other = sheet_workbook(&f).await;
    let (denied, _) = member(&f, "Denied Dan", "ws_viewer").await;
    let (gone, _) = member(&f, "Gone Gail", "ws_viewer").await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(gone)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (guest_id, _) = guest(&f, other).await;
    sqlx::query("UPDATE users SET name = 'Guest Gus' WHERE id = $1")
        .bind(guest_id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    deny_read(&mut f, wb, denied).await;

    let (s, v) = candidates(&f, wb, &f.editor_tok, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let got = people(&v);
    for who in [f.owner, f.editor, f.viewer, f.admin] {
        assert!(got.contains(&who), "member {who} is listed: {v}");
    }
    for (who, why) in [
        (denied, "denied on this workbook"),
        (gone, "deactivated"),
        (guest_id, "a guest"),
    ] {
        assert!(!got.contains(&who), "{why} is not listed: {v}");
    }
}

#[tokio::test]
async fn candidates_are_at_most_ten_and_q_is_literal() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    for i in 0..12 {
        member(&f, &format!("Bulk Person {i:02}"), "ws_viewer").await;
    }
    let (_, pct) = member(&f, "Half 50% off", "ws_viewer").await;
    let _ = pct;
    let (under, _) = member(&f, "Under a_b", "ws_viewer").await;
    let (plain, _) = member(&f, "Under axb", "ws_viewer").await;

    let (s, v) = candidates(&f, wb, &f.editor_tok, "Bulk").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(people(&v).len(), 10, "{v}");

    let (_, v) = candidates(&f, wb, &f.editor_tok, "%").await;
    let names: Vec<&str> = v["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Half 50% off"], "% is not a wildcard: {v}");

    let (_, v) = candidates(&f, wb, &f.editor_tok, "a_b").await;
    assert_eq!(people(&v), vec![under], "_ is not a wildcard: {v}");
    assert!(!people(&v).contains(&plain));
}

#[tokio::test]
async fn a_hint_appears_only_when_two_shown_names_are_equal() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    member(&f, "Twin Sam", "ws_viewer").await;
    member(&f, "Twin Sam", "ws_viewer").await;
    member(&f, "Twin Solo", "ws_viewer").await;
    let (_, v) = candidates(&f, wb, &f.editor_tok, "Twin").await;
    let list = v["people"].as_array().unwrap();
    assert_eq!(list.len(), 3, "{v}");
    for p in list {
        match p["name"].as_str().unwrap() {
            "Twin Sam" => assert!(
                p["hint"].as_str().is_some_and(|h| h.starts_with("m_")),
                "equal names get the mail name: {v}"
            ),
            _ => assert!(p["hint"].is_null(), "a unique name has no hint: {v}"),
        }
    }
}

#[tokio::test]
async fn candidates_need_the_comment_right_and_a_readable_workbook() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (_, read_only) = custom_member(&mut f, &["sheet:read"]).await;
    let (s, v) = candidates(&f, wb, &read_only, "").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::FORBIDDEN, "comment_forbidden"),
        "{v}"
    );
    let (_, comment_only) = custom_member(&mut f, &["sheet:comment"]).await;
    let (s, _) = candidates(&f, wb, &comment_only, "").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "the comment right never reads");
    let (s, _) = candidates(&f, Uuid::new_v4(), &f.editor_tok, "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// A workspace member holding a custom role with exactly `perms`.
async fn custom_member(f: &mut Fixture, perms: &[&str]) -> (Uuid, String) {
    let ws = workspace_id(f).await;
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("c_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(format!("custom_{}", Uuid::new_v4().simple()))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    for p in perms {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(*p)
            .execute(&f.db.pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         VALUES ('user', $1, $2, 'workspace', $3)",
    )
    .bind(uid)
    .bind(role)
    .bind(ws)
    .execute(&f.db.pool)
    .await
    .unwrap();
    rebuild(f).await;
    let tok = f
        .state
        .sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .unwrap()
        .token;
    (uid, tok)
}

// ---------------------------------------------------------------------------------------------
// can_read_as
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn can_read_as_is_false_for_everyone_who_cannot_read() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let other = sheet_workbook(&f).await;
    let ws = workspace_id(&f).await;
    let (denied, _) = member(&f, "Denied", "ws_viewer").await;
    let (gone, _) = member(&f, "Gone", "ws_viewer").await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(gone)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (guest_id, _) = guest(&f, other).await;
    deny_read(&mut f, wb, denied).await;
    let st = &f.state;

    assert!(can_read_as(st, ws, f.editor, wb).await, "a member reads");
    assert!(!can_read_as(st, ws, denied, wb).await, "deny wins");
    assert!(!can_read_as(st, ws, gone, wb).await, "deactivated");
    assert!(!can_read_as(st, ws, guest_id, wb).await, "guest");
    assert!(
        !can_read_as(st, ws, Uuid::new_v4(), wb).await,
        "unknown user"
    );
    assert!(
        !can_read_as(st, ws, f.editor, Uuid::new_v4()).await,
        "unknown workbook"
    );
    assert!(
        !can_read_as(st, Uuid::new_v4(), f.editor, wb).await,
        "another workspace"
    );
    let foreign = foreign_workbook(&f).await;
    assert!(
        !can_read_as(st, ws, f.editor, foreign).await,
        "a workbook of another workspace"
    );
    sqlx::query("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    assert!(!can_read_as(st, ws, f.editor, wb).await, "in the trash");
}

// ---------------------------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn mention_without_access_equals_unknown_id() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let other = sheet_workbook(&f).await;
    let (denied, _) = member(&f, "Denied", "ws_viewer").await;
    let (gone, _) = member(&f, "Gone", "ws_viewer").await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(gone)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (guest_id, _) = guest(&f, other).await;
    deny_read(&mut f, wb, denied).await;
    let asked = Arc::new(Mutex::new(Vec::new()));
    f.state.pdp = Arc::new(Recording {
        inner: f.state.pdp.clone(),
        asked: asked.clone(),
    });
    f.app = sheets_app(f.state.clone());
    f.drain_audit().await;

    let unknown = Uuid::new_v4();
    let (want_s, want_v) = post(&f, wb, &f.owner_tok, &mark(unknown), &[unknown]).await;
    assert_eq!(
        (want_s, code(&want_v)),
        (StatusCode::BAD_REQUEST, "mention_no_access"),
        "{want_v}"
    );
    for (who, why) in [
        (denied, "denied"),
        (gone, "deactivated"),
        (guest_id, "guest"),
    ] {
        let (s, v) = post(&f, wb, &f.owner_tok, &format!("hi {}", mark(who)), &[who]).await;
        assert_eq!(s, want_s, "{why}: {v}");
        assert_eq!(
            v, want_v,
            "{why}: the body is the same as for an unknown id"
        );
        assert!(
            !v.to_string().contains(&who.to_string()),
            "{why}: no id in the answer"
        );
    }
    assert_eq!(count(&f, COMMENTS_OF_WB, wb).await, 0, "no comment");
    assert_eq!(count(&f, MENTIONS_OF_WB, wb).await, 0, "no mention");
    let events = f.drain_audit().await;
    assert!(
        sheet_mutation(&events, audit::COMMENT_CREATE, wb).is_none(),
        "no audit row: {events:?}"
    );
    let asked = asked.lock().unwrap().clone();
    assert!(
        asked.iter().all(|u| *u == f.owner),
        "only the caller's own decisions are audited, not those about the people named: {asked:?}"
    );

    // The same on a reply and on an edit: the answer is the same and the text is unchanged.
    let (s, t) = post(&f, wb, &f.owner_tok, "first", &[]).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    let th = t["id"].as_str().unwrap().to_string();
    let first = t["comments"][0]["id"].as_str().unwrap().to_string();
    let (s, v) = reply(&f, wb, &th, &f.owner_tok, &mark(denied), &[denied]).await;
    assert_eq!((s, &v), (want_s, &want_v));
    let (s, v) = edit(&f, wb, &th, &first, &f.owner_tok, &mark(denied), &[denied]).await;
    assert_eq!((s, &v), (want_s, &want_v));
    let body: String = sqlx::query_scalar("SELECT body FROM sheets.comments WHERE id = $1")
        .bind(Uuid::parse_str(&first).unwrap())
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(body, "first");
    assert_eq!(count(&f, COMMENTS_OF_WB, wb).await, 1);
    assert_eq!(count(&f, MENTIONS_OF_WB, wb).await, 0);
}

#[tokio::test]
async fn a_lookup_error_is_not_access() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let mut f = f;
    f.state.pdp = Arc::new(FailsFor {
        inner: f.state.pdp.clone(),
        user: f.editor,
    });
    f.app = sheets_app(f.state.clone());
    let ws = workspace_id(&f).await;
    assert!(
        !can_read_as(&f.state, ws, f.editor, wb).await,
        "an error is false"
    );
    assert!(
        can_read_as(&f.state, ws, f.viewer, wb).await,
        "others are unaffected"
    );
    let (s, v) = post(&f, wb, &f.owner_tok, &mark(f.editor), &[f.editor]).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "mention_no_access"),
        "{v}"
    );
    assert_eq!(count(&f, COMMENTS_OF_WB, wb).await, 0);
    let (s, v) = post(&f, wb, &f.owner_tok, &mark(f.viewer), &[f.viewer]).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
}

#[tokio::test]
async fn the_marks_in_the_text_and_the_ids_must_be_the_same_set() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (e, v) = (f.editor, f.viewer);
    for (what, body, ids) in [
        ("id without a mark", "hello".to_string(), vec![e]),
        ("mark without an id", mark(e), vec![]),
        ("other id", mark(e), vec![v]),
        ("one of two", format!("{} {}", mark(e), mark(v)), vec![e]),
    ] {
        let (s, out) = post(&f, wb, &f.owner_tok, &body, &ids).await;
        assert_eq!(
            (s, code(&out)),
            (StatusCode::BAD_REQUEST, "invalid_input"),
            "{what}: {out}"
        );
    }
    assert_eq!(count(&f, COMMENTS_OF_WB, wb).await, 0);
    // A person named twice is one mention.
    let (s, out) = post(
        &f,
        wb,
        &f.owner_tok,
        &format!("{} {}", mark(e), mark(e)),
        &[e, e],
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    assert_eq!(count(&f, MENTIONS_OF_WB, wb).await, 1);
    // More than 20 stays refused.
    let many: Vec<Uuid> = (0..21).map(|_| Uuid::new_v4()).collect();
    let body: String = many.iter().map(|i| mark(*i)).collect();
    let (s, out) = post(&f, wb, &f.owner_tok, &body, &many).await;
    assert_eq!(
        (s, code(&out)),
        (StatusCode::BAD_REQUEST, "invalid_input"),
        "{out}"
    );
}

#[tokio::test]
async fn a_rename_is_followed_and_the_audit_holds_a_count_only() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    sqlx::query("UPDATE users SET name = 'Edi Old' WHERE id = $1")
        .bind(f.editor)
        .execute(&f.db.pool)
        .await
        .unwrap();
    f.drain_audit().await;
    let body = format!("{CANARY} {}", mark(f.editor));
    let (s, t) = post(&f, wb, &f.owner_tok, &body, &[f.editor]).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    assert_eq!(t["comments"][0]["body"], json!(body));
    assert_eq!(
        t["comments"][0]["mentions"],
        json!([{ "id": f.editor, "name": "Edi Old" }])
    );
    let events = f.drain_audit().await;
    let detail = sheet_mutation(&events, audit::COMMENT_CREATE, wb).expect("audit row");
    assert_eq!(detail["mentions"], 1, "{detail}");
    assert!(!detail.to_string().contains(CANARY));
    assert!(
        !detail.to_string().contains(&f.editor.to_string()),
        "no person in the audit"
    );

    sqlx::query("UPDATE users SET name = 'Edi New' WHERE id = $1")
        .bind(f.editor)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, v) = f
        .call(
            "GET",
            &format!("/{wb}/comments/{}", t["id"].as_str().unwrap()),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["comments"][0]["mentions"][0]["name"], "Edi New");
}

#[tokio::test]
async fn an_edit_adds_rows_only_for_new_people_and_self_makes_none() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let both = format!("{} {} {}", mark(f.owner), mark(f.editor), "x");
    let (s, t) = post(&f, wb, &f.owner_tok, &both, &[f.owner, f.editor]).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    assert_eq!(count(&f, MENTIONS_OF_WB, wb).await, 1, "self makes no row");
    let (th, c) = (
        t["id"].as_str().unwrap().to_string(),
        t["comments"][0]["id"].as_str().unwrap().to_string(),
    );
    let cid = Uuid::parse_str(&c).unwrap();
    // The editor reads it; an edit that keeps them does not make them unread again.
    sqlx::query("UPDATE sheets.comment_mentions SET read_at = now() WHERE comment_id = $1")
        .bind(cid)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let more = format!("{} {} edited", mark(f.editor), mark(f.viewer));
    let (s, v) = edit(&f, wb, &th, &c, &f.owner_tok, &more, &[f.editor, f.viewer]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let rows: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT user_id, read_at IS NOT NULL FROM sheets.comment_mentions \
          WHERE comment_id = $1 ORDER BY user_id",
    )
    .bind(cid)
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    let mut want = vec![(f.editor, true), (f.viewer, false)];
    want.sort();
    assert_eq!(
        rows, want,
        "the editor's row is kept as it was; the viewer's is new"
    );
    // Taking a person out takes their row out.
    let (s, v) = edit(&f, wb, &th, &c, &f.owner_tok, "nobody", &[]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(count(&f, MENTIONS_OF_WB, wb).await, 0);
}

// ---------------------------------------------------------------------------------------------
// The list
// ---------------------------------------------------------------------------------------------

async fn mentions(f: &Fixture, tok: &str, query: &str) -> Value {
    let (s, v) = f.call("GET", &format!("/mentions{query}"), tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

#[tokio::test]
async fn the_list_is_my_own_and_leaves_what_i_can_no_longer_read() {
    let mut f = fixture().await;
    let (wb, wb2) = (sheet_workbook(&f).await, sheet_workbook(&f).await);
    let body = format!("{CANARY} {}", mark(f.editor));
    let (s, t1) = post(&f, wb, &f.owner_tok, &body, &[f.editor]).await;
    assert_eq!(s, StatusCode::CREATED, "{t1}");
    let (s, t2) = post(
        &f,
        wb2,
        &f.owner_tok,
        &format!("{} two", mark(f.editor)),
        &[f.editor],
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{t2}");
    let (s, _) = post(
        &f,
        wb,
        &f.owner_tok,
        &format!("{} v", mark(f.viewer)),
        &[f.viewer],
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);

    let v = mentions(&f, &f.editor_tok, "").await;
    assert_eq!(v["unread_count"], 2, "{v}");
    let list = v["mentions"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(list[0]["workbook"]["id"], json!(wb2), "newest first: {v}");
    assert_eq!(list[0]["author"]["id"], json!(f.owner));
    assert_eq!(list[0]["read"], false);
    assert!(!v.to_string().contains(CANARY), "no comment text: {v}");
    let mine_v = mentions(&f, &f.viewer_tok, "").await;
    assert_eq!(
        mine_v["mentions"].as_array().unwrap().len(),
        1,
        "only one's own"
    );
    assert_eq!(mentions(&f, &f.owner_tok, "").await["mentions"], json!([]));

    // Trash: the workbook leaves the list and the count.
    sqlx::query("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
        .bind(wb2)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let v = mentions(&f, &f.editor_tok, "").await;
    assert_eq!(v["mentions"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["unread_count"], 1, "{v}");

    // No longer readable: gone from both.
    let editor = f.editor;
    deny_read(&mut f, wb, editor).await;
    let v = mentions(&f, &f.editor_tok, "").await;
    assert_eq!(v["mentions"], json!([]), "{v}");
    assert_eq!(
        v["unread_count"], 0,
        "unreadable workbooks are not counted: {v}"
    );
    assert_eq!(v["next"], Value::Null);
}

#[tokio::test]
async fn reading_changes_only_my_own_mentions() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (s, t) = post(
        &f,
        wb,
        &f.owner_tok,
        &format!("{} {}", mark(f.editor), mark(f.viewer)),
        &[f.editor, f.viewer],
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    let c = t["comments"][0]["id"].clone();
    // The viewer names the comment: nothing changes for the editor.
    let (s, v) = f
        .call(
            "POST",
            "/mentions/read",
            &f.viewer_tok,
            Some(json!({ "comments": [c] })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    assert_eq!(mentions(&f, &f.viewer_tok, "").await["unread_count"], 0);
    assert_eq!(mentions(&f, &f.editor_tok, "").await["unread_count"], 1);
    // A stranger's call with that id changes nothing.
    let (s, _) = f
        .call(
            "POST",
            "/mentions/read",
            &f.owner_tok,
            Some(json!({ "comments": [c] })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(mentions(&f, &f.editor_tok, "").await["unread_count"], 1);
    assert_eq!(
        mentions(&f, &f.editor_tok, "?unread=true").await["mentions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // An empty list marks all of the caller's.
    let (s, _) = f
        .call(
            "POST",
            "/mentions/read",
            &f.editor_tok,
            Some(json!({ "comments": [] })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let v = mentions(&f, &f.editor_tok, "?unread=true").await;
    assert_eq!(v["mentions"], json!([]), "{v}");
    assert_eq!(
        mentions(&f, &f.editor_tok, "").await["mentions"][0]["read"],
        true
    );
    let (s, v) = f
        .call(
            "POST",
            "/mentions/read",
            &f.editor_tok,
            Some(json!({ "comments": vec![Uuid::new_v4(); 1001] })),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_input"),
        "{v}"
    );
}

#[tokio::test]
async fn the_list_pages_by_cursor() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (s, t) = post(&f, wb, &f.owner_tok, "thread", &[]).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    let th = Uuid::parse_str(t["id"].as_str().unwrap()).unwrap();
    sqlx::query(
        "WITH c AS (INSERT INTO sheets.comments (id, thread_id, author, body) \
                    SELECT gen_random_uuid(), $1, $2, 'x' FROM generate_series(1, 60) RETURNING id) \
         INSERT INTO sheets.comment_mentions (comment_id, user_id, created_at) \
         SELECT id, $3, now() - make_interval(secs => row_number() OVER ()) FROM c",
    )
    .bind(th)
    .bind(f.owner)
    .bind(f.editor)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let first = mentions(&f, &f.editor_tok, "").await;
    assert_eq!(first["mentions"].as_array().unwrap().len(), 50, "{first}");
    assert_eq!(first["unread_count"], 60);
    let cursor = first["next"].as_str().expect("a next page").to_string();
    let second = mentions(&f, &f.editor_tok, &format!("?cursor={cursor}")).await;
    assert_eq!(second["mentions"].as_array().unwrap().len(), 10, "{second}");
    assert_eq!(second["next"], Value::Null);
    let (s, v) = f
        .call("GET", "/mentions?cursor=junk", &f.editor_tok, None)
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_input"),
        "{v}"
    );
}

// ---------------------------------------------------------------------------------------------
// Retention
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn retention_deletes_read_after_90_days_and_everything_after_180() {
    let f = fixture_fresh().await;
    let wb = sheet_workbook(&f).await;
    let (s, t) = post(&f, wb, &f.owner_tok, "thread", &[]).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    let th = Uuid::parse_str(t["id"].as_str().unwrap()).unwrap();
    // (created days ago, read days ago, kept)
    let cases: [(i32, Option<i32>, bool); 6] = [
        (200, Some(100), false),
        (100, Some(91), false),
        (100, Some(89), true),
        (181, None, false),
        (179, None, true),
        (1, None, true),
    ];
    let mut want = Vec::new();
    for (created, read, kept) in cases {
        let c = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO sheets.comments (id, thread_id, author, body) VALUES ($1, $2, $3, 'x')",
        )
        .bind(c)
        .bind(th)
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sheets.comment_mentions (comment_id, user_id, created_at, read_at) \
             VALUES ($1, $2, now() - make_interval(days => $3), \
                     CASE WHEN $4::int IS NULL THEN NULL ELSE now() - make_interval(days => $4) END)",
        )
        .bind(c)
        .bind(f.editor)
        .bind(created)
        .bind(read)
        .execute(&f.db.pool)
        .await
        .unwrap();
        want.push((c, kept));
    }
    assert_eq!(prune_mentions(&f.db).await.unwrap(), 3);
    for (c, kept) in want {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sheets.comment_mentions WHERE comment_id = $1",
        )
        .bind(c)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
        assert_eq!(n == 1, kept, "comment {c}");
    }
    assert_eq!(
        prune_mentions(&f.db).await.unwrap(),
        0,
        "nothing more to delete"
    );
}

#[tokio::test]
async fn candidates_hold_no_comment_text() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (s, _) = post(
        &f,
        wb,
        &f.owner_tok,
        &format!("{CANARY} {}", mark(f.editor)),
        &[f.editor],
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, v) = candidates(&f, wb, &f.owner_tok, "").await;
    assert!(!v.to_string().contains(CANARY), "{v}");
}

// ── QA R6 follow-ups ──────────────────────────────────────────────────────────────────

async fn comments_of(f: &Fixture, wb: Uuid) -> Value {
    let (s, v) = f
        .call("GET", &format!("/{wb}/comments"), &f.viewer_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

/// A comment body that already holds `@[uuid]` (B5 stored free text; a body is also changed by
/// restores and admin tools) must not turn a stranger's id into a name in the thread.
#[tokio::test]
async fn qa_a_stored_mark_of_a_stranger_shows_no_name() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let stranger: Uuid = sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, 'CANARY_STRANGER') RETURNING id",
    )
    .bind(format!("s_{}@other.example", Uuid::new_v4().simple()))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let unknown = Uuid::new_v4();
    let (s, v) = post(&f, wb, &f.editor_tok, "plain", &[]).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let stored = |id: Uuid| format!("hi {}", mark(id));
    const SET_BODY: &str = "UPDATE sheets.comments SET body = $1 WHERE thread_id IN \
                            (SELECT id FROM sheets.comment_threads WHERE workbook_id = $2)";
    sqlx::query(SET_BODY)
        .bind(stored(stranger))
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let with_stranger = comments_of(&f, wb).await;
    assert!(
        !with_stranger.to_string().contains("CANARY_STRANGER"),
        "a stranger's name reached a reader: {with_stranger}"
    );
    // The stranger looks exactly like an id nobody has: same shape, same name.
    sqlx::query(SET_BODY)
        .bind(stored(unknown))
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let with_unknown = comments_of(&f, wb).await;
    let mentions = |v: &Value| v["threads"][0]["comments"][0]["mentions"][0]["name"].clone();
    assert_eq!(mentions(&with_stranger), mentions(&with_unknown));
    assert!(mentions(&with_unknown).is_string(), "{with_unknown}");
}

/// Decision: a name resolves for a person who holds a live allow grant in the workbook's
/// workspace today. Someone who left it shows as "Former user", an author included, the same as
/// an id nobody has.
#[tokio::test]
async fn a_person_who_left_the_workspace_shows_as_a_former_user() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (leaver, _) = member(&f, "CANARY_LEAVER", "ws_viewer").await;
    let (s, v) = post(&f, wb, &f.editor_tok, &mark(leaver), &[leaver]).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, v) = f
        .call("GET", &format!("/{wb}/comments"), &f.viewer_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        v.to_string().contains("CANARY_LEAVER"),
        "a member has a name: {v}"
    );

    sqlx::query("DELETE FROM access_grants WHERE principal_id = $1")
        .bind(leaver)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, v) = f
        .call("GET", &format!("/{wb}/comments"), &f.viewer_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(!v.to_string().contains("CANARY_LEAVER"), "{v}");
    assert_eq!(
        v["threads"][0]["comments"][0]["mentions"][0]["name"],
        "Former user"
    );
}

/// Counts the statements sqlx finishes on this thread while it is the default subscriber.
///
/// `pg_stat_database.xact_commit` cannot be used for this, even in a database of its own: a
/// pooled connection reports its commits up to seconds later, so the seeding of a test was
/// counted in the request that came after it (#1352: 337 for a request that runs 41).
#[derive(Clone, Default)]
struct StatementCount(Arc<std::sync::atomic::AtomicUsize>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for StatementCount {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if event.metadata().target() == "sqlx::query" {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// What `run` answers and the statements it cost. The test runtime has one thread, so every
/// task the request starts is counted and no other test is.
async fn counting_statements<T>(run: impl std::future::Future<Output = T>) -> (T, usize) {
    use tracing_subscriber::layer::SubscriberExt;
    let count = StatementCount::default();
    let subscriber = tracing_subscriber::registry().with(count.clone());
    let guard = tracing::subscriber::set_default(subscriber);
    let out = run.await;
    drop(guard);
    (out, count.0.load(std::sync::atomic::Ordering::Relaxed))
}

/// With many members who cannot read, the people who can are still found, the answer is not
/// cut short, and the cost does not grow with the number of members looked at.
#[tokio::test]
async fn qa_readers_are_found_behind_many_non_readers() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    for i in 0..320 {
        let (u, _) = member(&f, &format!("A{i:04}"), "ws_viewer").await;
        sqlx::query(
            "INSERT INTO access_grants \
               (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
             SELECT 'user', $1, r.id, 'object', 'sheet', $2, 'deny' FROM roles r \
              WHERE r.scope = 'workspace' AND r.name = 'ws_viewer'",
        )
        .bind(u)
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    }
    rebuild(&mut f).await;
    let ((s, v), spent) = counting_statements(candidates(&f, wb, &f.editor_tok, "")).await;
    eprintln!("candidates cost {spent} statements");
    assert_eq!(s, StatusCode::OK, "{v}");
    let found = people(&v);
    assert!(found.contains(&f.owner), "owner reads the workbook: {v}");
    assert!(found.contains(&f.editor), "the caller is listed: {v}");
    assert!(
        found.len() <= 4,
        "nobody of the 320 who cannot read is shown: {v}"
    );
    assert!(spent > 0, "the statements of the request were not counted");
    assert!(spent < 60, "one key press cost {spent} statements");
}

/// The bulk question gives the answer the single one gives, for readers, a denied member, a
/// group member and someone with no grant at all.
#[tokio::test]
async fn probe_many_answers_like_probe() {
    use egret_core::authz::{ObjectRef, Resource, Subject};
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (denied, _) = member(&f, "Denied", "ws_viewer").await;
    let (reader, _) = member(&f, "Reader", "ws_viewer").await;
    deny_read(&mut f, wb, denied).await;
    let nobody: Uuid = sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, 'N') RETURNING id",
    )
    .bind(format!("n_{}@egret.local", Uuid::new_v4().simple()))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let ws = workspace_id(&f).await;
    let object = Resource::Object(ObjectRef {
        kind: "sheet".into(),
        id: wb,
        folder_id: None,
        workspace_id: egret_core::ids::WorkspaceId(ws),
    });
    let ids = [f.owner, denied, reader, nobody, f.editor, f.viewer];
    let subjects: Vec<Subject> = ids
        .iter()
        .map(|u| Subject {
            user_id: egret_core::ids::UserId(*u),
            group_ids: vec![],
            impersonator: None,
        })
        .collect();
    let many = f
        .state
        .pdp
        .probe_many(&subjects, "sheet:read", &object)
        .await
        .unwrap();
    for (s, d) in subjects.iter().zip(&many) {
        let one = f.state.pdp.probe(s, "sheet:read", &object).await.unwrap();
        assert_eq!(d.allow, one.allow, "{}", s.user_id.0);
    }
    let allowed: Vec<bool> = many.iter().map(|d| d.allow).collect();
    assert_eq!(allowed, [true, false, true, false, true, true]);
}

/// A grant that ended counts for neither question and one that ends later counts for both,
/// whether it allows or denies.
#[tokio::test]
async fn probe_many_follows_grant_expiry_like_probe() {
    use egret_core::authz::{ObjectRef, Resource, Subject};
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let ws = workspace_id(&f).await;
    let mut ids = Vec::new();
    for name in ["AllowEnded", "AllowEndsLater", "DenyEnded", "DenyEndsLater"] {
        ids.push(member(&f, name, "ws_viewer").await.0);
    }
    for (user, hours) in [(ids[0], -1.0), (ids[1], 1.0)] {
        let done = sqlx::query(
            "UPDATE access_grants SET expires_at = now() + $2::float8 * interval '1 hour' \
              WHERE principal_id = $1",
        )
        .bind(user)
        .bind(hours)
        .execute(&f.db.pool)
        .await
        .unwrap();
        assert_eq!(done.rows_affected(), 1);
    }
    for (user, hours) in [(ids[2], -1.0), (ids[3], 1.0)] {
        deny_read(&mut f, wb, user).await;
        let done = sqlx::query(
            "UPDATE access_grants SET expires_at = now() + $2::float8 * interval '1 hour' \
              WHERE principal_id = $1 AND effect = 'deny'",
        )
        .bind(user)
        .bind(hours)
        .execute(&f.db.pool)
        .await
        .unwrap();
        assert_eq!(done.rows_affected(), 1);
    }
    let object = Resource::Object(ObjectRef {
        kind: "sheet".into(),
        id: wb,
        folder_id: None,
        workspace_id: egret_core::ids::WorkspaceId(ws),
    });
    let subjects: Vec<Subject> = ids
        .iter()
        .map(|u| Subject {
            user_id: egret_core::ids::UserId(*u),
            group_ids: vec![],
            impersonator: None,
        })
        .collect();
    let pdp = &f.state.pdp;
    let many = pdp
        .probe_many(&subjects, "sheet:read", &object)
        .await
        .unwrap();
    let mut single = Vec::new();
    for s in &subjects {
        single.push(pdp.probe(s, "sheet:read", &object).await.unwrap().allow);
    }
    let many: Vec<bool> = many.iter().map(|d| d.allow).collect();
    assert_eq!(single, [false, true, true, false]);
    assert_eq!(many, single);
}
