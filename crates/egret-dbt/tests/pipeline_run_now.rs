//! P4.4 Run now: a pipeline of the release an environment pins becomes a queued run the job
//! runner executes, or is refused with the contract's code.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

/// A pod that is a counter: a command containing `slow` waits for its deadline.
#[derive(Default)]
struct Exec {
    commands: Mutex<Vec<String>>,
    /// Once set, a command containing `boom` no longer fails.
    heal: AtomicBool,
}

#[async_trait::async_trait]
impl JobExecutor for Exec {
    async fn start(&self, run: &RunPlanRow, _git_ref: &str) -> Result<Started, String> {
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
        timeout: Duration,
        _logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.commands.lock().unwrap().push(command.to_string());
        if command.contains("boom") && !self.heal.load(Ordering::SeqCst) {
            return StepEnd::Failed("boom".into());
        }
        if command.contains("slow") {
            tokio::time::sleep(timeout.min(Duration::from_secs(30))).await;
            return StepEnd::TimedOut;
        }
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

const DAILY: &str = "name: daily\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:daily\n  - id: b\n    type: dbt.test\n    after: [a]\n";
const SLOW_SKIP: &str = "name: slow\non_overlap: skip\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:slow\n";
const SLOW_QUEUE: &str = "name: slowq\non_overlap: queue\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:slow\n";
const PART: &str = "name: part\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:slow\n";
const WITH_VARS: &str = "name: withvars\ninputs:\n  - name: region\n    type: string\n  - name: days\n    type: int\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const FLAKY: &str = "name: flaky\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:ok\n  - id: b\n    type: dbt.build\n    after: [a]\n    params:\n      select: tag:boom\n  - id: c\n    type: dbt.test\n    after: [b]\n";
const RUNOP: &str = "name: runop\ninputs:\n  - name: t\n    type: string\n    default: a1\nsteps:\n  - id: m\n    type: dbt.run_operation\n    params:\n      macro: iceberg_maintenance\n      args:\n        retention_days: 7\n        table: \"{{ params.t }}\"\n";
const NOTIFY: &str = "name: ping\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: ops\n";
const PING_SLACK: &str = "name: pingslack\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: \"#ops\"\n";

struct W {
    fx: Fixture,
    admin: User,
    exec: Arc<Exec>,
    project: Uuid,
    release: Uuid,
    staging: Uuid,
    production: Uuid,
}

async fn world() -> W {
    let exec = Arc::new(Exec::default());
    let fx = Fixture::with_executor(exec.clone()).await;
    world_on(fx, exec).await
}

/// The same world on a server with no job executor (`dbt.job_executor = none`); `exec` is
/// never called.
async fn world_without_executor() -> W {
    world_on(Fixture::new().await, Arc::new(Exec::default())).await
}

async fn world_on(fx: Fixture, exec: Arc<Exec>) -> W {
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
    let sha = "c".repeat(40);
    set_pipelines(
        &sha,
        &[
            ("daily.yml", DAILY),
            ("slow.yml", SLOW_SKIP),
            ("slowq.yml", SLOW_QUEUE),
            ("part.yml", PART),
            ("ping.yml", NOTIFY),
            ("pingslack.yml", PING_SLACK),
            ("flaky.yml", FLAKY),
            ("withvars.yml", WITH_VARS),
            ("runop.yml", RUNOP),
        ],
    );
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/releases"),
            Some(&admin),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let mut w = W {
        fx,
        admin,
        exec,
        project,
        release,
        staging: Uuid::nil(),
        production: Uuid::nil(),
    };
    w.staging = w.env("staging", "staging", true).await;
    w.production = w.env("prod", "production", true).await;
    w
}

impl W {
    async fn env(&self, name: &str, kind: &str, pin: bool) -> Uuid {
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.project),
                Some(&self.admin),
                true,
                &json!({"name": name, "deployment_type": kind,
                        "target_catalog": "analytics", "target_schema": name})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        if pin {
            sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
                .bind(self.release)
                .bind(id)
                .execute(&self.fx.db.pool)
                .await
                .unwrap();
        }
        id
    }

    async fn run(&self, who: &User, env: Uuid, name: &str, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!(
                    "/projects/{}/environments/{env}/pipelines/{name}/runs",
                    self.project
                ),
                Some(who),
                true,
                &body.to_string(),
            )
            .await
    }

