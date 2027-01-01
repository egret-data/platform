//! The report and export of legacy workflows as pipelines is gone.

mod common;

use axum::http::StatusCode;
use common::Fixture;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn the_legacy_flow_report_is_gone() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = common::engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_str().expect("project id");

    for (method, path) in [
        ("GET", format!("/projects/{pid}/pipelines/legacy-flows")),
        (
            "POST",
            format!(
                "/projects/{pid}/pipelines/legacy-flows/{}/export",
                Uuid::new_v4()
            ),
        ),
    ] {
        let (s, b) = fx.send(method, &path, Some(&admin), true).await;
        assert!(
            matches!(s, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED),
            "{method} {path}: {s} {b}"
        );
    }

    let spec = include_str!("../../../openapi.json");
    assert!(!spec.contains("legacy-flows"), "openapi.json");
}
