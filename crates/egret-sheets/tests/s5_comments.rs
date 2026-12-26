//! S5 B5: comments (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §7, §8, §9.1).
//! DB-gated. Nothing sleeps: the rate window is exercised by count, timestamps by SQL.

mod common;
mod s5_common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use egret_auth::pdp::CedarPdp;
use egret_sheets::sheets_app;
use serde_json::{json, Value};
use uuid::Uuid;

use common::{fixture, sheet_mutation, Fixture};
use s5_common::*;

const CANARY: &str = "CANARY_7f3a";

fn cell(r: u32, c: u32) -> Value {
    json!({ "kind": "cell", "tab": "s1", "r": r, "c": c })
}

async fn post_at(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    anchor: Value,
    body: &str,
) -> (StatusCode, Value) {
    let rev = revs(f, wb).await.0;
    f.call(
        "POST",
        &format!("/{wb}/comments"),
        tok,
        Some(json!({ "rev": rev, "anchor": anchor, "body": body, "mentions": [] })),
    )
    .await
}

/// A thread by `tok` at A1; panics unless created.
async fn thread(f: &Fixture, wb: Uuid, tok: &str, body: &str) -> Value {
    let (s, v) = post_at(f, wb, tok, cell(0, 0), body).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v
}

fn id_of(v: &Value) -> Uuid {
    Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
}

async fn reply(f: &Fixture, wb: Uuid, th: Uuid, tok: &str, body: &str) -> (StatusCode, Value) {
    f.call(
        "POST",
        &format!("/{wb}/comments/{th}/replies"),
        tok,
        Some(json!({ "body": body, "mentions": [] })),
    )
    .await
}

async fn edit(
    f: &Fixture,
    wb: Uuid,
    th: Uuid,
    c: Uuid,
    tok: &str,
    body: &str,
) -> (StatusCode, Value) {
    f.call(
        "PUT",
        &format!("/{wb}/comments/{th}/replies/{c}"),
        tok,
        Some(json!({ "body": body, "mentions": [] })),
    )
    .await
}

async fn delete(f: &Fixture, wb: Uuid, th: Uuid, c: Uuid, tok: &str) -> (StatusCode, Value) {
    f.call(
        "DELETE",
        &format!("/{wb}/comments/{th}/replies/{c}"),
        tok,
        None,
    )
    .await
}

async fn resolve(
    f: &Fixture,
    wb: Uuid,
    th: Uuid,
    tok: &str,
    resolved: bool,
) -> (StatusCode, Value) {
    f.call(
        "PUT",
        &format!("/{wb}/comments/{th}/resolved"),
        tok,
        Some(json!({ "resolved": resolved })),
    )
    .await
}

async fn list(f: &Fixture, wb: Uuid, tok: &str, query: &str) -> (StatusCode, Value) {
    f.call("GET", &format!("/{wb}/comments{query}"), tok, None)
        .await
}

async fn get_thread(f: &Fixture, wb: Uuid, th: Uuid, tok: &str) -> (StatusCode, Value) {
    f.call("GET", &format!("/{wb}/comments/{th}"), tok, None)
        .await
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or("")
}

async fn session_for(f: &Fixture, uid: Uuid) -> String {
    f.state
        .sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .unwrap()
        .token
}

async fn workspace_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// A workspace member holding a custom role with exactly `perms`. The policy is compiled from
/// `role_permissions` at build time, so the app is rebuilt.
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
    f.state.pdp = Arc::new(
        CedarPdp::build(f.db.clone(), &egret_events::EventBus::new())
            .await
            .unwrap(),
    );
    f.app = sheets_app(f.state.clone());
    let tok = session_for(f, uid).await;
    (uid, tok)
}

/// Threads of `wb` made by SQL: `n` open cell threads, each with one comment, newest first by
/// `last_at` (thread 1 is the newest).
async fn bulk_threads(f: &Fixture, wb: Uuid, by: Uuid, n: i32) {
    sqlx::query(
        "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, r, c, created_by, last_at) \
         SELECT gen_random_uuid(), $1, 'cell', 's1', g, 1, $2, \
                clock_timestamp() - make_interval(secs => g) \
           FROM generate_series(1, $3) g",
    )
    .bind(wb)
    .bind(by)
    .bind(n)
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sheets.comments (id, thread_id, author, body) \
         SELECT gen_random_uuid(), id, created_by, 'x' \
           FROM sheets.comment_threads WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

async fn rows(f: &Fixture, sql: &'static str, id: Uuid) -> i64 {
    sqlx::query_scalar(sql)
        .bind(id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

// ---------------------------------------------------------------------------------------------
// Permission
// ---------------------------------------------------------------------------------------------

async fn role_of(f: &Fixture, uid: Uuid) -> Vec<String> {
    sqlx::query_scalar::<_, Vec<String>>(
        "SELECT array_agg(rp.permission ORDER BY rp.permission) FROM access_grants g \
           JOIN role_permissions rp ON rp.role_id = g.role_id \
          WHERE g.principal_id = $1 AND g.scope_type = 'workspace'",
    )
    .bind(uid)
    .fetch_one(&f.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_migration_gives_the_three_built_in_roles_the_comment_right_and_leaves_custom_roles() {
    let mut f = fixture().await;
    let (custom, _) = custom_member(&mut f, &["sheet:read"]).await;
    assert_eq!(role_of(&f, custom).await, ["sheet:read"]);

    // The migration's statement, run again on a database that already has data.
    let sql = include_str!("../../../migrations/0310_sheets_comments.sql");
    let tail = &sql[sql.find("INSERT INTO role_permissions").unwrap()..];
    sqlx::query(tail).execute(&f.db.pool).await.unwrap();

    assert_eq!(
        role_of(&f, custom).await,
        ["sheet:read"],
        "a custom role is left alone"
    );
    for (uid, name) in [
        (f.viewer, "ws_viewer"),
        (f.editor, "ws_editor"),
        (f.admin, "ws_admin"),
    ] {
        assert!(
            role_of(&f, uid)
                .await
                .contains(&"sheet:comment".to_string()),
            "{name} holds sheet:comment"
        );
    }
    let comment_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM role_permissions rp JOIN roles r ON r.id = rp.role_id \
          WHERE rp.permission = 'sheet:comment' AND r.scope = 'workspace' \
            AND r.name IN ('ws_viewer', 'ws_editor', 'ws_admin')",
    )
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(comment_rows, 3);
}

#[tokio::test]
async fn a_role_with_only_the_comment_right_gains_no_read() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let t = thread(&f, wb, &f.owner_tok, "hello").await;
    let (_, tok) = custom_member(&mut f, &["sheet:comment"]).await;

    let th = id_of(&t);
    let (s, v) = list(&f, wb, &tok, "").await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, ""), "{v}");
    let (s, _) = get_thread(&f, wb, th, &tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = post_at(&f, wb, &tok, cell(1, 1), "no").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "a comment right is no way in");
    let (s, _) = reply(&f, wb, th, &tok, "no").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = resolve(&f, wb, th, &tok, true).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        rows(&f, "SELECT count(*) FROM sheets.comments c JOIN sheets.comment_threads t ON t.id = c.thread_id WHERE t.workbook_id = $1", wb).await,
        1,
        "nothing was written"
    );

    // With read added, the same member comments.
    let (_, both) = custom_member(&mut f, &["sheet:comment", "sheet:read"]).await;
    let (s, v) = post_at(&f, wb, &both, cell(1, 1), "yes").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
}

