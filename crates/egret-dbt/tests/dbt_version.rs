//! G7c: dbt version choices follow the runtime supported set (the configured images), and job
//! run plans use the environment's version, falling back to the project's when it is empty.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_dbt::{JobExecutor, LogLine, ProcessJobExecutor, RunPlanRow, Started, StepEnd};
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

#[tokio::test]
async fn a_job_start_uses_the_job_executor_set_not_the_session_set() {
    // The Kubernetes session launcher offers 1.12 to sessions, but the dev process job
    // executor runs only 1.10; a job start on 1.12 is refused before a run row exists.
    let (fx, admin, exec) = fixture(vec!["1.10", "1.11", "1.12"]).await;
    let fx = fx.with_job_supported_dbt_versions(vec!["1.10"]);
    let (s, p) = create_project(&fx, &admin, "Shop", "1.12").await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let (s, e) = create_env(&fx, &admin, project, "stg", Some("1.12")).await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, j) = create_job(&fx, &admin, project, env, "j").await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let job: Uuid = j["id"].as_str().unwrap().parse().unwrap();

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
    assert!(err.contains("1.12"), "{err}");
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

    // A job in an environment on 1.10 still starts on the same server.
    let (s, e10) = create_env(&fx, &admin, project, "old", Some("1.10")).await;
    assert_eq!(s, StatusCode::CREATED, "{e10}");
    let env10: Uuid = e10["id"].as_str().unwrap().parse().unwrap();
    let (s, j10) = create_job(&fx, &admin, project, env10, "j10").await;
    assert_eq!(s, StatusCode::CREATED, "{j10}");
    let job10: Uuid = j10["id"].as_str().unwrap().parse().unwrap();
    let (s, r) = fx
        .send(
            "POST",
            &format!("/projects/{project}/jobs/{job10}/run"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    assert_eq!(wait_starts(&exec, 1).await, vec!["1.10".to_string()]);
}

const DAILY: &str =
    "name: daily\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:daily\n";

/// L2: a pipeline run creates its row and fails at `executor.start` when the run's dbt version
/// has no image: the run ends in error with `dbt_version_unavailable` recorded and no pod (or
/// process) is created. Here the server's process executor gets a 1.12 run (project 1.10,
/// environment 1.12).
#[tokio::test]
async fn a_pipeline_run_without_an_image_for_its_version_ends_in_error_with_no_pod() {
    let root = std::env::temp_dir().join(format!("egret-dbt-ver-pipe-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let marker = root.join("spawned");
    let script = root.join("fake-dbt");
    std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let exec = Arc::new(ProcessJobExecutor::new(
        root.join("pods"),
        script.to_str().unwrap(),
    ));
    let fx = Fixture::with_executor(exec).await;
    let fx = fx
        .with_supported_dbt_versions(vec!["1.10", "1.12"])
        .with_job_supported_dbt_versions(vec!["1.10"]);
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({
                "name": "Shop",
                "repo_url": "https://git.example.test:1/acme/shop.git",
                "engine_database_id": eng,
                "dev_catalog": "dbt_dev",
                "dbt_version": "1.10",
            })
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let sha = "a".repeat(40);
    set_pipelines(&sha, &[("daily.yml", DAILY)]);
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/releases"),
            Some(&admin),
            true,
            &json!({"sha": sha}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let (s, e) = create_env(&fx, &admin, project, "stg", Some("1.12")).await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(release)
        .bind(env)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/environments/{env}/pipelines/daily/runs"),
            Some(&admin),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let run: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let mut status = String::new();
    let mut error: Option<String> = None;
    for _ in 0..200 {
        let (st, err): (String, Option<String>) =
            sqlx::query_as("SELECT status, error FROM dbt.job_runs WHERE id = $1")
                .bind(run)
                .fetch_one(&fx.db.pool)
                .await
                .unwrap();
        status = st;
        error = err;
        if matches!(
            status.as_str(),
            "error" | "success" | "timed_out" | "cancelled"
        ) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(status, "error", "error: {error:?}");
    let err = error.expect("the run recorded the error");
    assert!(err.contains("dbt_version_unavailable"), "{err}");
    assert!(
        err.contains("1.12") && err.contains("dbt.job_executor"),
        "{err}"
    );
    assert!(!root.join("pods").exists(), "no pod directory was created");
    assert!(!marker.exists(), "nothing was spawned");
    let _ = std::fs::remove_dir_all(&root);
}
