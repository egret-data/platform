//! Write-audit-publish refuses job runs and pipeline steps that build models, at creation,
//! when a job is switched on, at the claim, and before an engine step runs.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_dbt::{Bound, JobExecutor, LogLine, RunPlanRow, RunRepo, Started, StepEnd, Trigger};
use egret_dbt_api::ports::DbtJobPort;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

const BUILD_YML: &str = "name: build\nsteps:\n  - id: a\n    type: dbt.build\n";
const TEST_YML: &str = "name: testonly\nsteps:\n  - id: a\n    type: dbt.test\n";

#[derive(Default)]
struct Exec {
    started: Mutex<Vec<Uuid>>,
    commands: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl JobExecutor for Exec {
    async fn start(&self, run: &RunPlanRow, _git_ref: &str) -> Result<Started, String> {
        self.started.lock().unwrap().push(run.id);
        Ok(Started {
            pod_ref: format!("pod-{}", run.id),
            git_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        })
    }
    async fn run_step(
        &self,
        _pod: &str,
        _i: usize,
        command: &str,
        _engine: &Value,
        _timeout: Duration,
        _logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.commands.lock().unwrap().push(command.to_string());
        StepEnd::Success
    }
    async fn artifact(&self, _pod: &str, _name: &str) -> Option<Vec<u8>> {
        None
    }
    async fn abandon(&self, _run: &RunPlanRow) {}
    async fn cancel(&self, _pod: &str) {}
    async fn stop(&self, _pod: &str) {}
    async fn pods(&self) -> Vec<String> {
        Vec::new()
    }
}

struct Ctx {
    fx: Fixture,
    admin: User,
    exec: Arc<Exec>,
    project: Uuid,
    env: Uuid,
}

async fn setup() -> Ctx {
    let exec = Arc::new(Exec::default());
    let fx = Fixture::with_executor(exec.clone()).await;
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
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config) VALUES ('analytics', 'iceberg', '{}'::jsonb) \
         ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    )
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
         SELECT d.engine_id, $2 FROM dbt.projects p JOIN query.databases d \
           ON d.id = p.engine_database_id WHERE p.id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(project)
    .bind(cat)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let (s, e) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/environments"),
            Some(&admin),
            true,
            &json!({"name": "staging", "deployment_type": "staging",
                    "target_catalog": "analytics", "target_schema": "mart"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    Ctx {
        fx,
        admin,
        exec,
        project,
        env,
    }
}

impl Ctx {
    async fn call(&self, m: &str, rest: &str, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                m,
                &format!("/projects/{}{rest}", self.project),
                Some(&self.admin),
                true,
                &body.to_string(),
            )
            .await
    }

    async fn enable_wap(&self) -> (StatusCode, Value) {
        self.call(
            "PUT",
            &format!("/environments/{}/wap", self.env),
            json!({"enabled": true}),
        )
        .await
    }

    async fn job(&self, name: &str, steps: Value, enabled: bool) -> (StatusCode, Value) {
        self.call(
            "POST",
            "/jobs",
            json!({"name": name, "environment_id": self.env, "steps": steps, "enabled": enabled}),
        )
        .await
    }

    async fn run_job(&self, job: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", &format!("/jobs/{job}/run"), body).await
    }

    async fn runs(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE project_id = $1")
            .bind(self.project)
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }

    async fn run_status(&self, run: &str) -> (String, Option<String>) {
        sqlx::query_as("SELECT status, error FROM dbt.job_runs WHERE id = $1")
            .bind(run.parse::<Uuid>().unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }

    async fn wait_final(&self, run: &str) {
        // Generous: the run is in-process, but a loaded machine may need time to schedule it.
        for _ in 0..1200 {
            let (s, _) = self.run_status(run).await;
            if !matches!(s.as_str(), "queued" | "running" | "waiting") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("run {run} did not finish");
    }

    async fn pinned_release(&self) {
        let sha = "c".repeat(40);
        set_pipelines(
            &sha,
            &[("build.yml", BUILD_YML), ("testonly.yml", TEST_YML)],
        );
        let (s, r) = self.call("POST", "/releases", json!({"sha": sha})).await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let rel: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
            .bind(rel)
            .bind(self.env)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
    }

    async fn run_pipeline(&self, name: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/environments/{}/pipelines/{name}/runs", self.env),
            json!({}),
        )
        .await
    }
}

#[tokio::test]
async fn a_job_that_builds_models_is_refused_at_creation_and_when_switched_on() {
    let c = setup().await;
    let (s, _) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = c.job("nightly", json!(["build"]), true).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_build_refused", "{b}");
    assert!(
        b["error"]
            .as_str()
            .unwrap()
            .contains("Run the current release again"),
        "{b}"
    );
    // A job that builds nothing stays allowed.
    let (s, ok) = c
        .job("checks", json!(["test", "source freshness"]), true)
        .await;
    assert_eq!(s, StatusCode::CREATED, "{ok}");
    // An existing disabled job stays; switching it on is refused.
    let (s, off) = c.job("paused", json!(["run"]), false).await;
    assert_eq!(s, StatusCode::CREATED, "{off}");
    let off_id = off["id"].as_str().unwrap();
    let (s, b) = c
        .call(
            "PATCH",
            &format!("/jobs/{off_id}"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_build_refused", "{b}");
    // Overriding the steps of an allowed job to build models is refused at creation too.
    let ok_id = ok["id"].as_str().unwrap();
    let (s, b) = c
        .run_job(ok_id, json!({"steps": ["build --select x"]}))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_build_refused", "{b}");
    assert_eq!(c.runs().await, 0, "nothing was queued");
}

#[tokio::test]
async fn turning_wap_on_lists_the_jobs_it_will_stop_and_keeps_them() {
    let c = setup().await;
    let (s, _) = c.job("nightly", json!(["build"]), true).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, checks) = c.job("checks", json!(["test"]), true).await;
    assert_eq!(s, StatusCode::CREATED, "{checks}");
    let (s, e) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK, "{e}");
    let stopped = e["wap_stopped_jobs"].as_array().unwrap();
    assert_eq!(stopped.len(), 1, "{e}");
    assert_eq!(stopped[0]["name"], "nightly");
    // The jobs still exist.
    let (s, jobs) = c.call("GET", "/jobs", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{jobs}");
    assert_eq!(jobs.as_array().unwrap().len(), 2);
    // The model-building job is refused, the test-only job runs.
    let nightly = stopped[0]["id"].as_str().unwrap();
    let (s, b) = c.run_job(nightly, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_build_refused", "{b}");
    let checks_id = checks["id"].as_str().unwrap();
    let (s, r) = c.run_job(checks_id, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    c.wait_final(r["id"].as_str().unwrap()).await;
    assert_eq!(c.run_status(r["id"].as_str().unwrap()).await.0, "success");
    assert_eq!(*c.exec.commands.lock().unwrap(), vec!["test".to_string()]);
}

#[tokio::test]
async fn a_job_run_queued_before_wap_is_turned_on_ends_at_the_claim_without_a_pod() {
    let c = setup().await;
    let (s, j) = c.job("nightly", json!(["build"]), true).await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let job: Uuid = j["id"].as_str().unwrap().parse().unwrap();
    let repo = RunRepo::new(c.fx.db.clone());
    let created = repo
        .create(
            c.fx.ws.0,
            c.project,
            job,
            Trigger::User(c.admin.id),
            None,
            None,
        )
        .await
        .unwrap();
    let run = match created {
        egret_dbt::Created::Run(id) => id,
        _ => panic!("expected a queued run"),
    };
    let (s, e) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert!(
        !repo.claim(run, "test-owner", 4).await.unwrap(),
        "the claim refused it"
    );
    let (status, error) = c.run_status(&run.to_string()).await;
    assert_eq!(status, "error");
    let error = error.unwrap_or_default();
    assert!(error.starts_with("wap_build_refused: "), "{error}");
    assert!(error.contains("Run the current release again"), "{error}");
    assert!(c.exec.started.lock().unwrap().is_empty(), "no pod was made");
}

#[tokio::test]
async fn a_pipeline_step_that_builds_models_is_refused_and_a_test_step_stays_allowed() {
    let c = setup().await;
    c.pinned_release().await;
    let (s, _) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = c.run_pipeline("build").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_build_refused", "{b}");
    assert!(
        b["error"]
            .as_str()
            .unwrap()
            .contains("Run the current release again"),
        "{b}"
    );
    assert_eq!(c.runs().await, 0, "a refused run leaves nothing behind");
    let (s, r) = c.run_pipeline("testonly").await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    c.wait_final(r["id"].as_str().unwrap()).await;
    assert_eq!(c.run_status(r["id"].as_str().unwrap()).await.0, "success");
    assert_eq!(*c.exec.commands.lock().unwrap(), vec!["test".to_string()]);
}

#[tokio::test]
async fn a_rerun_of_a_build_pipeline_is_refused_once_wap_is_on() {
    let c = setup().await;
    c.pinned_release().await;
    let (s, r) = c.run_pipeline("build").await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let run = r["id"].as_str().unwrap().to_string();
    c.wait_final(&run).await;
    assert_eq!(c.run_status(&run).await.0, "success");
    let (s, _) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = c
        .call(
            "POST",
            &format!("/runs/{run}/rerun"),
            json!({"from": "start"}),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_build_refused", "{b}");
    assert_eq!(c.runs().await, 1);
}

#[tokio::test]
async fn a_pipeline_build_run_queued_before_wap_ends_at_the_claim_and_engine_bind() {
    let c = setup().await;
    c.pinned_release().await;
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(c.fx.db.clone());
    let plan = egret_dbt::pipeline_run::Plan {
        partition: None,
        full_refresh: false,
        vars: None,
        steps: vec![egret_dbt::pipeline_run::PlannedStep {
            step_id: "a".into(),
            step_type: "dbt.build".into(),
            label: None,
            command: "build".into(),
            params: None,
            continue_on_failure: false,
        }],
    };
    let created = repo
        .create_on(
            false,
            c.project,
            c.env,
            "build",
            egret_dbt_api::DbtPipelineOverlap::Queue,
            &plan,
            egret_dbt::pipeline_run::RunBy::User(c.admin.id),
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let (s, _) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK);
    let runs = RunRepo::new(c.fx.db.clone());
    assert!(!runs.claim(created, "test-owner", 4).await.unwrap());
    let (status, error) = c.run_status(&created.to_string()).await;
    assert_eq!(status, "error");
    assert!(
        error.unwrap_or_default().starts_with("wap_build_refused: "),
        "queued pipeline run"
    );
    // An engine-bound run made before WAP is turned on is refused at the bind as well.
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{}/wap", c.env),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let engine_run = repo
        .create_on(
            true,
            c.project,
            c.env,
            "build",
            egret_dbt_api::DbtPipelineOverlap::Queue,
            &plan,
            egret_dbt::pipeline_run::RunBy::User(c.admin.id),
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let (s, _) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK);
    let bound = runs
        .engine_bind(c.fx.ws.0, c.env, "build", engine_run, Uuid::new_v4())
        .await
        .unwrap();
    assert_eq!(bound, Bound::Ended);
    let (status, error) = c.run_status(&engine_run.to_string()).await;
    assert_eq!(status, "error");
    assert!(
        error.unwrap_or_default().starts_with("wap_build_refused: "),
        "engine run at bind"
    );
}

#[tokio::test]
async fn wap_is_not_turned_on_while_a_build_is_running() {
    let c = setup().await;
    let (s, j) = c.job("nightly", json!(["build"]), true).await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let job: Uuid = j["id"].as_str().unwrap().parse().unwrap();
    let repo = RunRepo::new(c.fx.db.clone());
    let created = repo
        .create(
            c.fx.ws.0,
            c.project,
            job,
            Trigger::User(c.admin.id),
            None,
            None,
        )
        .await
        .unwrap();
    let egret_dbt::Created::Run(run) = created else {
        panic!("expected a queued run");
    };
    assert!(repo.claim(run, "test-owner", 4).await.unwrap());
    let (s, e) = c.enable_wap().await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "wap_build_running", "{e}");
    repo.finish(run, egret_dbt_api::DbtRunStatus::Success, None)
        .await
        .unwrap();
    let (s, e) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK, "{e}");
}

#[tokio::test]
async fn a_scheduled_job_in_a_wap_environment_fails_with_the_sentence_not_success() {
    let c = setup().await;
    c.pinned_release().await;
    let (s, j) = c.job("nightly_wap", json!(["build"]), true).await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let job: Uuid = j["id"].as_str().unwrap().parse().unwrap();
    let (s, _) = c
        .call(
            "PATCH",
            &format!("/jobs/{job}"),
            json!({"notifications": {"on_failure":
                   [{"kind": "email", "target": "wap-nightly@example.test"}]}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = c.enable_wap().await;
    assert_eq!(s, StatusCode::OK);
    let flow: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, managed_by) \
         VALUES ($1, 'egret.dbt', $2, 'x', '{}', 'dbt') RETURNING id",
    )
    .bind(c.fx.ws.0)
    .bind(format!("job-{job}"))
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    let execution: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.executions (workspace_id, flow_id, namespace, flow_key, source, state, history) \
         VALUES ($1, $2, 'egret.dbt', $3, 'x', 'CREATED', '[]') RETURNING id",
    )
    .bind(c.fx.ws.0)
    .bind(flow)
    .bind(format!("job-{job}"))
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    let port = egret_dbt::ScheduledJobs::new(c.fx.state.jobs.clone());
    let started = port
        .start_scheduled(c.fx.ws.0, job, execution)
        .await
        .unwrap();
    let egret_dbt_api::ports::ScheduledStart::Queued(run) = started else {
        panic!("the fire is recorded as a run: {started:?}");
    };
    c.fx.state.jobs.tick().await.unwrap();
    let (status, error) = c.run_status(&run.to_string()).await;
    assert_eq!(status, "error", "never a success");
    let error = error.unwrap_or_default();
    assert!(error.starts_with("wap_build_refused: "), "{error}");
    assert!(error.contains("Run the current release again"), "{error}");
    assert!(c.exec.started.lock().unwrap().is_empty(), "no pod was made");
    let told = common::MAIL
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m.1 == "wap-nightly@example.test" && m.2 == "error")
        .count();
    assert_eq!(told, 1, "the job's failure targets are told once");
}