struct Actor {
    name: &'static str,
    tok: String,
    /// May open the workbook.
    read: bool,
    /// May write and reply (§7.3).
    comment: bool,
    /// May resolve a thread somebody else started.
    resolve_other: bool,
    /// May delete a comment somebody else wrote.
    delete_other: bool,
}

/// §7.3, row by row.
#[tokio::test]
async fn who_may_do_what_to_comments() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let other = sheet_workbook(&f).await;
    let (gv, gv_tok) = guest(&f, other).await;
    grant_object(&f, wb, gv, "ws_viewer").await;
    let (ge, ge_tok) = guest(&f, other).await;
    grant_object(&f, wb, ge, "ws_editor").await;
    let (_, out_tok) = guest(&f, other).await;

    let actors = vec![
        Actor {
            name: "owner (creator)",
            tok: f.owner_tok.clone(),
            read: true,
            comment: true,
            resolve_other: true,
            delete_other: true,
        },
        Actor {
            name: "editor",
            tok: f.editor_tok.clone(),
            read: true,
            comment: true,
            resolve_other: true,
            delete_other: false,
        },
        Actor {
            name: "viewer",
            tok: f.viewer_tok.clone(),
            read: true,
            comment: true,
            resolve_other: false,
            delete_other: false,
        },
        Actor {
            name: "admin (sheet:manage)",
            tok: f.admin_tok.clone(),
            read: true,
            comment: true,
            resolve_other: true,
            delete_other: true,
        },
        Actor {
            name: "guest, view share",
            tok: gv_tok,
            read: true,
            comment: false,
            resolve_other: false,
            delete_other: false,
        },
        Actor {
            name: "guest, edit share",
            tok: ge_tok,
            read: true,
            comment: true,
            resolve_other: true,
            delete_other: false,
        },
        Actor {
            name: "outsider",
            tok: out_tok,
            read: false,
            comment: false,
            resolve_other: false,
            delete_other: false,
        },
    ];

    // A thread by the editor; the viewer authors another to test "author resolves".
    let t = thread(&f, wb, &f.editor_tok, "root").await;
    let th = id_of(&t);
    let root = id_of(&t["comments"][0]);

    for a in &actors {
        let n = a.name;
        // Read.
        let (s, v) = list(&f, wb, &a.tok, "").await;
        assert_eq!(
            s,
            if a.read {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            },
            "{n} list: {v}"
        );
        let (s, v) = get_thread(&f, wb, th, &a.tok).await;
        assert_eq!(
            s,
            if a.read {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            },
            "{n} get: {v}"
        );
        if a.read {
            // S5 B6: the edit state says the same as the routes do.
            let (_, st) = edit_state(&f, wb, &a.tok, Uuid::new_v4()).await;
            assert_eq!(st["can"]["comment"], a.comment, "{n} can.comment: {st}");
            assert_eq!(v["can"]["reply"], a.comment, "{n} can.reply");
            assert_eq!(v["can"]["resolve"], a.resolve_other, "{n} can.resolve");
            let me = &v["comments"][0]["can"];
            assert_eq!(
                me["delete"],
                a.delete_other || n == "editor",
                "{n} can.delete"
            );
            assert_eq!(me["edit"], n == "editor", "{n} can.edit");
        }

        // Write a thread and reply.
        let (s, v) = post_at(&f, wb, &a.tok, cell(2, 2), "mine").await;
        let (want, want_code) = if a.comment {
            (StatusCode::CREATED, "")
        } else if a.read {
            (StatusCode::FORBIDDEN, "comment_forbidden")
        } else {
            (StatusCode::NOT_FOUND, "")
        };
        assert_eq!((s, code(&v)), (want, want_code), "{n} create: {v}");
        let (s, v) = reply(&f, wb, th, &a.tok, "r").await;
        assert_eq!(
            (s, code(&v)),
            (
                if a.comment { StatusCode::CREATED } else { want },
                if a.comment { "" } else { want_code }
            ),
            "{n} reply: {v}"
        );
        let own = a.comment.then(|| id_of(&v));

        // Edit: the author only.
        if let Some(own) = own {
            let (s, v) = edit(&f, wb, th, own, &a.tok, "edited").await;
            assert_eq!(s, StatusCode::OK, "{n} edit own: {v}");
            assert_eq!(v["body"], "edited");
            assert!(v["edited_at"].is_string());
        }
        let (s, v) = edit(&f, wb, th, root, &a.tok, "hijack").await;
        let want_edit = match (a.read, n) {
            (_, "editor") => StatusCode::OK,
            (true, _) => StatusCode::FORBIDDEN,
            (false, _) => StatusCode::NOT_FOUND,
        };
        assert_eq!(s, want_edit, "{n} edit other: {v}");

        // Delete own, then another's.
        if let Some(own) = own {
            let (s, v) = delete(&f, wb, th, own, &a.tok).await;
            assert_eq!(s, StatusCode::NO_CONTENT, "{n} delete own: {v}");
        }
        let (s, v) = reply(&f, wb, th, &f.editor_tok, "target").await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let target = id_of(&v);
        let (s, v) = delete(&f, wb, th, target, &a.tok).await;
        let want_del = if a.delete_other || n == "editor" {
            StatusCode::NO_CONTENT
        } else if a.read {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::NOT_FOUND
        };
        assert_eq!(s, want_del, "{n} delete other: {v}");

        // Resolve and reopen a thread somebody else started.
        let (s, v) = resolve(&f, wb, th, &a.tok, true).await;
        let want_res = if a.resolve_other || n == "editor" {
            StatusCode::OK
        } else if a.read {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::NOT_FOUND
        };
        assert_eq!(s, want_res, "{n} resolve: {v}");
        if s == StatusCode::OK {
            assert_eq!(
                v["resolved"]["by"]["id"],
                json!(match n {
                    "owner (creator)" => f.owner,
                    "editor" => f.editor,
                    "viewer" => f.viewer,
                    "admin (sheet:manage)" => f.admin,
                    _ => id_of(&v["resolved"]["by"]),
                })
            );
            let (s, v) = resolve(&f, wb, th, &a.tok, false).await;
            assert_eq!(s, StatusCode::OK, "{n} reopen: {v}");
            assert!(v["resolved"].is_null());
        } else {
            assert_eq!(s, want_res);
            if a.read {
                assert_eq!(code(&v), "comment_forbidden", "{n}: {v}");
            }
        }
    }

    // The author of a thread resolves it without any write right.
    let mine = thread(&f, wb, &f.viewer_tok, "from the viewer").await;
    let (s, v) = resolve(&f, wb, id_of(&mine), &f.viewer_tok, true).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

