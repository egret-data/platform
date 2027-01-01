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

    // Editor: dbt:read lists projects; dbt:develop passes authorisation (the unconfigured launcher's 503) ...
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
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert_eq!(b["code"], "dbt_not_configured", "{b}");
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
/// authorisation and meets the stub's 501 (pools are real: a missing pool is 404). Rerun is a real route and is checked separately in
/// `rerun_is_admin_only_and_answers_503_or_404_without_an_executor`.
#[tokio::test]
async fn p44_write_routes_are_admin_only_and_answer_501() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let editor = fx.member("ws_editor").await;
    let admin = fx.member("ws_admin").await;
    let (id, env, _run, bf) = (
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
                || (rest.contains("/pause") || rest.contains("/resume") || rest.contains("/pools/"))
                    && s == StatusCode::NOT_FOUND,
            "admin {m} {rest}: {s} {b}"
        );
    }
}

/// Rerun is a real route: a non-admin is refused (403) before anything is read; an admin on a
/// server with no job executor gets 503 `dbt_not_configured`, or 404 when the run is not found.
#[tokio::test]
async fn rerun_is_admin_only_and_answers_503_or_404_without_an_executor() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let editor = fx.member("ws_editor").await;
    let admin = fx.member("ws_admin").await;
    let rest = format!("/projects/{}/runs/{}/rerun", Uuid::new_v4(), Uuid::new_v4());
    // The route reads its body (`from` is required) after authorisation.
    let body = r#"{"from":"start"}"#;
    let (s, b) = fx.send_json("POST", &rest, Some(&editor), true, body).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "editor {rest}: {b}");
    let (s, b) = fx.send_json("POST", &rest, Some(&admin), true, body).await;
    assert_ne!(s, StatusCode::NOT_IMPLEMENTED, "admin {rest}: {b}");
    assert!(
        s == StatusCode::SERVICE_UNAVAILABLE || s == StatusCode::NOT_FOUND,
        "admin {rest}: {s} {b}"
    );
    if s == StatusCode::SERVICE_UNAVAILABLE {
        assert_eq!(b["code"], "dbt_not_configured", "{b}");
    }
}

/// P4.5: a user with no session is refused (401). The admin passes authorisation: Health and
/// Catalog are real and answer 404 for a project that does not exist; data diff is still a stub and answer 501 (a POST with the empty probe body may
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
        } else if m == "POST" && rest.ends_with("/freshness/snippet") {
            // The probe body is empty: the body is read before the project is looked up.
            assert_eq!(s, StatusCode::BAD_REQUEST, "admin {m} {rest}: {s} {b}");
        } else {
            assert_eq!(s, StatusCode::NOT_FOUND, "admin {m} {rest}: {s} {b}");
        }
    }
}

