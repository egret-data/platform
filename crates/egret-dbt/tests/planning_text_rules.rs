//! A NUL byte in a description is refused as `invalid_input`, not handed to Postgres (22021).

mod common;

use common::{Fixture, User};
use serde_json::{json, Value};

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

async fn create(fx: &Fixture, who: &User, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json("POST", "/plan/issues", Some(who), true, &body.to_string())
        .await
}

async fn patch(fx: &Fixture, who: &User, n: i32, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json(
        "PATCH",
        &format!("/plan/issues/{n}"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

#[tokio::test]
async fn nul_in_a_description_is_refused() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (status, body) = create(
        &fx,
        &writer,
        json!({"title": "NUL create", "description": "before\0after"}),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "invalid_input");
    let (status, body) = fx.send("GET", "/plan/issues/1", Some(&writer), true).await;
    assert_eq!(status, 404, "nothing was written: {body}");

    let (status, body) = create(&fx, &writer, json!({"title": "Plain"})).await;
    assert_eq!(status, 201, "{body}");
    let (status, body) = patch(
        &fx,
        &writer,
        1,
        json!({"description": "before\0after", "text_version": 1}),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "invalid_input");
    let (status, now) = fx.send("GET", "/plan/issues/1", Some(&writer), true).await;
    assert_eq!(status, 200, "{now}");
    assert_eq!(now["description"], "", "the description is unchanged");
    assert_eq!(now["text_version"], 1);
}
