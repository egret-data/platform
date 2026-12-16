//! G7c: dbt version choices follow the runtime supported set (the configured images), and job
//! run plans use the environment's version, falling back to the project's when it is empty.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

/// A fake executor that records the `dbt_version` of every run it starts; every step succeeds.
#[derive(Default)]
struct Rec {
    starts: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl JobExecutor for Rec {
    async fn start(&self, run: &RunPlanRow, git_ref: &str) -> Result<Started, String> {
        self.starts.lock().unwrap().push(run.dbt_version.clone());
        Ok(Started {
            pod_ref: format!("pod-{}", run.id),
            git_sha: git_ref.to_string(),
        })
    }
    async fn run_step(
        &self,
        _: &str,
        _: usize,
        _: &str,
        _: &Value,
        _: Duration,
        _: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        StepEnd::Success
    }
    async fn artifact(&self, _: &str, _: &str) -> Option<Vec<u8>> {
        None
    }
    async fn put_state(&self, _: &str, _: &[u8]) -> Result<String, String> {
        Ok("/state".into())
    }
    async fn abandon(&self, _: &RunPlanRow) {}
    async fn cancel(&self, _: &str) {}
    async fn stop(&self, _: &str) {}
    async fn pods(&self) -> Vec<String> {
        vec![]
    }
}

async fn fixture(supported: Vec<&'static str>) -> (Fixture, User, Arc<Rec>) {
    let exec = Arc::new(Rec::default());
    let fx = Fixture::with_executor(exec.clone()).await;
    let fx = fx.with_supported_dbt_versions(supported);
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    (fx, admin, exec)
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

async fn create_job(
    fx: &Fixture,
    admin: &User,
    project: Uuid,
    env: Uuid,
    name: &str,
) -> (StatusCode, Value) {
    let body = json!({"name": name, "environment_id": env, "steps": ["build"]});
    fx.send_json(
        "POST",
        &format!("/projects/{project}/jobs"),
        Some(admin),
        true,
        &body.to_string(),
    )
    .await
}

async fn wait_starts(exec: &Rec, n: usize) -> Vec<String> {
    for _ in 0..200 {
        let started = exec.starts.lock().unwrap().clone();
        if started.len() >= n {
            return started;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "executor never saw {n} starts: {:?}",
        *exec.starts.lock().unwrap()
    );
}

#[tokio::test]
async fn dbt_version_choices_follow_the_supported_set() {
    let (fx, admin, _) = fixture(vec!["1.10", "1.11"]).await;
    // 1.11 is accepted because its image is configured.
    let (s, p) = create_project(&fx, &admin, "Shop", "1.11").await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["dbt_version"], "1.11");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    // 1.12 is known but no image is configured for it; malformed versions are refused too.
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
    // The same rule on environment create and update.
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

    // A blank/unset image drops the minor from the supported set (`image_1_11 = ""` or `"  "`).
    let fx = fx.with_supported_dbt_versions(vec!["1.10"]);
    let (s, r) = create_project(&fx, &admin, "Shop2", "1.11").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    assert!(r["error"]
        .as_str()
        .unwrap()
        .contains("dbt_version must be one of: 1.10"));
}

#[tokio::test]
async fn a_job_uses_the_environments_dbt_version_and_falls_back_to_the_projects() {
    let (fx, admin, exec) = fixture(vec!["1.10", "1.11", "1.12"]).await;
    let (s, p) = create_project(&fx, &admin, "Shop", "1.12").await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();

    // An explicit environment version (1.11) wins over the project's 1.12.
    let (s, e1) = create_env(&fx, &admin, project, "stg", Some("1.11")).await;
    assert_eq!(s, StatusCode::CREATED, "{e1}");
    let e1: Uuid = e1["id"].as_str().unwrap().parse().unwrap();
    let (s, j1) = create_job(&fx, &admin, project, e1, "j1").await;
    assert_eq!(s, StatusCode::CREATED, "{j1}");
    let j1: Uuid = j1["id"].as_str().unwrap().parse().unwrap();
    let (s, r) = fx
        .send(
            "POST",
            &format!("/projects/{project}/jobs/{j1}/run"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    assert_eq!(wait_starts(&exec, 1).await, vec!["1.11".to_string()]);

    // An empty environment version falls back to the project's (1.12).
    let (s, e2) = create_env(&fx, &admin, project, "empty", None).await;
    assert_eq!(s, StatusCode::CREATED, "{e2}");
    let e2: Uuid = e2["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE dbt.environments SET dbt_version = '' WHERE id = $1")
        .bind(e2)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let (s, j2) = create_job(&fx, &admin, project, e2, "j2").await;
    assert_eq!(s, StatusCode::CREATED, "{j2}");
    let j2: Uuid = j2["id"].as_str().unwrap().parse().unwrap();
    let (s, r) = fx
        .send(
            "POST",
            &format!("/projects/{project}/jobs/{j2}/run"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    assert_eq!(
        wait_starts(&exec, 2).await,
        vec!["1.11".to_string(), "1.12".to_string()]
    );
}

#[tokio::test]
async fn a_job_start_is_refused_when_its_dbt_version_has_no_image() {
    let (fx, admin, exec) = fixture(vec!["1.10", "1.12"]).await;
    let (s, p) = create_project(&fx, &admin, "Shop", "1.12").await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let (s, e) = create_env(&fx, &admin, project, "stg", Some("1.12")).await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, j) = create_job(&fx, &admin, project, env, "j").await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let job: Uuid = j["id"].as_str().unwrap().parse().unwrap();

    // The operator removed `image_1_12`.
    let fx = fx.with_supported_dbt_versions(vec!["1.10"]);
    let (s, r) = fx
        .send(
            "POST",
            &format!("/projects/{project}/jobs/{job}/run"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "dbt_version_unavailable");
    let err = r["error"].as_str().unwrap();
    assert!(
        err.contains("1.12") && err.contains("dbt.pod.image_1_12"),
        "the message names the version and the config key: {err}"
    );
    assert!(
        exec.starts.lock().unwrap().is_empty(),
        "no job pod was started"
    );
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE job_id = $1")
        .bind(job)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(runs, 0, "no run row was created");
}
