//! P4.3 permission edges that QA asked for (#1055 D1, D2, D4, D5): who may raise a class, the
//! override answers `override_disabled`, a malformed merge body is refused, host identities and
//! the policy floor keep their scope. Authorisation runs before any project lookup, so a random
//! project id is enough.

mod common;
use axum::http::StatusCode;
use common::Fixture;
use serde_json::json;
use uuid::Uuid;

fn p(rest: &str) -> String {
    format!("/projects/{}{rest}", Uuid::new_v4())
}

#[tokio::test]
async fn raising_a_class_needs_policy_manage_not_only_review() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let editor = fx.member("ws_editor").await;
    let viewer = fx.member("ws_viewer").await;
    let body = json!({"class": "model_extending", "reason": "adds a public model"}).to_string();
    let url = p("/change-requests/1/classification");
    // ws_editor has dbt:review but not dbt:policy:manage.
    for (who, name) in [(&editor, "editor"), (&viewer, "viewer")] {
        let (s, b) = fx.send_json("POST", &url, Some(who), true, &body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{name}: {b}");
        // The viewer lacks dbt:read, so its message names that; the editor's names the key.
        let want = if name == "editor" {
            "dbt:policy:manage"
        } else {
            "dbt:"
        };
        assert!(
            b["error"].as_str().unwrap_or_default().contains(want),
            "{name}: {b}"
        );
    }
    let (s, b) = fx.send_json("POST", &url, Some(&admin), true, &body).await;
    assert_ne!(s, StatusCode::FORBIDDEN, "admin: {b}");
}

#[tokio::test]
async fn an_override_without_the_platform_right_is_override_disabled() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let editor = fx.member("ws_editor").await;
    let platform = fx.platform_admin().await;
    let url = p("/change-requests/1/merge");
    let with = json!({"head_sha": "abc", "override": {"reason": "incident, approved by on-call"}})
        .to_string();
    // ws_admin lacks the platform key: a distinct code, not the generic 403.
    for who in [&admin, &editor] {
        let (s, b) = fx.send_json("POST", &url, Some(who), true, &with).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert_eq!(b["code"], "override_disabled", "{b}");
    }
    // Without `override` the same caller is not told about overrides at all.
    let plain = json!({"head_sha": "abc"}).to_string();
    let (s, b) = fx.send_json("POST", &url, Some(&admin), true, &plain).await;
    assert_ne!(b["code"], "override_disabled", "{s} {b}");
    // A platform admin passes the permission check (and reaches the handler).
    let (s, b) = fx
        .send_json("POST", &url, Some(&platform), true, &with)
        .await;
    assert_ne!(b["code"], "override_disabled", "{s} {b}");
}

#[tokio::test]
async fn a_malformed_merge_body_is_refused_not_read_as_no_override() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let url = p("/change-requests/1/merge");
    for bad in [
        "not json",
        "{}",
        r#"{"head_sha":"abc","override":"yes"}"#,
        r#"{"head_sha":"abc","override":{}}"#,
    ] {
        let (s, b) = fx.send_json("POST", &url, Some(&admin), true, bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {b}");
    }
}

#[tokio::test]
async fn the_floor_is_platform_only_and_host_identities_need_policy_manage() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let editor = fx.member("ws_editor").await;
    let viewer = fx.member("ws_viewer").await;
    let platform = fx.platform_admin().await;
    let floor = json!({"min_approvals": 1, "forbid_self_approval": true, "required_checks": [],
        "allow_override": false, "require_design_gate": null})
    .to_string();
    for who in [&admin, &editor, &viewer] {
        let (s, b) = fx
            .send_json("PUT", "/policy-floor", Some(who), true, &floor)
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    }
    let (s, b) = fx
        .send_json("PUT", "/policy-floor", Some(&platform), true, &floor)
        .await;
    assert_ne!(s, StatusCode::FORBIDDEN, "{b}");
    // Host identities: writes are admin-only, reads need dbt:cr:read.
    let ident =
        json!({"host_kind": "github", "login": "octocat", "user_id": Uuid::new_v4()}).to_string();
    for who in [&editor, &viewer] {
        let (s, b) = fx
            .send_json("PUT", "/host-identities", Some(who), true, &ident)
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        let (s, b) = fx
            .send("DELETE", "/host-identities/octocat", Some(who), true)
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    }
    let (s, b) = fx
        .send("GET", "/host-identities", Some(&viewer), false)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = fx
        .send("GET", "/host-identities", Some(&editor), false)
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}
