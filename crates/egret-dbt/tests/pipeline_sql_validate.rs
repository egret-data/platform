//! R1.5 PR 3: what `validate` says about a `sql.query` step depends on who asks.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture};
use serde_json::{json, Value};
use uuid::Uuid;

async fn project(fx: &Fixture) -> (Uuid, String) {
    let admin = fx.member("ws_admin").await;
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let name: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(eng)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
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
    (p["id"].as_str().unwrap().parse().unwrap(), name)
}

fn yaml(connection: &str) -> String {
    format!(
        "name: nightly\nsteps:\n  - id: q\n    type: sql.query\n    \
         params: {{connection: {connection}, catalog: hive, sql: \"select 1\", timeout_s: 60}}\n"
    )
}

async fn validate(fx: &Fixture, pid: Uuid, who: &common::User, connection: &str) -> Value {
    let (s, b) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/pipelines/validate"),
            Some(who),
            true,
            &json!({ "yaml": yaml(connection) }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

fn codes(b: &Value) -> Vec<String> {
    b["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_validator_without_query_run_gets_connection_not_permitted() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let (pid, conn) = project(&fx).await;

    let without = fx.member("dbt_dev_noquery").await;
    let b = validate(&fx, pid, &without, &conn).await;
    assert_eq!(b["valid"], false, "{b}");
    assert_eq!(codes(&b), ["connection_not_permitted"], "{b}");
    assert_eq!(b["errors"][0]["path"], "steps[0].params.connection");

    let with = fx.member("dbt_dev_query").await;
    let b = validate(&fx, pid, &with, &conn).await;
    assert_eq!(b["valid"], true, "{b}");
    assert!(codes(&b).is_empty());

    // The same person without `query:run` learns nothing about a name that is not there: it is
    // `connection_unknown`, never "not permitted" (which would say the connection exists).
    let b = validate(&fx, pid, &without, "no_such_connection").await;
    assert_eq!(codes(&b), ["connection_unknown"], "{b}");
}