// ---------------------------------------------------------------------------------------------
// Other workbooks and workspaces
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn ids_of_another_workbook_or_workspace_are_404() {
    let f = fixture().await;
    let a = sheet_workbook(&f).await;
    let b = sheet_workbook(&f).await;
    let tb = thread(&f, b, &f.owner_tok, "in b").await;
    let (thb, cb) = (id_of(&tb), id_of(&tb["comments"][0]));

    // A thread and comment of workbook b, asked through workbook a.
    let owner = &f.owner_tok;
    let (s, v) = get_thread(&f, a, thb, owner).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    let (s, v) = reply(&f, a, thb, owner, "x").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    let (s, v) = edit(&f, a, thb, cb, owner, "x").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    let (s, v) = delete(&f, a, thb, cb, owner).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    let (s, v) = resolve(&f, a, thb, owner, true).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    // A comment of b under a thread of a.
    let ta = thread(&f, a, owner, "in a").await;
    let (s, v) = edit(&f, a, id_of(&ta), cb, owner, "x").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    let (s, _) = delete(&f, a, id_of(&ta), cb, owner).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Nothing of b changed.
    let b_comments: Vec<(String, bool)> =
        sqlx::query_as("SELECT body, deleted_at IS NOT NULL FROM sheets.comments WHERE id = $1")
            .bind(cb)
            .fetch_all(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(b_comments, [("in b".to_string(), false)]);
    let (s, v) = list(&f, b, owner, "?status=all").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["threads"][0]["comments"].as_array().unwrap().len(), 1);
    assert!(v["threads"][0]["resolved"].is_null());

    // A workbook of another workspace, with a thread of its own.
    let foreign = foreign_workbook(&f).await;
    let ft = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, r, c, created_by) \
         VALUES ($1, $2, 'cell', 's1', 0, 0, $3)",
    )
    .bind(ft)
    .bind(foreign)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let fc = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.comments (id, thread_id, author, body) VALUES ($1, $2, $3, 'f')",
    )
    .bind(fc)
    .bind(ft)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    for tok in [&f.owner_tok, &f.admin_tok] {
        let all = [
            ("GET", format!("/{foreign}/comments"), None),
            (
                "POST",
                format!("/{foreign}/comments"),
                Some(json!({ "rev": 0, "anchor": cell(0, 0), "body": "x", "mentions": [] })),
            ),
            ("GET", format!("/{foreign}/comments/{ft}"), None),
            (
                "POST",
                format!("/{foreign}/comments/{ft}/replies"),
                Some(json!({ "body": "x", "mentions": [] })),
            ),
            (
                "PUT",
                format!("/{foreign}/comments/{ft}/replies/{fc}"),
                Some(json!({ "body": "x", "mentions": [] })),
            ),
            (
                "DELETE",
                format!("/{foreign}/comments/{ft}/replies/{fc}"),
                None,
            ),
            (
                "PUT",
                format!("/{foreign}/comments/{ft}/resolved"),
                Some(json!({ "resolved": true })),
            ),
            // The thread of the other workspace, through a workbook of this one.
            ("GET", format!("/{a}/comments/{ft}"), None),
            (
                "POST",
                format!("/{a}/comments/{ft}/replies"),
                Some(json!({ "body": "x", "mentions": [] })),
            ),
            ("DELETE", format!("/{a}/comments/{ft}/replies/{fc}"), None),
            (
                "PUT",
                format!("/{a}/comments/{ft}/resolved"),
                Some(json!({ "resolved": true })),
            ),
        ];
        for (m, p, body) in all {
            let (s, v) = f.call(m, &p, tok, body).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{m} {p}: {v}");
        }
    }
    assert_eq!(
        rows(&f, "SELECT count(*) FROM sheets.comments WHERE thread_id = $1 AND deleted_at IS NULL AND body = 'f'", ft).await,
        1
    );
}

