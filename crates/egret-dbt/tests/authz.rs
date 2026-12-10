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

/// P4.4 stubs: `pipeline:manage`, `pipeline:backfill` and pool writes (`dbt:manage`) belong to
/// `ws_admin` only. The editor is refused (403) before the body is read; the admin passes
/// authorisation and meets the stub's 501.
#[tokio::test]
async fn p44_write_routes_are_admin_only_and_answer_501() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let editor = fx.member("ws_editor").await;
    let admin = fx.member("ws_admin").await;
    let (id, env, run, bf) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    for (m, rest) in [
        (
            "POST",
            format!("/projects/{id}/environments/{env}/pipelines/daily/pause"),
        ),
        (
            "POST",
            format!("/projects/{id}/environments/{env}/pipelines/daily/resume"),
        ),
        (
            "POST",
            format!("/projects/{id}/pipelines/daily/backfills/plan"),
        ),
        ("POST", format!("/projects/{id}/backfills/{bf}/pause")),
        ("POST", format!("/projects/{id}/runs/{run}/rerun")),
        ("POST", "/pools".to_string()),
        ("DELETE", "/pools/lake_write".to_string()),
    ] {
        let (s, b) = fx.send(m, &rest, Some(&editor), true).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "editor {m} {rest}: {b}");
        let (s, b) = fx.send(m, &rest, Some(&admin), true).await;
        assert!(
            s == StatusCode::NOT_IMPLEMENTED
                || s == StatusCode::BAD_REQUEST
                // pause and resume are real: an unknown project is a 404.
                || (rest.contains("/pause") || rest.contains("/resume"))
                    && s == StatusCode::NOT_FOUND,
            "admin {m} {rest}: {s} {b}"
        );
    }
}

/// P4.5 stubs: a user with no session is refused (401), the admin passes authorisation and
/// meets the stub's 501 (a POST with the empty probe body may meet a 400 first), and an
/// unknown workspace id changes nothing: no route reads a table yet.
#[tokio::test]
async fn p45_routes_answer_501_after_authorisation() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let (id, env) = (Uuid::new_v4(), Uuid::new_v4());
    let node = "model.shop.orders";
    for (m, rest) in [
        ("GET", "/health/summary".to_string()),
        ("GET", format!("/projects/{id}/health?env={env}")),
        ("GET", format!("/projects/{id}/health/failures?env={env}")),
        ("GET", format!("/projects/{id}/catalog?env={env}")),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}/history?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}/tests?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}/freshness?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/lineage?env={env}&node={node}"),
        ),
        ("GET", format!("/projects/{id}/freshness?env={env}")),
        (
            "POST",
            format!("/projects/{id}/environments/{env}/freshness/check"),
        ),
        ("POST", format!("/projects/{id}/freshness/snippet")),
        ("GET", format!("/projects/{id}/change-requests/1/data-diff")),
    ] {
        let (s, b) = fx.send(m, &rest, None, true).await;
        // A POST without a session may meet the CSRF guard (403) before the session check.
        assert!(
            s == StatusCode::UNAUTHORIZED || (m == "POST" && s == StatusCode::FORBIDDEN),
            "anonymous {m} {rest}: {s} {b}"
        );
        let (s, b) = fx.send(m, &rest, Some(&admin), true).await;
        assert!(
            s == StatusCode::NOT_IMPLEMENTED || s == StatusCode::BAD_REQUEST,
            "admin {m} {rest}: {s} {b}"
        );
        if s == StatusCode::NOT_IMPLEMENTED {
            assert_eq!(b["code"], "not_implemented", "{m} {rest}: {b}");
        }
    }
}

