//! S5 B1: with a session, every route of §9.1 not built yet reaches its own
//! `501 not_implemented` stub (spec 2026-12-25-r5-sheets-s5-collaboration-design.md); B2 built
//! the edit state, start, renew and release (`tests/s5_lease.rs`); B3 take over, move here
//! and requests (`tests/s5_handover.rs`). DB-gated.
//!
//! A stub that answers 501 proves the request was routed to it: `GET /sheets/mentions`
//! caught by `/sheets/{id}` would fail the UUID path, and `GET …/comments/rows` caught by
//! `…/comments/{thread}` likewise, both as `400`.

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const T: &str = "00000000-0000-0000-0000-000000000002";
const C: &str = "00000000-0000-0000-0000-000000000003";

fn client() -> Value {
    json!({ "client": T })
}

fn hold() -> Value {
    json!({ "client": T, "lease_id": C })
}

fn create_thread() -> Value {
    json!({ "rev": 1, "anchor": { "kind": "cell", "tab": "t2", "r": 0, "c": 0 }, "body": "x", "mentions": [] })
}

fn text() -> Value {
    json!({ "body": "x", "mentions": [] })
}

fn routes(wb: Uuid) -> Vec<(&'static str, String, Option<Value>)> {
    let b = format!("/{wb}");
    vec![
        ("GET", format!("{b}/stream?client={T}"), None),
        ("GET", format!("{b}/comments"), None),
        (
            "GET",
            format!("{b}/comments?status=all&tab=t2&cursor=x"),
            None,
        ),
        ("POST", format!("{b}/comments"), Some(create_thread())),
        ("GET", format!("{b}/comments/{C}"), None),
        ("POST", format!("{b}/comments/{C}/replies"), Some(text())),
        ("PUT", format!("{b}/comments/{C}/replies/{T}"), Some(text())),
        ("DELETE", format!("{b}/comments/{C}/replies/{T}"), None),
        (
            "PUT",
            format!("{b}/comments/{C}/resolved"),
            Some(json!({ "resolved": true })),
        ),
        (
            "GET",
            format!("{b}/comments/rows?object=iceberg.sales.orders&session=s"),
            None,
        ),
        (
            "GET",
            format!("{b}/tables/iceberg.sales.orders/row-key"),
            None,
        ),
        (
            "PUT",
            format!("{b}/tables/iceberg.sales.orders/row-key"),
            Some(json!({ "columns": ["order_id"] })),
        ),
        ("GET", format!("{b}/mention-candidates?q=an"), None),
        ("GET", "/mentions".into(), None),
        ("GET", "/mentions?unread=true&cursor=x".into(), None),
        (
            "POST",
            "/mentions/read".into(),
            Some(json!({ "comments": [] })),
        ),
    ]
}

#[tokio::test]
async fn every_s5_route_reaches_its_501_stub_with_a_session() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let mut problems = Vec::new();
    for (method, path, body) in routes(wb) {
        let (status, v) = f.call(method, &path, &f.editor_tok, body).await;
        if status != StatusCode::NOT_IMPLEMENTED || v["code"] != "not_implemented" {
            problems.push(format!("{method} {path}: {status} {v}"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// B2's routes left their stubs: each answers from its own handler.
#[tokio::test]
async fn the_b2_edit_routes_are_built() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let b = format!("/{wb}");
    let built = [
        ("GET", format!("{b}/edit?client={T}"), None, StatusCode::OK),
        (
            "POST",
            format!("{b}/edit/start"),
            Some(client()),
            StatusCode::OK,
        ),
        (
            "POST",
            format!("{b}/edit/renew"),
            Some(hold()),
            StatusCode::CONFLICT,
        ),
        (
            "POST",
            format!("{b}/edit/release"),
            Some(hold()),
            StatusCode::NO_CONTENT,
        ),
    ];
    for (method, path, body, want) in built {
        let (status, v) = f.call(method, &path, &f.editor_tok, body).await;
        assert_eq!(status, want, "{method} {path}: {v}");
    }
}

/// B3's routes left their stubs: each answers from its own handler (the editor is neither the
/// owner nor the holder).
#[tokio::test]
async fn the_b3_edit_routes_are_built() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let b = format!("/{wb}");
    let built = [
        (
            "POST",
            format!("{b}/edit/take-over"),
            Some(client()),
            StatusCode::FORBIDDEN,
        ),
        (
            "POST",
            format!("{b}/edit/move-here"),
            Some(client()),
            StatusCode::OK,
        ),
        (
            "POST",
            format!("{b}/edit/requests"),
            Some(client()),
            StatusCode::CREATED,
        ),
        (
            "DELETE",
            format!("{b}/edit/requests/{C}"),
            None,
            StatusCode::NOT_FOUND,
        ),
        (
            "POST",
            format!("{b}/edit/requests/{C}/answer"),
            Some(json!({ "client": T, "lease_id": C, "give": true })),
            StatusCode::FORBIDDEN,
        ),
    ];
    for (method, path, body, want) in built {
        let (status, v) = f.call(method, &path, &f.editor_tok, body).await;
        assert_eq!(status, want, "{method} {path}: {v}");
        assert_ne!(v["code"], "not_implemented", "{method} {path}: {v}");
    }
}

/// Fixed segments win over path parameters: without their own routes these requests would
/// reach `GET /sheets/{id}` and `GET …/comments/{thread}` and fail the UUID path.
#[tokio::test]
async fn mentions_and_comment_rows_are_not_caught_by_path_parameters() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    for path in [
        "/mentions".to_string(),
        format!("/{wb}/comments/rows?object=o&session=s"),
    ] {
        let (status, v) = f.call("GET", &path, &f.viewer_tok, None).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{path}: {v}");
        assert_eq!(v["code"], "not_implemented", "{path}: {v}");
    }
}

/// Unknown fields are refused before any handler logic, also while the routes are stubs.
#[tokio::test]
async fn unknown_fields_are_refused_on_s5_bodies() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let mut extra_anchor = create_thread();
    extra_anchor["anchor"]["extra"] = json!(1);
    for (method, path, body) in [
        (
            "POST",
            format!("/{wb}/edit/start"),
            json!({ "client": T, "lease_id": C }),
        ),
        ("POST", format!("/{wb}/comments"), {
            let mut b = create_thread();
            b["surprise"] = json!(1);
            b
        }),
        ("POST", format!("/{wb}/comments"), extra_anchor),
        (
            "POST",
            format!("/{wb}/comments/{C}/replies"),
            json!({ "body": "x", "mentions": [], "html": "<b>" }),
        ),
        (
            "POST",
            "/mentions/read".into(),
            json!({ "comments": [], "all": true }),
        ),
    ] {
        let (status, v) = f.call(method, &path, &f.editor_tok, Some(body)).await;
        assert!(
            status.is_client_error() && status != StatusCode::UNAUTHORIZED,
            "{method} {path}: {status} {v}"
        );
    }
}
