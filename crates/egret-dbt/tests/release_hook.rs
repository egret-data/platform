//! Making a release runs the release hook off the request; a hook that fails (or panics) never
//! changes the answer or the stored release.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture};
use egret_dbt::ReleaseHook;
use serde_json::json;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

struct Recorder {
    seen: Mutex<Vec<(Uuid, Uuid)>>,
    panic: bool,
}

#[async_trait::async_trait]
impl ReleaseHook for Recorder {
    async fn release_created(&self, project: Uuid, release: Uuid) {
        self.seen.lock().unwrap().push((project, release));
        if self.panic {
            panic!("the hook broke");
        }
    }
}

async fn make(panic: bool) -> (Uuid, serde_json::Value, Arc<Recorder>, Fixture) {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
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
    let pid: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let rec = Arc::new(Recorder {
        seen: Default::default(),
        panic,
    });
    assert!(fx.state.release_hook.set(rec.clone()).is_ok());
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/releases"),
            Some(&admin),
            true,
            &json!({"sha": "a".repeat(40)}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    (pid, r, rec, fx)
}

async fn until_seen(rec: &Recorder) {
    for _ in 0..100 {
        if !rec.seen.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the hook never ran");
}

#[tokio::test]
async fn the_hook_gets_the_project_and_the_new_release() {
    let (pid, r, rec, _fx) = make(false).await;
    until_seen(&rec).await;
    let rel: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(*rec.seen.lock().unwrap(), vec![(pid, rel)]);
}

#[tokio::test]
async fn a_hook_that_panics_leaves_the_release_made() {
    let (pid, r, rec, fx) = make(true).await;
    until_seen(&rec).await;
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.releases WHERE project_id = $1 AND id = $2")
            .bind(pid)
            .bind(r["id"].as_str().unwrap().parse::<Uuid>().unwrap())
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 1);
}
