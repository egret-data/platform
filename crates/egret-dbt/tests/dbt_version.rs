//! G7c: dbt version choices follow the runtime supported set (the configured images).

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

async fn fixture(supported: Vec<&'static str>) -> (Fixture, User) {
    let fx = Fixture::new().await;
    let fx = fx.with_supported_dbt_versions(supported);
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    (fx, admin)
}

async fn create_project(
    fx: &Fixture,
    admin: &User,
    name: &str,
    version: &str,
) -> (StatusCode, Value) {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({
        "name": name,
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
        "dbt_version": version,
    });
    fx.send_json("POST", "/projects", Some(admin), true, &body.to_string())
        .await
}

async fn create_env(
    fx: &Fixture,
    admin: &User,
    project: Uuid,
    name: &str,
    version: Option<&str>,
) -> (StatusCode, Value) {
    let mut body = json!({
        "name": name,
        "deployment_type": "staging",
        "target_catalog": "analytics",
        "target_schema": "mart",
    });
    if let Some(v) = version {
        body["dbt_version"] = json!(v);
    }
    fx.send_json(
        "POST",
        &format!("/projects/{project}/environments"),
        Some(admin),
        true,
        &body.to_string(),
    )
    .await
}

#[tokio::test]
async fn dbt_version_choices_follow_the_supported_set() {
    let (fx, admin) = fixture(vec!["1.10", "1.11"]).await;
    let (s, p) = create_project(&fx, &admin, "Shop", "1.11").await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["dbt_version"], "1.11");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    for (i, bad) in ["1.12", "1.9", "1.13", "1.10.2", " 1.10"]
        .into_iter()
        .enumerate()
    {
        let (s, r) = create_project(&fx, &admin, &format!("Bad{i}"), bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}: {r}");
        let err = r["error"].as_str().unwrap();
        assert!(
            err.contains("dbt_version must be one of: 1.10, 1.11"),
            "{err}"
        );
    }
    let (s, e) = create_env(&fx, &admin, project, "stg", Some("1.11")).await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    assert_eq!(e["dbt_version"], "1.11");
    let (s, r) = create_env(&fx, &admin, project, "other", Some("1.12")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{project}/environments/{env}"),
            Some(&admin),
            true,
            &json!({"dbt_version": "1.12"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    let fx = fx.with_supported_dbt_versions(vec!["1.10"]);
    let (s, r) = create_project(&fx, &admin, "Shop2", "1.11").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    assert!(r["error"]
        .as_str()
        .unwrap()
        .contains("dbt_version must be one of: 1.10"));
}