/// P4.5: a user with no session is refused (401). The admin passes authorisation: Health and
/// Catalog are real and answer 404 for a project that does not exist; freshness (list, check,
/// snippet) and data diff are still stubs and answer 501 (a POST with the empty probe body may
/// meet a 400 first).
#[tokio::test]
async fn p45_routes_authorise_then_answer() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let (id, env) = (Uuid::new_v4(), Uuid::new_v4());
    let node = "model.shop.orders";
    for (m, rest) in [
        ("GET", "/health/summary".to_string()),
        ("GET", format!("/projects/{id}/health?env={env}")),
        ("GET", format!("/projects/{id}/health/failures?env={env}")),
        ("GET", format!("/projects/{id}/catalog?env={env}")),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}/history?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}/tests?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/nodes/{node}/freshness?env={env}"),
        ),
        (
            "GET",
            format!("/projects/{id}/catalog/lineage?env={env}&node={node}"),
        ),
        ("GET", format!("/projects/{id}/freshness?env={env}")),
        (
            "POST",
            format!("/projects/{id}/environments/{env}/freshness/check"),
        ),
        ("POST", format!("/projects/{id}/freshness/snippet")),
        ("GET", format!("/projects/{id}/change-requests/1/data-diff")),
    ] {
        let (s, b) = fx.send(m, &rest, None, true).await;
        // A POST without a session may meet the CSRF guard (403) before the session check.
        assert!(
            s == StatusCode::UNAUTHORIZED || (m == "POST" && s == StatusCode::FORBIDDEN),
            "anonymous {m} {rest}: {s} {b}"
        );
        let (s, b) = fx.send(m, &rest, Some(&admin), true).await;
        if is_p45_stub(&format!("/api/ws/{{workspace}}/dbt{rest}")) {
            assert!(
                s == StatusCode::NOT_IMPLEMENTED || s == StatusCode::BAD_REQUEST,
                "admin {m} {rest}: {s} {b}"
            );
            if s == StatusCode::NOT_IMPLEMENTED {
                assert_eq!(b["code"], "not_implemented", "{m} {rest}: {b}");
            }
        } else if rest == "/health/summary" {
            // Workspace-level: no project to miss, so an admin gets an (empty) summary.
            assert_eq!(s, StatusCode::OK, "admin {m} {rest}: {s} {b}");
        } else {
            assert_eq!(s, StatusCode::NOT_FOUND, "admin {m} {rest}: {s} {b}");
        }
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

/// P4.4 pipelines and P4.5 observability API: every route is mounted and authorised, and answers
/// 501 until their PRs land.
fn is_p44_stub(path: &str) -> bool {
    is_p45_stub(path)
        || path.contains("/pipelines")
        || path.contains("/backfills")
        || path.ends_with("/dbt/pools")
        || path.contains("/dbt/pools/")
        || path.ends_with("/dbt/runs")
        || path.ends_with("/rerun")
}

/// P4.5 routes that are still stubs: the freshness list, check and snippet, and data diff.
/// Health and Catalog (with a node's freshness) are real.
fn is_p45_stub(path: &str) -> bool {
    (path.contains("/freshness") && !path.contains("/catalog/")) || path.ends_with("/data-diff")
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
            .replace("{review}", &Uuid::new_v4().to_string())
            .replace("{login}", "octocat")
            .replace("{n}", "1")
            .replace("{check}", "parse")
            .replace("{step}", "0")
            .replace("{backfill}", &Uuid::new_v4().to_string())
            .replace("{key}", "2026-01-01")
            .replace("{node}", "model.shop.orders")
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
            } else {
                // Project routes are real now: they answer with their own status, and an
                // unmounted route would be a 404/405 with NO json error body.
                assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
                if !is_p44_stub(path) {
                    assert_ne!(status, StatusCode::NOT_IMPLEMENTED, "{method} {path}");
                }
                assert!(
                    status != StatusCode::NOT_FOUND || body.get("error").is_some(),
                    "{method} {path} is not mounted"
                );
            }
            checked += 1;
        }
    }
    assert_eq!(
        checked, 150,
        "the contract declares 150 operations (110 + 27 P4.4 stubs + 13 P4.5)"
    );
}