    async fn status_of(&self, run: &str) -> String {
        sqlx::query_scalar("SELECT status FROM dbt.job_runs WHERE id = $1")
            .bind(run.parse::<Uuid>().unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
}

/// A release stamped before the channel validation: its stored errors are empty, while the
/// pipeline still names an unknown notify channel. The plan must refuse it as kind_not_supported.
async fn clear_release_errors(w: &W, name: &str) {
    sqlx::query(
        "UPDATE dbt.release_pipelines SET errors = '[]'::jsonb WHERE release_id = $1 AND name = $2",
    )
    .bind(w.release)
    .bind(name)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
}

async fn until(w: &W, run: &str, want: &str) {
    for _ in 0..100 {
        if w.status_of(run).await == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run {run} never reached {want}: {}", w.status_of(run).await);
}

#[tokio::test]
async fn run_now_queues_a_pipeline_run_the_runner_executes_step_by_step() {
    let w = world().await;
    let (s, b) = w.run(&w.admin, w.staging, "daily", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["kind"], "pipeline");
    assert_eq!(b["pipeline"], "daily");
    assert!(b["job_id"].is_null());
    assert_eq!(b["release_id"], w.release.to_string());
    assert_eq!(b["env"]["id"], w.staging.to_string());
    let id = b["id"].as_str().unwrap();
    until(&w, id, "success").await;
    let commands = w.exec.commands.lock().unwrap().clone();
    assert_eq!(commands, ["build --select tag:daily", "test"]);
    let (steps,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM dbt.job_run_steps WHERE run_id = $1 AND step_id IS NOT NULL \
         AND step_type LIKE 'dbt.%'",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(steps, 2);
}

#[tokio::test]
async fn run_now_says_why_it_will_not_run() {
    let w = world().await;
    let code = |b: &Value| b["code"].as_str().unwrap_or_default().to_string();
    let (s, b) = w.run(&w.admin, w.staging, "nope", json!({})).await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::NOT_FOUND, "pipeline_not_found"),
        "{b}"
    );

    let unpinned = w.env("empty", "staging", false).await;
    let (s, b) = w.run(&w.admin, unpinned, "daily", json!({})).await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::CONFLICT, "pipeline_not_deployed"),
        "{b}"
    );

    let (s, b) = w.run(&w.admin, Uuid::new_v4(), "daily", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");

    for (name, body, want) in [
        ("part", json!({}), "partition_required"),
        (
            "daily",
            json!({"partition": "2026-02-01"}),
            "partition_not_supported",
        ),
        (
            "part",
            json!({"partition": "2025-12-31"}),
            "partition_invalid",
        ),
        (
            "part",
            json!({"partition": "2999-01-01"}),
            "partition_invalid",
        ),
        ("daily", json!({"vars": {"x": 1}}), "invalid_vars"),
    ] {
        let (s, b) = w.run(&w.admin, w.staging, name, body).await;
        assert_eq!(
            (s, code(&b).as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, want),
            "{b}"
        );
    }
    let (s, b) = w
        .run(
            &w.admin,
            w.production,
            "daily",
            json!({"full_refresh": true}),
        )
        .await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "confirmation_required"),
        "{b}"
    );
    // `ping` names an unknown channel: validation refuses it today, so a fresh release marks
    // it invalid. Model a release stamped before that validation: the plan still refuses it.
    clear_release_errors(&w, "ping").await;
    let (s, b) = w.run(&w.admin, w.staging, "ping", json!({})).await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::BAD_REQUEST, "kind_not_supported"),
        "{b}"
    );
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM dbt.job_runs WHERE project_id = $1")
        .bind(w.project)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "a refused request leaves no run behind");
}

#[tokio::test]
async fn a_slack_notify_step_is_accepted_when_a_run_starts() {
    let w = world().await;
    let (s, b) = w.run(&w.admin, w.staging, "pingslack", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["pipeline"], "pingslack");
    until(&w, b["id"].as_str().unwrap(), "success").await;
}