// ---------------------------------------------------------------------------------------------
// Creating
// ---------------------------------------------------------------------------------------------

/// A thread id of workbook A used through workbook B, by someone who may open both: every
/// route answers `comment_gone`, nothing of A changes, and B's list holds none of A's threads.
#[tokio::test]
async fn a_thread_id_of_workbook_a_does_nothing_on_workbook_b() {
    let f = fixture().await;
    let a = sheet_workbook(&f).await;
    let b = sheet_workbook(&f).await;
    let owner = &f.owner_tok;
    let ta = thread(&f, a, owner, "in a").await;
    let (tha, ca) = (id_of(&ta), id_of(&ta["comments"][0]));
    let tb = thread(&f, b, owner, "in b").await;
    let thb = id_of(&tb);
    f.drain_audit().await;
    let gone = |s: StatusCode, v: &Value, what: &str| {
        assert_eq!(
            (s, code(v)),
            (StatusCode::NOT_FOUND, "comment_gone"),
            "{what}: {v}"
        );
    };

    let (s, v) = get_thread(&f, b, tha, owner).await;
    gone(s, &v, "get");
    let (s, v) = resolve(&f, b, tha, owner, true).await;
    gone(s, &v, "resolve");
    let (s, v) = resolve(&f, b, tha, owner, false).await;
    gone(s, &v, "reopen");
    let (s, v) = reply(&f, b, tha, owner, "x").await;
    gone(s, &v, "reply");
    let (s, v) = edit(&f, b, tha, ca, owner, "x").await;
    gone(s, &v, "edit");
    let (s, v) = delete(&f, b, tha, ca, owner).await;
    gone(s, &v, "delete");

    // Nothing of A moved: still open, one comment with its text, and no audit row was written.
    let open: Option<bool> =
        sqlx::query_scalar("SELECT resolved_at IS NULL FROM sheets.comment_threads WHERE id = $1")
            .bind(tha)
            .fetch_optional(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(open, Some(true), "a's thread is still open");
    let (_, va) = get_thread(&f, a, tha, owner).await;
    assert_eq!(va["comments"].as_array().map(Vec::len), Some(1), "{va}");
    assert_eq!(va["comments"][0]["body"], "in a", "{va}");
    assert!(
        f.drain_audit().await.is_empty(),
        "a refused request audited something"
    );

    // B's list and its open count hold B's own thread only, whatever the filter.
    for q in ["", "?status=all", "?status=resolved", "?tab=s1"] {
        let (s, v) = list(&f, b, owner, q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {v}");
        let ids: Vec<&str> = v["threads"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["id"].as_str())
            .collect();
        assert!(
            !ids.contains(&tha.to_string().as_str()),
            "{q}: a's thread listed: {v}"
        );
        if q != "?status=resolved" {
            assert_eq!(ids, [thb.to_string().as_str()], "{q}: {v}");
        }
        assert_eq!(v["open_count"], 1, "{q}: open_count counts b only: {v}");
    }
    // A full page of A's threads does not fill B's page: B has no `next`.
    bulk_threads(&f, a, f.owner, 205).await;
    let (s, v) = list(&f, b, owner, "?status=all").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["threads"].as_array().map(Vec::len), Some(1), "{v}");
    assert!(v["next"].is_null(), "b has no second page: {v}");
    // And resolving B's own thread moves B's count only.
    let (s, v) = resolve(&f, b, thb, owner, true).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, va) = list(&f, a, owner, "").await;
    assert_eq!(va["open_count"], 206, "a keeps its own 1 + 205: {va}");
    let (_, vb) = list(&f, b, owner, "").await;
    assert_eq!(vb["open_count"], 0, "{vb}");
}

#[tokio::test]
async fn a_place_that_moved_or_does_not_exist_is_refused() {
    let f = fixture().await;
    // A workbook with a sheet tab and a data tab.
    let doc = json!({ "schema": 1, "active_tab": "s1",
        "tabs": [sheet_tab("s1", "Sheet 1"), f.tab("t1", "orders")] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": "mixed", "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb2 = id_of(&v);

    let before = (revs(&f, wb2).await, versions(&f, wb2).await);
    let tok = &f.owner_tok;

    // rev < layout_rev: 409 with the current layout_rev.
    sqlx::query("UPDATE sheets.workbooks SET rev = rev + 5, layout_rev = rev + 5 WHERE id = $1")
        .bind(wb2)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (rev, _, layout, _) = revs(&f, wb2).await;
    let send = |rev: i64, anchor: Value| {
        let f = &f;
        async move {
            f.call(
                "POST",
                &format!("/{wb2}/comments"),
                tok,
                Some(json!({ "rev": rev, "anchor": anchor, "body": "x", "mentions": [] })),
            )
            .await
        }
    };
    let (s, v) = send(layout - 1, cell(0, 0)).await;
    assert_eq!((s, code(&v)), (StatusCode::CONFLICT, "place_moved"), "{v}");
    assert_eq!(v["details"]["layout_rev"], layout);
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_threads WHERE workbook_id = $1",
            wb2
        )
        .await,
        0
    );
    let (s, v) = send(layout, cell(0, 0)).await;
    assert_eq!(s, StatusCode::CREATED, "rev = layout_rev is current: {v}");
    assert_eq!(layout, rev, "the layout moved at the current revision");

    // Outside the sheet, a data tab as a cell, an unknown tab.
    for (what, anchor) in [
        ("row past the sheet", cell(100_000, 0)),
        ("column past the sheet", cell(0, 702)),
        (
            "row anchor past the sheet",
            json!({ "kind": "row", "tab": "s1", "r": 100_000 }),
        ),
        (
            "data tab",
            json!({ "kind": "cell", "tab": "t1", "r": 0, "c": 0 }),
        ),
        (
            "data tab row",
            json!({ "kind": "row", "tab": "t1", "r": 0 }),
        ),
        (
            "unknown tab",
            json!({ "kind": "cell", "tab": "nope", "r": 0, "c": 0 }),
        ),
    ] {
        let (s, v) = send(layout, anchor).await;
        assert_eq!(
            (s, code(&v)),
            (StatusCode::BAD_REQUEST, "invalid_input"),
            "{what}: {v}"
        );
    }
    // The last cell of the sheet is fine.
    let (s, v) = send(layout, cell(99_999, 701)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");

    // table_row threads need B8's row key.
    let (s, v) = send(
        layout,
        json!({ "kind": "table_row", "object": "t1", "session": "x", "key": ["1"], "column": null }),
    )
    .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::CONFLICT, "row_key_missing"),
        "{v}"
    );

    // No comment route moved rev, version or the version list.
    let (_, v) = list(&f, wb2, tok, "?status=all").await;
    let first = id_of(&v["threads"][0]);
    let (s, _) = reply(&f, wb2, first, tok, "again").await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, _) = resolve(&f, wb2, first, tok, true).await;
    assert_eq!(s, StatusCode::OK);
    let after = (revs(&f, wb2).await, versions(&f, wb2).await);
    // Only the rev and layout_rev bump this test made itself differs.
    assert_eq!(
        (after.0 .0, after.0 .1, after.1),
        (rev, before.0 .1, before.1)
    );
}

