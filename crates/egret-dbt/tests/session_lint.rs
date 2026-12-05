//! Lint and format over HTTP: real database, real Cedar PDP; the session server is the
//! in-process fake that records what it is sent.
mod common;
use axum::http::StatusCode;
use common::pod::*;
use serde_json::json;

fn lint_reply() -> serde_json::Value {
    json!({"diagnostics": [{"rule": "LT01", "message": "spacing", "line": 1, "column": 8,
                            "end_line": null, "end_column": null}], "fixed_sql": null})
}

#[tokio::test]
async fn lint_and_format_are_forwarded_with_the_session_bearer() {
    let (r, pod) = ready_rig().await;
    pod.reply("POST /lint", 200, lint_reply());
    pod.reply(
        "POST /format",
        200,
        json!({"formatted": "select 1\n", "unchanged": false}),
    );
    let sql = "SELECT  hunter2 FROM t";
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/lint",
            &json!({"path": "models/a.sql", "sql": sql, "fix": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["diagnostics"][0]["rule"], "LT01");
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/format",
            &json!({"path": "models/a.sql"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["formatted"].as_str(), v["unchanged"].as_bool()),
        (Some("select 1\n"), Some(false))
    );
    let sent = pod.calls("POST", "/lint");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body["sql"], sql);
    assert_eq!(sent[0].body["fix"], true);
    assert!(sent[0].auth.starts_with("Bearer "));
    // The pod needs no engine token for either: no credential travels with the text.
    assert!(sent[0].body.get("engine").is_none());
    // Audit: path and sizes, never the text.
    let audit = format!("{:?}", r.fx.drain_audit().await);
    assert!(
        audit.contains("dbt.lint") && audit.contains("dbt.format"),
        "{audit}"
    );
    assert!(audit.contains(&format!("{}", sql.len())), "{audit}");
    assert!(!audit.contains("hunter2"), "{audit}");
}

#[tokio::test]
async fn pod_refusals_keep_their_http_status() {
    let (r, pod) = ready_rig().await;
    for (status, code, want) in [
        (400, "invalid_path", StatusCode::BAD_REQUEST),
        (404, "not_found", StatusCode::NOT_FOUND),
        (413, "file_too_large", StatusCode::BAD_REQUEST),
        (400, "lint_failed", StatusCode::BAD_REQUEST),
    ] {
        pod.reply("POST /lint", status, json!({"error": "no", "code": code}));
        let (s, _) = r
            .pcall(
                &r.dev,
                "POST",
                "/lint",
                &json!({"path": "../x.sql"}).to_string(),
            )
            .await;
        assert_eq!(s, want, "{status} {code}");
    }
    pod.reply(
        "POST /format",
        500,
        json!({"error": "Traceback /secret", "code": "internal"}),
    );
    let (s, b) = r
        .pcall(
            &r.dev,
            "POST",
            "/format",
            &json!({"path": "a.sql"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!b.to_string().contains("secret"), "{b}");
}

#[tokio::test]
async fn another_users_session_is_not_reached_and_read_only_users_are_refused() {
    let (r, pod) = ready_rig().await;
    let other = r.fx.member("ws_editor").await;
    let reader = r.fx.member("dbt_manager_only").await; // dbt:read, no dbt:develop
    let viewer = r.fx.member("ws_viewer").await;
    let body = json!({"path": "models/a.sql", "sql": "select 1"}).to_string();
    for route in ["/lint", "/format"] {
        let (s, _) = r.pcall(&other, "POST", route, &body).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{route}: no session of their own");
        for who in [&reader, &viewer] {
            let (s, _) = r.pcall(who, "POST", route, &body).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{route}");
        }
    }
    assert!(
        pod.seen
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.path != "/lint" && c.path != "/format"),
        "nothing reached the owner's pod"
    );
}

#[tokio::test]
async fn lint_needs_a_ready_session() {
    let r = common::rig::rig().await;
    let body = json!({"path": "models/a.sql"}).to_string();
    let (s, _) = r.pcall(&r.dev, "POST", "/lint", &body).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no session yet");
    let (s, _) = r.pcall(&r.dev, "POST", "/lint", "{}").await;
    assert!(
        matches!(s, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND),
        "{s}"
    );
}