/// `dbt.launcher = none`: every route that needs a session runner says so with 503
/// `dbt_not_configured` (sessions, files, git, lint, format, manifest), never 501 "not implemented".
#[tokio::test]
async fn every_session_route_without_a_launcher_is_503_dbt_not_configured() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let editor = fx.member("ws_editor").await;
    let id = Uuid::new_v4();
    let s = format!("/projects/{id}/session");
    let routes = [
        ("POST", s.clone()),
        ("GET", s.clone()),
        ("DELETE", s.clone()),
        ("GET", format!("{s}/files")),
        ("GET", format!("{s}/file?path=models/a.sql")),
        ("PUT", format!("{s}/file")),
        ("DELETE", format!("{s}/file?path=models/a.sql")),
        ("POST", format!("{s}/file/move")),
        ("GET", format!("{s}/git/status")),
        ("POST", format!("{s}/lint")),
        ("POST", format!("{s}/format")),
        ("GET", format!("{s}/manifest/lineage")),
        ("GET", format!("{s}/manifest/index")),
        ("POST", format!("{s}/preview")),
        ("POST", format!("{s}/compile")),
        ("POST", format!("{s}/invocations")),
    ];
    // `session/defer` looks the project up (404) before it asks for a runner, so it needs a real one.
    let admin = fx.member("dbt_secret_manager").await;
    let eng = common::engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let new = serde_json::json!({
        "name": "Shop",
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (st, p) = fx
        .send_json("POST", "/projects", Some(&admin), true, &new.to_string())
        .await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    let real = p["id"].as_str().unwrap();
    let routes: Vec<(&str, String)> = routes
        .into_iter()
        .chain([("POST", format!("/projects/{real}/session/defer"))])
        .collect();
    // The runtime answer is half of the contract: the operation must also declare the 503.
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let ops = doc["paths"].as_object().unwrap();
    for (m, rest) in &routes {
        let path = rest.split('?').next().unwrap();
        let segs: Vec<&str> = path.split('/').collect();
        let hit = ops.iter().find(|(doc_path, item)| {
            let tail = doc_path
                .strip_prefix("/api/ws/{workspace}/dbt")
                .unwrap_or("");
            let d: Vec<&str> = tail.split('/').collect();
            d.len() == segs.len()
                && d.iter()
                    .zip(&segs)
                    .all(|(a, b)| a == b || a.starts_with('{'))
                && item.get(m.to_lowercase()).is_some()
        });
        let (doc_path, item) = hit.unwrap_or_else(|| panic!("{m} {rest} is not documented"));
        assert!(
            item[m.to_lowercase()]["responses"].get("503").is_some(),
            "{m} {doc_path} answers 503 dbt_not_configured but does not declare it"
        );
    }
    for (m, rest) in routes {
        let body = if rest.ends_with("/file") && m == "PUT" {
            r#"{"content":"select 1"}"#
        } else if rest.ends_with("/file/move") {
            r#"{"from":"models/a.sql","to":"models/b.sql"}"#
        } else if rest.ends_with("/invocations") && m == "POST" {
            r#"{"command":"build"}"#
        } else if rest.ends_with("/session/defer") {
            r#"{"environment":null}"#
        } else {
            r#"{"path":"models/a.sql"}"#
        };
        let (st, b) = fx.send_json(m, &rest, Some(&editor), true, body).await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{m} {rest}: {b}");
        assert_eq!(b["code"], "dbt_not_configured", "{m} {rest}: {b}");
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

/// P4.5 routes that are still stubs: none. Health, Catalog, freshness and data diff are real.
fn is_p45_stub(path: &str) -> bool {
    let _ = path;
    false
}

/// Slice A10 planning contract: the routes whose handler has not landed yet answer 501.
/// T2a-2 landed issue create, get, update and delete; T2a-3 landed the timeline, comments
/// and people; each later task takes its routes out.
fn is_planning_stub(method: &str, path: &str) -> bool {
    if (path == "/api/ws/{workspace}/dbt/plan/issues" && method == "GET")
        || (path == "/api/ws/{workspace}/dbt/plan/board" && matches!(method, "GET" | "PATCH"))
    {
        return false;
    }
    if (path == "/api/ws/{workspace}/dbt/plan/labels" && matches!(method, "GET" | "POST"))
        || (path == "/api/ws/{workspace}/dbt/plan/labels/{label}"
            && matches!(method, "PATCH" | "DELETE"))
        || (path == "/api/ws/{workspace}/dbt/plan/milestones" && matches!(method, "GET" | "POST"))
        || (path == "/api/ws/{workspace}/dbt/plan/milestones/{milestone}"
            && matches!(method, "PATCH" | "DELETE"))
    {
        return false;
    }
    if path == "/api/ws/{workspace}/dbt/plan/issues/{n}/branches" && method == "POST" {
        return false;
    }
    let issue_item = path == "/api/ws/{workspace}/dbt/plan/issues/{n}";
    if issue_item && matches!(method, "GET" | "PATCH" | "DELETE") {
        return false;
    }
    if path == "/api/ws/{workspace}/dbt/plan/issues" && method == "POST" {
        return false;
    }
    if path == "/api/ws/{workspace}/dbt/plan/issues/{n}/timeline" && method == "GET" {
        return false;
    }
    if path == "/api/ws/{workspace}/dbt/plan/issues/{n}/comments" && method == "POST" {
        return false;
    }
    if path == "/api/ws/{workspace}/dbt/plan/comments/{comment}"
        && matches!(method, "PATCH" | "DELETE")
    {
        return false;
    }
    if path == "/api/ws/{workspace}/dbt/plan/people" && method == "GET" {
        return false;
    }
    if path == "/api/ws/{workspace}/dbt/plan/issues/{n}/pull-requests/{project}/{cr}"
        && matches!(method, "PUT" | "DELETE")
    {
        return false;
    }
    // Contract only until the next commit.
    if path.ends_with("/dbt/projects/{id}/deployments/{dep}/issues") {
        return true;
    }
    if path.ends_with("/dbt/projects/{id}/change-requests/{cr}/issues") && method == "GET" {
        return false;
    }
    path.starts_with("/api/ws/{workspace}/dbt/plan/")
        || path.ends_with("/dbt/projects/{id}/change-requests/{cr}/issues")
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
            .replace("{flow}", &Uuid::new_v4().to_string())
            .replace("{key}", "2026-01-01")
            .replace("{node}", "model.shop.orders")
            .replace("{name}", "manifest.json")
            .replace("{comment}", &Uuid::new_v4().to_string())
            .replace("{label}", &Uuid::new_v4().to_string())
            .replace("{milestone}", &Uuid::new_v4().to_string())
            .replace("{project}", &Uuid::new_v4().to_string())
            .replace("{cr}", "1");
        for method in item.as_object().unwrap().keys() {
            let (status, body) = fx
                .send(&method.to_uppercase(), &rest, Some(&admin), true)
                .await;
            if path.contains("/session") {
                // launcher = none: 503 dbt_not_configured; a route with a typed body is refused 400 for the empty
                // body the probe sends (parsed after authz); the database-backed invocation
                // reads answer 404 for the random project id. Never 405/403 for an admin.
                assert!(
                    status == StatusCode::SERVICE_UNAVAILABLE
                        || (matches!(status, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND)
                            && body.get("error").is_some()),
                    "{method} {path}: {status} {body}"
                );
            } else {
                // Project routes are real now: they answer with their own status, and an
                // unmounted route would be a 404/405 with NO json error body.
                assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
                let method_upper = method.to_uppercase();
                if !is_p44_stub(path) && !is_planning_stub(&method_upper, path) {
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
        checked, 215,
        "the contract declares 215 operations (180 + 25 slice A10 planning + 6 of the pull request list and page + 3 of the reviewers + 3 of mentions - 2 of the removed legacy workflow report)"
    );
}