#[tokio::test]
async fn a_comment_is_a_row_anchor_too_and_text_is_validated() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let tok = &f.owner_tok;
    let (s, v) = post_at(
        &f,
        wb,
        tok,
        json!({ "kind": "row", "tab": "s1", "r": 4 }),
        "row",
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["anchor"]["kind"], "row");
    assert_eq!(v["anchor"]["r"], 4);
    assert!(v["anchor"]["c"].is_null());
    assert_eq!(v["can"], json!({ "reply": true, "resolve": true }));
    assert_eq!(v["comments"][0]["deleted"], false);
    assert_eq!(v["comments"][0]["author"]["id"], json!(f.owner));

    for (what, body) in [("empty", String::new()), ("blank", " \n\t".into())] {
        let (s, v) = post_at(&f, wb, tok, cell(0, 0), &body).await;
        assert_eq!(
            (s, code(&v)),
            (StatusCode::BAD_REQUEST, "invalid_input"),
            "{what}: {v}"
        );
    }
    // A mention needs its `@[id]` mark and a person who can read the workbook (`s5_mentions.rs`).
    let rev = revs(&f, wb).await.0;
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/comments"),
            tok,
            Some(json!({ "rev": rev, "anchor": cell(0, 0), "body": "x", "mentions": [Uuid::new_v4()] })),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_input"),
        "{v}"
    );
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/comments"),
            tok,
            Some(json!({ "rev": rev, "anchor": cell(0, 0), "body": "x", "mentions": vec![Uuid::new_v4(); 21] })),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_input"),
        "{v}"
    );
}

#[tokio::test]
async fn the_length_counts_characters_not_bytes() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let tok = &f.owner_tok;
    for unit in ["ạ", "😀", "Việt"] {
        let at_limit: String = unit.chars().cycle().take(4_000).collect();
        assert!(at_limit.len() >= 4_000);
        let (s, v) = post_at(&f, wb, tok, cell(0, 0), &at_limit).await;
        assert_eq!(
            s,
            StatusCode::CREATED,
            "{unit} x4000 chars ({} bytes): {v}",
            at_limit.len()
        );
        assert_eq!(
            v["comments"][0]["body"].as_str().unwrap(),
            at_limit,
            "stored whole"
        );
        let over = format!("{at_limit}ạ");
        let (s, v) = post_at(&f, wb, tok, cell(0, 0), &over).await;
        assert_eq!(
            (s, code(&v)),
            (StatusCode::BAD_REQUEST, "invalid_input"),
            "{unit} + 1: {v}"
        );
        // The same on a reply and on an edit.
        let th = id_of(&thread(&f, wb, tok, "t").await);
        let (s, _) = reply(&f, wb, th, tok, &over).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, r) = reply(&f, wb, th, tok, &at_limit).await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let (s, _) = edit(&f, wb, th, id_of(&r), tok, &over).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
}

// ---------------------------------------------------------------------------------------------
// Deleting
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn deleting_wipes_the_text_and_the_last_comment_takes_the_thread() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (own, other) = (&f.owner_tok, &f.editor_tok);
    let t = thread(&f, wb, own, "first").await;
    let (th, first) = (id_of(&t), id_of(&t["comments"][0]));
    let (s, r) = reply(&f, wb, th, other, "second").await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let second = id_of(&r);

    let (s, _) = delete(&f, wb, th, first, own).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let stored: (String, bool) =
        sqlx::query_as("SELECT body, deleted_at IS NOT NULL FROM sheets.comments WHERE id = $1")
            .bind(first)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(
        stored,
        (String::new(), true),
        "the text is gone from the database at once"
    );

    // A thread with replies shows a tombstone.
    let (s, v) = get_thread(&f, wb, th, own).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["comments"][0]["deleted"], true);
    assert_eq!(v["comments"][0]["body"], "");
    assert_eq!(
        v["comments"][0]["can"],
        json!({ "edit": false, "delete": false })
    );
    assert_eq!(v["comments"][1]["body"], "second");
    // A deleted comment is gone for edit and delete.
    let (s, v) = edit(&f, wb, th, first, own, "back").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    let (s, v) = delete(&f, wb, th, first, own).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );

    // The last live comment takes the thread with it.
    let (s, _) = delete(&f, wb, th, second, other).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = get_thread(&f, wb, th, own).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::NOT_FOUND, "comment_gone"),
        "{v}"
    );
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_threads WHERE id = $1",
            th
        )
        .await,
        0
    );
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comments WHERE thread_id = $1",
            th
        )
        .await,
        0
    );
    let (_, v) = list(&f, wb, own, "?status=all").await;
    assert_eq!(v["open_count"], 0);
}

