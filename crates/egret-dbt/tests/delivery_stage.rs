//! Where a merged pull request's change is running, as the API says it (A10 T5.5).

mod common;

use axum::http::StatusCode;
use common::delivery::Rig;
use common::User;
use serde_json::{json, Value};

async fn detail_as(rig: &Rig, who: &User, n: i32) -> (StatusCode, Value) {
    rig.fx
        .send(
            "GET",
            &format!("/projects/{}/change-requests/{n}", rig.project.pid),
            Some(who),
        )
        .await
}

async fn detail(rig: &Rig, n: i32) -> Value {
    let (s, b) = detail_as(rig, &rig.admin, n).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

#[tokio::test]
async fn detail_has_every_field() {
    let rig = Rig::new().await;
    let n = rig.open("a");
    let (s, b) = rig.deliver("opened", n, false).await;
    assert!(s.is_success(), "{s} {b}");
    let body = detail(&rig, n).await;
    let body = body.as_object().expect("an object");
    assert_eq!(body.get("delivery"), Some(&json!(null)));
    assert_eq!(body.get("reverted_by"), Some(&json!(null)));
}
