//! `/api/ws/{workspace}/dbt…` authorisation contract (see `common` for the fixture).

mod common;
use axum::http::StatusCode;
use common::Fixture;
use uuid::Uuid;

#[tokio::test]
async fn feature_is_off_by_default_even_for_an_admin() {
    let fx = Fixture::new().await;
    let admin = fx.member("ws_admin").await;
    let (status, body) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "feature_disabled");
}

#[tokio::test]
async fn explicitly_disabling_the_feature_blocks_every_route() {
    let fx = Fixture::new().await;
    let admin = fx.member("ws_admin").await;
    fx.set_feature(true).await;
    fx.set_feature(false).await;
    let id = Uuid::new_v4();
    for (m, rest) in [
        ("GET", "/projects".to_string()),
        ("POST", "/projects".to_string()),
        ("POST", format!("/projects/{id}/session")),
        ("GET", format!("/projects/{id}/session/files")),
    ] {
        let (status, body) = fx.send(m, &rest, Some(&admin), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{m} {rest}: {body}");
        assert_eq!(body["code"], "feature_disabled");
    }
}

#[tokio::test]
async fn anonymous_is_401() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let (status, _) = fx.send("GET", "/projects", None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_dbt_read_the_project_list_is_403() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    // `ws_viewer` is seeded none of the `dbt:*` permissions (migration 0249).
    let viewer = fx.member("ws_viewer").await;
    let (status, body) = fx.send("GET", "/projects", Some(&viewer), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_ne!(
        body["code"], "feature_disabled",
        "refused for the permission, not the module"
    );
}

#[tokio::test]
async fn permissions_split_read_develop_manage() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let editor = fx.member("ws_editor").await;
    let admin = fx.member("ws_admin").await;
    let id = Uuid::new_v4();

    // Editor: dbt:read lists projects; dbt:develop passes authorisation (the session stub's 501) ...
    let (s, b) = fx.send("GET", "/projects", Some(&editor), false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = fx
        .send(
            "POST",
            &format!("/projects/{id}/session"),
            Some(&editor),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED, "{b}");
    // ... but dbt:manage (project writes, test-connection) is admin only.
    for (m, rest) in [
        ("POST", "/projects".to_string()),
        ("PATCH", format!("/projects/{id}")),
        ("DELETE", format!("/projects/{id}")),
        ("POST", format!("/projects/{id}/test-connection")),
    ] {
        let (s, b) = fx.send(m, &rest, Some(&editor), true).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "editor {m} {rest}: {b}");
        // The admin passes authorisation: an empty body is a 400 (create) and an unknown id a 404.
        let (s, b) = fx.send(m, &rest, Some(&admin), true).await;
        let expected = if rest == "/projects" {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::NOT_FOUND
        };
        assert_eq!(s, expected, "admin {m} {rest}: {b}");
        // ... and the editor is refused BEFORE the body is looked at.
        let (s, _) = fx
            .send_json(m, &rest, Some(&editor), true, "not json")
            .await;
        assert_eq!(
            s,
            StatusCode::FORBIDDEN,
            "editor {m} {rest} with a bad body"
        );
    }
}

#[tokio::test]
async fn mutating_routes_require_the_csrf_header() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let (status, _) = fx.send("POST", "/projects", Some(&admin), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Routes of dbt Studio P4.2 that only declare their contract so far (answer 501).
fn is_p42_stub(path: &str) -> bool {
    // Change requests themselves are real; CI, plan and preview of a CR are not yet.
    let real_cr = ["/close", "/reopen", "/sync", "/timeline"]
        .iter()
        .any(|t| path.ends_with(&format!("/change-requests/{{n}}{t}")))
        || path.ends_with("/change-requests")
        || path.ends_with("/change-requests/{n}");
    path.contains("/ci-settings") || (path.contains("/change-requests") && !real_cr)
}

/// The router and the OpenAPI fragment declare the same routes: every documented operation
/// is mounted (answers for an admin (501 for session routes), never an unmounted 404/405), so a route cannot be added to one
/// and forgotten in the other.
#[tokio::test]
async fn every_documented_operation_is_mounted() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let mut checked = 0;
    for (path, item) in doc["paths"].as_object().unwrap() {
        if path.starts_with("/api/hooks/") {
            // Public webhook: mounted outside this router (see `webhook_stub`).
            continue;
        }
        let rest = path
            .strip_prefix("/api/ws/{workspace}/dbt")
            .unwrap_or_else(|| panic!("{path} is not under /dbt"));
        let rest = rest
            .replace("{id}", &Uuid::new_v4().to_string())
            .replace("{invocation_id}", &Uuid::new_v4().to_string())
            .replace("{env}", &Uuid::new_v4().to_string())
            .replace("{job}", &Uuid::new_v4().to_string())
            .replace("{run}", &Uuid::new_v4().to_string())
            .replace("{release}", &Uuid::new_v4().to_string())
            .replace("{dep}", &Uuid::new_v4().to_string())
            .replace("{n}", "1")
            .replace("{check}", "parse")
            .replace("{step}", "0")
            .replace("{name}", "manifest.json");
        for method in item.as_object().unwrap().keys() {
            let (status, body) = fx
                .send(&method.to_uppercase(), &rest, Some(&admin), true)
                .await;
            if path.contains("/session") {
                // launcher = none: 501; a route with a typed body is refused 400 for the empty
                // body the probe sends (parsed after authz); the database-backed invocation
                // reads answer 404 for the random project id. Never 405/403 for an admin.
                assert!(
                    status == StatusCode::NOT_IMPLEMENTED
                        || (matches!(status, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND)
                            && body.get("error").is_some()),
                    "{method} {path}: {status} {body}"
                );
            } else if is_p42_stub(path) {
                // P4.2 contract stage: authorised, then 501 (400 for the empty body a typed
                // route is probed with).
                assert!(
                    matches!(
                        status,
                        StatusCode::NOT_IMPLEMENTED | StatusCode::BAD_REQUEST
                    ) && body.get("error").is_some(),
                    "{method} {path}: {status} {body}"
                );
            } else {
                // Project routes are real now: they answer with their own status, and an
                // unmounted route would be a 404/405 with NO json error body.
                assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
                assert_ne!(status, StatusCode::NOT_IMPLEMENTED, "{method} {path}");
                assert!(
                    status != StatusCode::NOT_FOUND || body.get("error").is_some(),
                    "{method} {path} is not mounted"
                );
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 90, "the contract declares 90 operations");
}