// ---------------------------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_workbook_holds_1000_threads_and_a_thread_100_comments() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let tok = &f.owner_tok;

    // 998 by SQL, then the 999th and 1000th by the route: at the limit, one above.
    bulk_threads(&f, wb, f.owner, 998).await;
    let (s, v) = post_at(&f, wb, tok, cell(5, 5), "999").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let last = thread(&f, wb, tok, "1000").await;
    let (s, v) = post_at(&f, wb, tok, cell(6, 6), "1001").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::CONFLICT, "comment_limit"),
        "{v}"
    );
    assert_eq!(v["details"]["limit"], 1000);
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_threads WHERE workbook_id = $1",
            wb
        )
        .await,
        1000
    );

    // A thread: 99 comments by SQL, then the 100th, then one above.
    let th = id_of(&last);
    sqlx::query(
        "INSERT INTO sheets.comments (id, thread_id, author, body) \
         SELECT gen_random_uuid(), $1, $2, 'x' FROM generate_series(1, 98)",
    )
    .bind(th)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comments WHERE thread_id = $1",
            th
        )
        .await,
        99
    );
    let (s, v) = reply(&f, wb, th, tok, "100").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, v) = reply(&f, wb, th, tok, "101").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::CONFLICT, "comment_limit"),
        "{v}"
    );
    assert_eq!(v["details"]["limit"], 100);

    // Tombstones still count: deleting does not free a slot of the thread.
    let first: Uuid = sqlx::query_scalar(
        "SELECT id FROM sheets.comments WHERE thread_id = $1 ORDER BY created_at, id LIMIT 1",
    )
    .bind(th)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (s, _) = delete(&f, wb, th, first, tok).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = reply(&f, wb, th, tok, "again").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::CONFLICT, "comment_limit"),
        "{v}"
    );
}

#[tokio::test]
async fn the_31st_write_in_a_minute_is_429() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let tok = &f.editor_tok;
    let t = thread(&f, wb, tok, "1").await;
    let th = id_of(&t);
    for i in 2..=30 {
        let (s, v) = reply(&f, wb, th, tok, &format!("{i}")).await;
        assert_eq!(s, StatusCode::CREATED, "write {i}: {v}");
    }
    let (s, v) = reply(&f, wb, th, tok, "31").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::TOO_MANY_REQUESTS, "comment_rate"),
        "{v}"
    );
    let (s, v) = post_at(&f, wb, tok, cell(3, 3), "32").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::TOO_MANY_REQUESTS, "comment_rate"),
        "{v}"
    );
    // Others, and the same person in another workbook, are not held back.
    let (s, v) = reply(&f, wb, th, &f.owner_tok, "mine").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let other = sheet_workbook(&f).await;
    let (s, v) = post_at(&f, other, tok, cell(0, 0), "elsewhere").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    // Reading is not counted.
    let (s, _) = list(&f, wb, tok, "").await;
    assert_eq!(s, StatusCode::OK);
}

// ---------------------------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn trash_hides_restore_shows_delete_for_ever_leaves_nothing_and_a_duplicate_has_none() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let owner = &f.owner_tok;
    let t = thread(&f, wb, owner, "kept").await;
    let (th, c) = (id_of(&t), id_of(&t["comments"][0]));
    sqlx::query("INSERT INTO sheets.comment_mentions (comment_id, user_id) VALUES ($1, $2)")
        .bind(c)
        .bind(f.editor)
        .execute(&f.db.pool)
        .await
        .unwrap();

    // Trash hides, restore shows.
    let (s, _) = f.call("POST", &format!("/{wb}/trash"), owner, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    for tok in [owner, &f.editor_tok] {
        let (s, _) = list(&f, wb, tok, "").await;
        assert_eq!(s, StatusCode::NOT_FOUND, "trashed");
        let (s, _) = get_thread(&f, wb, th, tok).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = reply(&f, wb, th, tok, "x").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }
    let (s, v) = post_at(&f, wb, owner, cell(1, 1), "x").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comments WHERE thread_id = $1",
            th
        )
        .await,
        1,
        "kept"
    );
    let (s, _) = f.call("POST", &format!("/{wb}/restore"), owner, None).await;
    assert!(s.is_success(), "{s}");
    let (s, v) = list(&f, wb, owner, "").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["threads"][0]["comments"][0]["body"], "kept");

    // A duplicate starts without comments.
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/duplicate"),
            owner,
            Some(json!({ "name": "copy" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let copy = id_of(&v);
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_threads WHERE workbook_id = $1",
            copy
        )
        .await,
        0
    );
    let (_, v) = list(&f, copy, owner, "?status=all").await;
    assert_eq!(v["threads"], json!([]));

    // Delete for ever leaves no row in the four tables.
    sqlx::query("INSERT INTO sheets.comment_places (thread_id, from_version, tab, r, c) VALUES ($1, 99, 's1', 0, 0)")
        .bind(th)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, _) = f.call("POST", &format!("/{wb}/trash"), owner, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = f.call("DELETE", &format!("/{wb}"), owner, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_threads WHERE id = $1",
            th
        )
        .await,
        0
    );
    assert_eq!(
        rows(&f, "SELECT count(*) FROM sheets.comments WHERE id = $1", c).await,
        0
    );
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_places WHERE thread_id = $1",
            th
        )
        .await,
        0
    );
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_mentions WHERE comment_id = $1",
            c
        )
        .await,
        0
    );
}