#[tokio::test]
async fn a_confirmed_production_full_refresh_runs_with_the_flag() {
    let w = world().await;
    let (s, b) = w
        .run(
            &w.admin,
            w.production,
            "daily",
            json!({"full_refresh": true, "confirm": "daily"}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["inputs"]["full_refresh"], true);
    until(&w, b["id"].as_str().unwrap(), "success").await;
    let commands = w.exec.commands.lock().unwrap().clone();
    assert_eq!(
        commands,
        ["build --select tag:daily --full-refresh", "test"]
    );
}

#[tokio::test]
async fn overlap_skip_and_a_running_partition_are_told_apart() {
    let w = world().await;
    let (s, first) = w.run(&w.admin, w.staging, "slow", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{first}");
    let (s, b) = w.run(&w.admin, w.staging, "slow", json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "pipeline_overlap_skipped");
    // The same pipeline in another environment is not an overlap.
    let (s, b) = w.run(&w.admin, w.production, "slow", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");

    let key = json!({"partition": "2026-02-01"});
    let (s, b) = w.run(&w.admin, w.staging, "part", key.clone()).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["partition"], "2026-02-01");
    let (s, b) = w.run(&w.admin, w.staging, "part", key).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "partition_running");
    let (s, b) = w
        .run(
            &w.admin,
            w.staging,
            "part",
            json!({"partition": "2026-02-02"}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "another key may run at once: {b}");
    // on_overlap: queue lets a second run wait.
    let (s, _) = w.run(&w.admin, w.staging, "slowq", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _) = w.run(&w.admin, w.staging, "slowq", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn only_those_who_may_manage_and_run_pipelines_can_run_now() {
    let w = world().await;
    let editor = w.fx.member("ws_editor").await;
    let (s, b) = w.run(&editor, w.staging, "daily", json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM dbt.job_runs WHERE project_id = $1")
        .bind(w.project)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn another_workspaces_project_is_not_found() {
    let w = world().await;
    let other = w.fx.member("ws_admin").await;
    let (s, b) =
        w.fx.send_json(
            "POST",
            &format!(
                "/projects/{}/environments/{}/pipelines/daily/runs",
                Uuid::new_v4(),
                w.staging
            ),
            Some(&other),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn vars_and_the_partition_reach_dbt_as_one_json_argument() {
    let w = world().await;
    let region = "eu west';\"$(id)`";
    let (s, b) = w
        .run(
            &w.admin,
            w.staging,
            "withvars",
            json!({"partition": "2026-02-01", "vars": {"region": region, "days": 3}}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["inputs"]["vars"]["region"], region);
    until(&w, b["id"].as_str().unwrap(), "success").await;
    let commands = w.exec.commands.lock().unwrap().clone();
    let words: Vec<&str> = commands[0].split_whitespace().collect();
    assert_eq!(words[..2], ["build", "--vars"], "{commands:?}");
    assert_eq!(words.len(), 3);
    let got: Value = serde_json::from_str(words[2]).unwrap();
    assert_eq!(
        got,
        json!({"region": region, "days": 3, "egret_partition": "2026-02-01"})
    );
    // Wrong type, unknown name and the reserved name are refused and leave no run.
    for bad in [
        json!({"days": "3"}),
        json!({"nope": 1}),
        json!({"egret_partition": "2026-01-01"}),
    ] {
        let (s, b) = w
            .run(
                &w.admin,
                w.staging,
                "withvars",
                json!({"partition": "2026-02-02", "vars": bad}),
            )
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(b["code"], "invalid_vars");
    }
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM dbt.job_runs WHERE project_id = $1 AND pipeline_name = 'withvars'",
    )
    .bind(w.project)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
}

/// G8: a run-operation reaches the pod as `run-operation <macro> --args <one json token>`.
#[tokio::test]
async fn run_operation_args_reach_the_pod_as_one_json_argument_and_a_bad_value_leaves_no_run() {
    let w = world().await;
    allow(&w, w.project, &["iceberg_maintenance"], json!([])).await;
    let _ = w.fx.drain_audit().await;
    let (s, b) = w
        .run(
            &w.admin,
            w.staging,
            "runop",
            json!({"vars": {"t": "orders"}}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    until(&w, b["id"].as_str().unwrap(), "success").await;
    // The audit of the run names the macro and never an argument.
    let run_audit: Vec<String> =
        w.fx.drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                egret_audit::AuditEvent::Mutation { action, detail, .. }
                    if action == "dbt.pipeline.run" =>
                {
                    Some(detail.to_string())
                }
                _ => None,
            })
            .collect();
    assert_eq!(run_audit.len(), 1, "{run_audit:?}");
    assert!(
        run_audit[0].contains("\"macros\":[\"iceberg_maintenance\"]"),
        "{run_audit:?}"
    );
    assert!(
        !run_audit[0].contains("orders") && !run_audit[0].contains("retention_days"),
        "{run_audit:?}"
    );
    let commands = w.exec.commands.lock().unwrap().clone();
    assert_eq!(
        commands,
        ["run-operation iceberg_maintenance --args {\"retention_days\":7,\"table\":\"orders\"}"]
    );
    // A value that is not a plain one is refused at the request and leaves no run.
    for bad in ["a}b", "a\nb", "{{ x", &"x".repeat(1025)] {
        let (s, b) = w
            .run(&w.admin, w.staging, "runop", json!({"vars": {"t": bad}}))
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(b["code"], "param_invalid", "{b}");
        assert!(!b.to_string().contains(&"x".repeat(50)), "{b}");
    }
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM dbt.job_runs WHERE project_id = $1 AND pipeline_name = 'runop'",
    )
    .bind(w.project)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
    assert_eq!(w.exec.commands.lock().unwrap().len(), 1);
}

/// Puts the allowlist of `egret.yml` into the stored policy of a project, as a reload does.
async fn allow(w: &W, project: Uuid, macros: &[&str], errors: Value) {
    let (s, p) = get(w, &w.admin, &format!("/projects/{project}/policy")).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let mut doc = p["effective"].clone();
    doc["run_operations"] = json!(macros);
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, doc, errors) VALUES ($1, $2, $3) \
         ON CONFLICT (project_id) DO UPDATE SET doc = $2, errors = $3, loaded_at = now()",
    )
    .bind(project)
    .bind(doc)
    .bind(errors)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
}

async fn runs_of(w: &W, name: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM dbt.job_runs WHERE project_id = $1 AND pipeline_name = $2",
    )
    .bind(w.project)
    .bind(name)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

const SENTINEL: &str = "SENTINEL-do-not-log";

/// G8 T5: run now plans the macro against the list of `egret.yml` as stored; an unlisted macro is
/// 422 `macro_not_allowed`, leaves no run and never reaches the pod, and the body holds no value.
#[tokio::test]
async fn run_now_refuses_a_macro_egret_yml_does_not_list_and_starts_nothing() {
    let w = world().await;
    let body = json!({"vars": {"t": SENTINEL}});
    // no stored policy: nothing is allowed
    let (s, b) = w.run(&w.admin, w.staging, "runop", body.clone()).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "macro_not_allowed", "{b}");
    assert_eq!(b["details"]["step_id"], "m", "{b}");
    assert_eq!(b["details"]["path"], "params.macro", "{b}");
    assert_eq!(
        b["details"]["message"],
        "macro is not listed in run_operations of egret.yml"
    );
    assert!(!b.to_string().contains(SENTINEL), "{b}");
    // a list that holds other names, or this one written differently, does not help
    for listed in [
        vec![],
        vec!["other_macro"],
        vec!["Iceberg_Maintenance"],
        vec!["iceberg_maintenance "],
        vec!["iceberg_maintenance2"],
    ] {
        allow(&w, w.project, &listed, json!([])).await;
        let (s, b) = w.run(&w.admin, w.staging, "runop", body.clone()).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{listed:?} {b}");
        assert_eq!(b["code"], "macro_not_allowed", "{listed:?} {b}");
        assert!(!b.to_string().contains(SENTINEL), "{b}");
    }
    assert_eq!(runs_of(&w, "runop").await, 0);
    assert!(w.exec.commands.lock().unwrap().is_empty());
    // the list of another project of the workspace does not help this one
    let (s, p) =
        w.fx.send_json(
            "POST",
            "/projects",
            Some(&w.admin),
            true,
            &json!({"name": "Other", "repo_url": "https://git.example.test:1/acme/other.git",
                    "engine_database_id": null, "dev_catalog": "dbt_dev2"})
            .to_string(),
        )
        .await;
    if s == StatusCode::CREATED {
        let other: Uuid = p["id"].as_str().unwrap().parse().unwrap();
        allow(&w, other, &["iceberg_maintenance"], json!([])).await;
        let (s, b) = w.run(&w.admin, w.staging, "runop", body.clone()).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(runs_of(&w, "runop").await, 0);
    }
    // listed: it runs. A doc with errors recorded (a later bad file) keeps the last valid list.
    allow(
        &w,
        w.project,
        &["iceberg_maintenance"],
        json!([{"line": 1, "column": 1, "message": "later file is bad"}]),
    )
    .await;
    let (s, b) = w.run(&w.admin, w.staging, "runop", body).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    until(&w, b["id"].as_str().unwrap(), "success").await;
    assert_eq!(w.exec.commands.lock().unwrap().len(), 1);
}

/// QA A10: a stored policy document that cannot be read as a policy allows no macro, however
/// it spells the list (fail closed), and the pod is never reached.
#[tokio::test]
async fn a_policy_document_that_cannot_be_read_allows_no_macro() {
    let w = world().await;
    for doc in [
        json!({"run_operations": "iceberg_maintenance"}),
        json!({"run_operations": [1, "iceberg_maintenance"]}),
        json!({"run_operations": {"iceberg_maintenance": true}}),
        json!("iceberg_maintenance"),
        json!(["iceberg_maintenance"]),
    ] {
        sqlx::query(
            "INSERT INTO dbt.project_policy (project_id, doc) VALUES ($1, $2) \
             ON CONFLICT (project_id) DO UPDATE SET doc = $2",
        )
        .bind(w.project)
        .bind(&doc)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
        let (s, b) = w.run(&w.admin, w.staging, "runop", json!({})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{doc} {b}");
        assert_eq!(b["code"], "macro_not_allowed", "{doc} {b}");
    }
    assert!(w.exec.commands.lock().unwrap().is_empty());
}

/// A macro removed from `egret.yml` after a run: repeating that run is refused the same way.
#[tokio::test]
async fn a_rerun_of_a_run_operation_is_planned_again_against_the_list() {
    let w = world().await;
    allow(&w, w.project, &["iceberg_maintenance"], json!([])).await;
    let (s, b) = w.run(&w.admin, w.staging, "runop", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let run = b["id"].as_str().unwrap().to_string();
    until(&w, &run, "success").await;
    allow(&w, w.project, &[], json!([])).await;
    let (s, b) = w.rerun(&w.admin, &run, json!({"from": "start"})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "macro_not_allowed", "{b}");
    assert_eq!(runs_of(&w, "runop").await, 1);
    allow(&w, w.project, &["iceberg_maintenance"], json!([])).await;
    let (s, b) = w.rerun(&w.admin, &run, json!({"from": "start"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
}

/// The runner reads the list again before the pod step: a run planned while the macro was listed
/// and started after it was removed fails that step with `macro_not_allowed`, the pod is never
/// asked to run it, the next step does not run, and nothing of the args is in the error.
#[tokio::test]
async fn the_runner_refuses_a_macro_removed_since_the_plan_and_the_pod_is_never_called() {
    let w = world().await;
    allow(&w, w.project, &[], json!([])).await;
    let plan = egret_dbt::pipeline_run::Plan {
        partition: None,
        full_refresh: false,
        vars: None,
        steps: vec![
            egret_dbt::pipeline_run::PlannedStep {
                step_id: "m".into(),
                step_type: "dbt.run_operation".into(),
                label: None,
                command: format!(
                    "run-operation iceberg_maintenance --args {{\"t\":\"{SENTINEL}\"}}"
                ),
                params: None,
                continue_on_failure: false,
            },
            egret_dbt::pipeline_run::PlannedStep {
                step_id: "b".into(),
                step_type: "dbt.build".into(),
                label: None,
                command: "build".into(),
                params: None,
                continue_on_failure: false,
            },
        ],
    };
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    let made = repo
        .create(
            w.project,
            w.staging,
            "runop",
            egret_dbt_api::DbtPipelineOverlap::Queue,
            &plan,
            egret_dbt::pipeline_run::RunBy::User(w.admin.id),
            None,
            None,
        )
        .await
        .ok()
        .unwrap()
        .ok()
        .unwrap();
    let _ = w.fx.state.jobs.tick().await;
    until(&w, &made.to_string(), "error").await;
    let err: Option<String> = sqlx::query_scalar("SELECT error FROM dbt.job_runs WHERE id = $1")
        .bind(made)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let err = err.unwrap_or_default();
    assert!(err.starts_with("macro_not_allowed"), "{err}");
    assert!(!err.contains(SENTINEL), "{err}");
    assert!(
        w.exec.commands.lock().unwrap().is_empty(),
        "the pod ran a step"
    );
    let steps: Vec<(String, String)> = sqlx::query_as(
        "SELECT step_id, status FROM dbt.job_run_steps WHERE run_id = $1 ORDER BY idx",
    )
    .bind(made)
    .fetch_all(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(steps[0].1, "error", "{steps:?}");
    assert_ne!(
        steps.get(1).map(|s| s.1.as_str()),
        Some("success"),
        "{steps:?}"
    );
    // the same plan, with the macro listed, runs both steps
    allow(&w, w.project, &["iceberg_maintenance"], json!([])).await;
    let ok = repo
        .create(
            w.project,
            w.staging,
            "runop",
            egret_dbt_api::DbtPipelineOverlap::Queue,
            &plan,
            egret_dbt::pipeline_run::RunBy::User(w.admin.id),
            None,
            None,
        )
        .await
        .ok()
        .unwrap()
        .ok()
        .unwrap();
    let _ = w.fx.state.jobs.tick().await;
    until(&w, &ok.to_string(), "success").await;
    assert_eq!(w.exec.commands.lock().unwrap().len(), 2);
}

/// QA M2: the values of `vars` are for who may run pipelines; a reader sees the names only.
#[tokio::test]
async fn run_detail_shows_var_values_only_to_who_may_run_pipelines() {
    let w = world().await;
    let (s, b) = w
        .run(
            &w.admin,
            w.staging,
            "withvars",
            json!({"partition": "2026-02-02", "vars": {"region": "s3cr3t-eu", "days": 7}}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let run = b["id"].as_str().unwrap().to_string();
    assert_eq!(
        b["inputs"]["vars"]["region"], "s3cr3t-eu",
        "the starter sees them"
    );

    let reader = w.fx.member("ws_editor").await;
    let one = format!("/projects/{}/runs/{run}", w.project);
    let many = format!("/projects/{}/runs", w.project);

    let (s, d) = get(&w, &w.admin, &one).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        d["inputs"]["vars"],
        json!({"region": "s3cr3t-eu", "days": 7})
    );
    assert!(d.to_string().contains("s3cr3t-eu"));
    assert!(
        d["steps"][0]["command"]
            .as_str()
            .unwrap_or_default()
            .contains("s3cr3t-eu"),
        "an admin sees the command as run"
    );

    let (s, d) = get(&w, &reader, &one).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["inputs"]["vars"], json!({"region": null, "days": null}));
    // The step commands carry `--vars` too: the names stay, the values never reach a reader.
    assert!(
        !d.to_string().contains("s3cr3t-eu"),
        "step command leaks: {d}"
    );
    let cmd = |d: &Value| {
        d["steps"][0]["command"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    assert!(
        cmd(&d).contains("--vars") && cmd(&d).contains("region"),
        "{}",
        cmd(&d)
    );
    assert_eq!(
        d["inputs"]["partition"], "2026-02-02",
        "the rest of inputs stays"
    );

    let (s, page) = get(&w, &reader, &many).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(!page.to_string().contains("s3cr3t-eu"), "{page}");
    let (_, page) = get(&w, &w.admin, &many).await;
    assert!(page.to_string().contains("s3cr3t-eu"));
}

async fn get(w: &W, who: &User, rest: &str) -> (StatusCode, Value) {
    w.fx.send_json("GET", rest, Some(who), false, "").await
}

impl W {
    async fn rerun(&self, who: &User, run: &str, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/runs/{run}/rerun", self.project),
                Some(who),
                true,
                &body.to_string(),
            )
            .await
    }

    /// A `flaky` run that has failed at its second step.
    async fn failed_run(&self) -> String {
        let (s, b) = self
            .run(&self.admin, self.staging, "flaky", json!({}))
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{b}");
        let id = b["id"].as_str().unwrap().to_string();
        until(self, &id, "error").await;
        id
    }
}

#[tokio::test]
async fn rerun_from_start_runs_every_step_again_and_names_the_run_it_retries() {
    let w = world().await;
    let old = w.failed_run().await;
    w.exec.heal.store(true, Ordering::SeqCst);
    w.exec.commands.lock().unwrap().clear();
    let (s, b) = w.rerun(&w.admin, &old, json!({"from": "start"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["retry_of"], old);
    assert_eq!(b["pipeline"], "flaky");
    assert_eq!(b["env"]["id"], w.staging.to_string());
    until(&w, b["id"].as_str().unwrap(), "success").await;
    let commands = w.exec.commands.lock().unwrap().clone();
    assert_eq!(
        commands,
        ["build --select tag:ok", "build --select tag:boom", "test"]
    );
}

#[tokio::test]
async fn rerun_from_failed_runs_only_the_steps_that_did_not_succeed() {
    let w = world().await;
    let old = w.failed_run().await;
    w.exec.heal.store(true, Ordering::SeqCst);
    w.exec.commands.lock().unwrap().clear();
    let (s, b) = w.rerun(&w.admin, &old, json!({"from": "failed"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["retry_of"], old);
    until(&w, b["id"].as_str().unwrap(), "success").await;
    let commands = w.exec.commands.lock().unwrap().clone();
    assert_eq!(commands, ["build --select tag:boom", "test"]);
}

#[tokio::test]
async fn a_rerun_keeps_the_partition_and_the_vars_of_the_run() {
    let w = world().await;
    let (s, b) = w
        .run(
            &w.admin,
            w.staging,
            "withvars",
            json!({"partition": "2026-02-01", "vars": {"region": "eu"}}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let old = b["id"].as_str().unwrap().to_string();
    until(&w, &old, "success").await;
    let (s, b) = w.rerun(&w.admin, &old, json!({"from": "start"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["partition"], "2026-02-01");
    let (vars,): (Value,) = sqlx::query_as("SELECT vars FROM dbt.job_runs WHERE id = $1")
        .bind(b["id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(vars, json!({"region": "eu"}));
}

#[tokio::test]
async fn a_rerun_says_why_it_will_not_run() {
    let w = world().await;
    let code = |b: &Value| b["code"].as_str().unwrap_or_default().to_string();
    // Still running.
    let (s, b) = w.run(&w.admin, w.staging, "slow", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let (s, b) = w
        .rerun(
            &w.admin,
            b["id"].as_str().unwrap(),
            json!({"from": "start"}),
        )
        .await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::CONFLICT, "run_not_finished"),
        "{b}"
    );
    // A successful run has nothing failed to retry.
    let (s, b) = w.run(&w.admin, w.staging, "daily", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let ok = b["id"].as_str().unwrap().to_string();
    until(&w, &ok, "success").await;
    let (s, b) = w.rerun(&w.admin, &ok, json!({"from": "failed"})).await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::CONFLICT, "run_not_rerunnable"),
        "{b}"
    );
    // A run of another release than the one the environment pins cannot be retried, only redone.
    let old = w.failed_run().await;
    sqlx::query("UPDATE dbt.job_runs SET release_id = NULL WHERE id = $1")
        .bind(old.parse::<Uuid>().unwrap())
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = w.rerun(&w.admin, &old, json!({"from": "failed"})).await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::CONFLICT, "retry_unavailable"),
        "{b}"
    );
    // A run that is not there.
    let (s, b) = w
        .rerun(
            &w.admin,
            &Uuid::new_v4().to_string(),
            json!({"from": "start"}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn a_rerun_needs_the_rights_of_run_now_and_cannot_slip_in_a_production_full_refresh() {
    let w = world().await;
    let old = w.failed_run().await;
    let editor = w.fx.member("ws_editor").await;
    let (s, b) = w.rerun(&editor, &old, json!({"from": "start"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = w.run(&w.admin, w.production, "flaky", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let prod = b["id"].as_str().unwrap().to_string();
    until(&w, &prod, "error").await;
    let (s, b) = w
        .rerun(
            &w.admin,
            &prod,
            json!({"from": "start", "full_refresh": true}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "confirmation_required");
}

/// What `create` needs for a plain one-step plan.
fn one_step() -> egret_dbt::pipeline_run::Plan {
    egret_dbt::pipeline_run::Plan {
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
    }
}

#[tokio::test]
async fn a_rerun_is_born_with_retry_of_and_one_the_database_refuses_leaves_no_run() {
    let w = world().await;
    let old = w.failed_run().await;
    let old: Uuid = old.parse().unwrap();
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM dbt.job_runs WHERE project_id = $1")
            .bind(w.project)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap()
    };
    let before = count().await;
    let made = repo
        .create(
            w.project,
            w.staging,
            "daily",
            egret_dbt_api::DbtPipelineOverlap::Queue,
            &one_step(),
            egret_dbt::pipeline_run::RunBy::User(w.admin.id),
            Some(old),
            None,
        )
        .await
        .ok()
        .unwrap()
        .ok()
        .unwrap();
    let of: Option<Uuid> = sqlx::query_scalar("SELECT retry_of FROM dbt.job_runs WHERE id = $1")
        .bind(made)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(of, Some(old));
    assert_eq!(count().await, before + 1);
    // A run it cannot name: the whole insert fails, no run without its retry_of is left.
    let refused = repo
        .create(
            w.project,
            w.staging,
            "daily",
            egret_dbt_api::DbtPipelineOverlap::Queue,
            &one_step(),
            egret_dbt::pipeline_run::RunBy::User(w.admin.id),
            Some(Uuid::new_v4()),
            None,
        )
        .await;
    assert!(refused.is_err());
    assert_eq!(count().await, before + 1);
}

/// A rerun plans again from the release the environment pins now: a step the runner cannot run
/// yet (`notify`) is 400 `kind_not_supported`, and the operation says so.
#[tokio::test]
async fn a_rerun_of_a_pipeline_with_a_step_the_runner_cannot_run_is_400_and_declared() {
    let w = world().await;
    let (s, b) = w.run(&w.admin, w.staging, "daily", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let old = b["id"].as_str().unwrap().to_string();
    until(&w, &old, "success").await;
    // The run was of a pipeline the environment now pins with a `notify` step.
    sqlx::query("UPDATE dbt.job_runs SET pipeline_name = 'ping' WHERE id = $1")
        .bind(old.parse::<Uuid>().unwrap())
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    clear_release_errors(&w, "ping").await;
    let (s, b) = w.rerun(&w.admin, &old, json!({"from": "start"})).await;
    assert_eq!(
        (s, b["code"].as_str().unwrap_or_default()),
        (StatusCode::BAD_REQUEST, "kind_not_supported"),
        "{b}"
    );
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let op = &doc["paths"]["/api/ws/{workspace}/dbt/projects/{id}/runs/{run}/rerun"]["post"];
    assert!(
        op["responses"].get("400").is_some(),
        "rerun answers 400 kind_not_supported but does not declare it"
    );
}

/// `dbt.job_executor = none`: Run now and rerun say the server is not configured (503
/// `dbt_not_configured`), not "not implemented" (501): the routes are built, the deployment is
/// not. The plan is checked first, so a bad request is still refused with its own code.
#[tokio::test]
async fn run_now_and_rerun_without_a_job_executor_are_503_dbt_not_configured() {
    let w = world_without_executor().await;

    let (s, b) = w.run(&w.admin, w.staging, "daily", json!({})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert_eq!(b["code"], "dbt_not_configured", "{b}");

    // A finished run of the pipeline to rerun: there is no executor to have made one.
    let old: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, release_id, \
             status, triggered_kind, started_at, finished_at) \
         VALUES ($1, $2, 'daily', $3, 'error', 'user', now(), now()) RETURNING id",
    )
    .bind(w.project)
    .bind(w.staging)
    .bind(w.release)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let (s, b) = w
        .rerun(&w.admin, &old.to_string(), json!({"from": "start"}))
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert_eq!(b["code"], "dbt_not_configured", "{b}");

    // Both routes declare it, and no longer declare 501.
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    for path in [
        "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/runs",
        "/api/ws/{workspace}/dbt/projects/{id}/runs/{run}/rerun",
    ] {
        let r = &doc["paths"][path]["post"]["responses"];
        assert!(r.get("503").is_some(), "{path} does not declare 503");
        assert!(r.get("501").is_none(), "{path} still declares 501");
    }
}

/// `dbt.job_executor = none`: starting a backfill says the server is not configured (503
/// `dbt_not_configured`), not "not implemented" (501). Planning needs no executor and still works,
/// so the answer comes after the plan was shown, and the operation declares it.
#[tokio::test]
async fn create_backfill_without_a_job_executor_is_503_dbt_not_configured() {
    let w = world_without_executor().await;
    let base = format!("/projects/{}/pipelines/part/backfills", w.project);
    let mut body =
        json!({"env": w.staging, "from": "2026-03-01", "to": "2026-03-02", "mode": "all"});
    let (s, p) =
        w.fx.send_json(
            "POST",
            &format!("{base}/plan"),
            Some(&w.admin),
            true,
            &body.to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    body["plan_token"] = p["plan_token"].clone();
    let (s, b) =
        w.fx.send_json("POST", &base, Some(&w.admin), true, &body.to_string())
            .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert_eq!(b["code"], "dbt_not_configured", "{b}");

    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let r = &doc["paths"]["/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/backfills"]
        ["post"]["responses"];
    assert!(
        r.get("503").is_some(),
        "create_backfill does not declare 503"
    );
    assert!(r.get("501").is_none(), "create_backfill still declares 501");
}

/// G3: a step can end `skipped` (stored and read back as such) while the run stays `success`;
/// the run's own status and the runs filter never take `skipped`.
#[tokio::test]
async fn a_step_can_be_stored_and_read_as_skipped_and_a_run_cannot() {
    let w = world().await;
    let (s, b) = w.run(&w.admin, w.staging, "daily", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let id = b["id"].as_str().unwrap();
    until(&w, id, "success").await;
    let run: Uuid = id.parse().unwrap();
    sqlx::query(
        "UPDATE dbt.job_run_steps SET status = 'skipped', error = 'wait_timed_out' \
         WHERE run_id = $1 AND idx = 1",
    )
    .bind(run)
    .execute(&w.fx.db.pool)
    .await
    .expect("job_run_steps.status accepts skipped");
    let (s, d) =
        w.fx.send_json(
            "GET",
            &format!("/projects/{}/runs/{id}", w.project),
            Some(&w.admin),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["status"], "success", "{d}");
    let st: Vec<&str> = d["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap())
        .collect();
    assert_eq!(st, ["success", "skipped"], "{d}");
    // a run is never `skipped`: the column list of job_runs is unchanged
    let bad = sqlx::query("UPDATE dbt.job_runs SET status = 'skipped' WHERE id = $1")
        .bind(run)
        .execute(&w.fx.db.pool)
        .await;
    assert!(bad.is_err(), "job_runs.status must refuse skipped");
    // and the steps column still refuses anything else
    let bad = sqlx::query("UPDATE dbt.job_run_steps SET status = 'bogus' WHERE run_id = $1")
        .bind(run)
        .execute(&w.fx.db.pool)
        .await;
    assert!(
        bad.is_err(),
        "job_run_steps.status must refuse other values"
    );
    let (s, e) =
        w.fx.send_json(
            "GET",
            &format!("/projects/{}/runs?status=skipped", w.project),
            Some(&w.admin),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
}