#[tokio::test]
async fn an_author_whose_account_is_gone_is_a_former_user() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let ghost = Uuid::new_v4();
    let th = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, r, c, created_by, resolved_by, resolved_at) \
         VALUES ($1, $2, 'cell', 's1', 0, 0, $3, $3, now())",
    )
    .bind(th)
    .bind(wb)
    .bind(ghost)
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sheets.comments (id, thread_id, author, body) VALUES ($1, $2, $3, 'bye')",
    )
    .bind(Uuid::new_v4())
    .bind(th)
    .bind(ghost)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (s, v) = get_thread(&f, wb, th, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["comments"][0]["author"],
        json!({ "id": ghost, "name": "Former user" })
    );
    assert_eq!(v["resolved"]["by"]["name"], "Former user");
    // A live account shows a name: the part before @ when it has none.
    let t = thread(&f, wb, &f.owner_tok, "x").await;
    let name = t["comments"][0]["author"]["name"].as_str().unwrap();
    assert!(name.starts_with("u_"), "{name}");
}

// ---------------------------------------------------------------------------------------------
// Listing
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn threads_450_come_in_three_pages_without_gaps_while_one_is_added() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let tok = &f.owner_tok;
    bulk_threads(&f, wb, f.owner, 450).await;
    let all: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sheets.comment_threads WHERE workbook_id = $1 ORDER BY last_at DESC, id DESC",
    )
    .bind(wb)
    .fetch_all(&f.db.pool)
    .await
    .unwrap();

    let (s, p1) = list(&f, wb, tok, "").await;
    assert_eq!(s, StatusCode::OK, "{p1}");
    assert_eq!(p1["threads"].as_array().unwrap().len(), 200);
    assert_eq!(p1["open_count"], 450);
    let c1 = p1["next"].as_str().unwrap().to_string();

    // A new thread arrives between the pages: it is the newest, so it is not on later pages.
    let fresh = thread(&f, wb, tok, "new").await;

    let (s, p2) = list(&f, wb, tok, &format!("?cursor={c1}")).await;
    assert_eq!(s, StatusCode::OK, "{p2}");
    assert_eq!(p2["threads"].as_array().unwrap().len(), 200);
    assert_eq!(p2["open_count"], 451);
    let c2 = p2["next"].as_str().unwrap().to_string();
    let (_, p3) = list(&f, wb, tok, &format!("?cursor={c2}")).await;
    assert_eq!(p3["threads"].as_array().unwrap().len(), 50);
    assert!(p3["next"].is_null());

    let seen: Vec<Uuid> = [&p1, &p2, &p3]
        .iter()
        .flat_map(|p| p["threads"].as_array().unwrap().iter().map(id_of))
        .collect();
    assert_eq!(seen, all, "every thread once, in order, no gap, no repeat");
    assert!(!seen.contains(&id_of(&fresh)));

    // A malformed cursor is a 400.
    for bad in [
        "x",
        "12_notauuid",
        "abc_00000000-0000-0000-0000-000000000000",
    ] {
        let (s, v) = list(&f, wb, tok, &format!("?cursor={bad}")).await;
        assert_eq!(
            (s, code(&v)),
            (StatusCode::BAD_REQUEST, "invalid_input"),
            "{bad}: {v}"
        );
    }
}

#[tokio::test]
async fn status_and_tab_filters_and_a_reply_moves_a_thread_up() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let tok = &f.owner_tok;
    let a = thread(&f, wb, tok, "a").await;
    let b = thread(&f, wb, tok, "b").await;
    let (a, b) = (id_of(&a), id_of(&b));
    let ids =
        |v: &Value| -> Vec<Uuid> { v["threads"].as_array().unwrap().iter().map(id_of).collect() };
    let (_, v) = list(&f, wb, tok, "").await;
    assert_eq!(ids(&v), [b, a], "newest activity first");
    let (s, _) = reply(&f, wb, a, tok, "bump").await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, v) = list(&f, wb, tok, "").await;
    assert_eq!(ids(&v), [a, b]);

    let (s, _) = resolve(&f, wb, a, tok, true).await;
    assert_eq!(s, StatusCode::OK);
    let (_, open) = list(&f, wb, tok, "?status=open").await;
    let (_, done) = list(&f, wb, tok, "?status=resolved").await;
    let (_, all) = list(&f, wb, tok, "?status=all").await;
    assert_eq!(
        (ids(&open), ids(&done), ids(&all).len()),
        (vec![b], vec![a], 2)
    );
    assert_eq!(
        all["open_count"], 1,
        "open_count counts open threads whatever the filter"
    );
    let (_, none) = list(&f, wb, tok, "?status=all&tab=other").await;
    assert_eq!(none["threads"], json!([]));
    let (s, v) = list(&f, wb, tok, "?status=bogus").await;
    assert!(s.is_client_error(), "{s} {v}");
}

/// S5 B6: `EditState.can.comment` is on for whoever may write comments (§7.3), in the state
/// of `start` and of `GET edit`; a reader without the right still reads the threads.
#[tokio::test]
async fn can_comment_in_the_edit_state_follows_7_3() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let _ = thread(&f, wb, &f.owner_tok, "hello").await;
    let holder = Uuid::new_v4();
    let (s, v) = start(&f, wb, &f.editor_tok, holder).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["state"]["can"]["comment"], true, "start: {v}");
    let (_, read_only) = custom_member(&mut f, &["sheet:read"]).await;
    let (_, typed) = custom_member(&mut f, &["sheet:read", "sheet:comment"]).await;
    for (who, tok, want) in [
        ("owner", f.owner_tok.clone(), true),
        ("editor", f.editor_tok.clone(), true),
        (
            "viewer (ws_viewer holds sheet:comment)",
            f.viewer_tok.clone(),
            true,
        ),
        ("admin", f.admin_tok.clone(), true),
        ("sheet:read only", read_only.clone(), false),
        ("sheet:read + sheet:comment", typed, true),
    ] {
        let (s, v) = edit_state(&f, wb, &tok, Uuid::new_v4()).await;
        assert_eq!(s, StatusCode::OK, "{who}: {v}");
        assert_eq!(v["can"]["comment"], want, "{who}: {v}");
    }
    // Without the right the threads are still there to read.
    let (s, v) = list(&f, wb, &read_only, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["threads"].as_array().map(Vec::len), Some(1), "{v}");
}

// ---------------------------------------------------------------------------------------------
// What never reaches the audit trail or the log
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn no_comment_text_or_address_reaches_the_audit_trail_or_the_log() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let tok = &f.owner_tok;
    f.drain_audit().await;

    let sink = Sink::default();
    let writer = sink.clone();
    let _log = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish(),
    );

    // Row 41, column 7 is H42.
    let (s, t) = post_at(&f, wb, tok, cell(41, 7), &format!("{CANARY} first")).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    let (th, c) = (id_of(&t), id_of(&t["comments"][0]));
    let (s, r) = reply(&f, wb, th, &f.editor_tok, &format!("{CANARY} reply")).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let (s, _) = edit(&f, wb, th, c, tok, &format!("{CANARY} edited")).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = resolve(&f, wb, th, tok, true).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = resolve(&f, wb, th, tok, false).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = delete(&f, wb, th, id_of(&r), &f.editor_tok).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    // A refused write is logged by nobody with its text either.
    let (s, _) = reply(
        &f,
        wb,
        th,
        &f.viewer_tok,
        &"x".repeat(5_000).replace('x', CANARY),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = list(&f, wb, tok, "?status=all").await;
    assert_eq!(s, StatusCode::OK);

    let events = f.drain_audit().await;
    for action in [
        "sheet.comment_create",
        "sheet.comment_update",
        "sheet.comment_delete",
        "sheet.comment_resolve",
        "sheet.comment_reopen",
    ] {
        let d = sheet_mutation(&events, action, wb)
            .unwrap_or_else(|| panic!("{action} was audited: {events:?}"));
        assert_eq!(d["thread"], json!(th), "{action}");
        assert!(d["version"].is_i64(), "{action}");
    }
    let del = sheet_mutation(&events, "sheet.comment_delete", wb).unwrap();
    assert_eq!(del["own"], true);
    let dump = format!("{events:?}");
    for needle in [CANARY, "H42", "first", "edited"] {
        assert!(
            !dump.contains(needle),
            "{needle} reached the audit trail: {dump}"
        );
    }
    let log = String::from_utf8_lossy(&sink.0.lock().unwrap()).to_string();
    assert!(!log.contains(CANARY), "comment text reached the log");
    assert!(!log.contains("H42"), "a cell address reached the log");
}

// ---------------------------------------------------------------------------------------------
// Editing needs the comment right; a rev from the future is refused
// ---------------------------------------------------------------------------------------------

async fn drop_perm(f: &mut Fixture, uid: Uuid, perm: &str) {
    sqlx::query(
        "DELETE FROM role_permissions WHERE permission = $2 AND role_id IN \
           (SELECT role_id FROM access_grants WHERE principal_id = $1)",
    )
    .bind(uid)
    .bind(perm)
    .execute(&f.db.pool)
    .await
    .unwrap();
    f.state.pdp = Arc::new(
        CedarPdp::build(f.db.clone(), &egret_events::EventBus::new())
            .await
            .unwrap(),
    );
    f.app = sheets_app(f.state.clone());
}

#[tokio::test]
async fn an_author_who_lost_the_comment_right_cannot_edit_but_can_delete() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (uid, tok) = custom_member(&mut f, &["sheet:read", "sheet:comment"]).await;
    let t = thread(&f, wb, &tok, "mine").await;
    let (th, c) = (id_of(&t), id_of(&t["comments"][0]));
    assert_eq!(t["comments"][0]["can"]["edit"], true);

    drop_perm(&mut f, uid, "sheet:comment").await;
    let (s, v) = get_thread(&f, wb, th, &tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["comments"][0]["can"]["edit"], false,
        "the flag follows the rule: {v}"
    );
    let (s, v) = edit(&f, wb, th, c, &tok, "new text").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::FORBIDDEN, "comment_forbidden"),
        "{v}"
    );
    let body: String = sqlx::query_scalar("SELECT body FROM sheets.comments WHERE id = $1")
        .bind(c)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(body, "mine", "nothing was written");
    let (s, v) = delete(&f, wb, th, c, &tok).await;
    assert_eq!(
        s,
        StatusCode::NO_CONTENT,
        "delete stays with the author: {v}"
    );
}

#[tokio::test]
async fn an_author_with_write_only_can_edit() {
    let mut f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (_, tok) = custom_member(&mut f, &["sheet:read", "sheet:write"]).await;
    let t = thread(&f, wb, &tok, "mine").await;
    assert_eq!(t["comments"][0]["can"]["edit"], true, "{t}");
    let (s, v) = edit(&f, wb, id_of(&t), id_of(&t["comments"][0]), &tok, "changed").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["body"], "changed");
}

#[tokio::test]
async fn a_rev_from_the_future_is_refused_and_the_current_one_is_taken() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let rev = revs(&f, wb).await.0;
    async fn call(f: &Fixture, wb: Uuid, rev: i64) -> (StatusCode, Value) {
        f.call(
            "POST",
            &format!("/{wb}/comments"),
            &f.owner_tok,
            Some(json!({ "rev": rev, "anchor": cell(0, 0), "body": "x", "mentions": [] })),
        )
        .await
    }
    let (s, v) = call(&f, wb, rev).await;
    assert_eq!(s, StatusCode::CREATED, "the current rev: {v}");
    let (s, v) = call(&f, wb, rev + 1).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_input"),
        "{v}"
    );
    assert!(v.to_string().contains("rev"), "names the field: {v}");
    assert_eq!(
        rows(
            &f,
            "SELECT count(*) FROM sheets.comment_threads WHERE workbook_id = $1",
            wb
        )
        .await,
        1
    );
}
