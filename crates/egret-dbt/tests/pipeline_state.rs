//! P4.4 state of a pipeline in an environment: pause/resume and the partition grid.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

/// A pod that is a counter: a command containing `slow` waits for its deadline.
#[derive(Default)]
struct Exec {
    commands: Mutex<Vec<String>>,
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
        if command.contains("boom") {
            return StepEnd::Failed("model orders failed".into());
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
const OKPART: &str = "name: okpart\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const BOOM: &str = "name: boom\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:boom\n";
const PART: &str = "name: part\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:slow\n";
const WITH_VARS: &str = "name: withvars\ninputs:\n  - name: region\n    type: string\n  - name: days\n    type: int\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const NOTIFY: &str = "name: ping\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: ops\n";

struct W {
    fx: Fixture,
    admin: User,
    project: Uuid,
    release: Uuid,
    staging: Uuid,
    production: Uuid,
}

async fn world() -> W {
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
    let sha = "c".repeat(40);
    set_pipelines(
        &sha,
        &[
            ("daily.yml", DAILY),
            ("slow.yml", SLOW_SKIP),
            ("slowq.yml", SLOW_QUEUE),
            ("part.yml", PART),
            ("boom.yml", BOOM),
            ("okpart.yml", OKPART),
            ("ping.yml", NOTIFY),
            ("withvars.yml", WITH_VARS),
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

async fn until(w: &W, run: &str, want: &str) {
    for _ in 0..100 {
        if w.status_of(run).await == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run {run} never reached {want}: {}", w.status_of(run).await);
}

impl W {
    async fn post(
        &self,
        who: &User,
        env: Uuid,
        name: &str,
        verb: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!(
                    "/projects/{}/environments/{env}/pipelines/{name}/{verb}",
                    self.project
                ),
                Some(who),
                true,
                &body.to_string(),
            )
            .await
    }
    async fn grid(&self, who: &User, name: &str, query: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "GET",
                &format!(
                    "/projects/{}/pipelines/{name}/partitions?{query}",
                    self.project
                ),
                Some(who),
                true,
                "",
            )
            .await
    }
}

#[tokio::test]
async fn pause_and_resume_are_idempotent_and_audited_once() {
    let w = world().await;
    let _ = w.fx.drain_audit().await;
    let (s, b) = w
        .post(
            &w.admin,
            w.staging,
            "daily",
            "pause",
            json!({"reason": "bad data upstream"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["paused"], true);
    assert_eq!(b["paused_by"]["id"], w.admin.id.to_string());
    let at = b["paused_at"].clone();
    assert!(at.is_string());

    // A second pause by someone else changes nothing: who and when stay.
    let other = w.fx.member("ws_admin").await;
    let (s, b2) = w.post(&other, w.staging, "daily", "pause", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b2}");
    assert_eq!(b2["paused_by"]["id"], w.admin.id.to_string());
    assert_eq!(b2["paused_at"], at);

    // Pausing staging leaves production alone, and Run now still works while paused.
    let (_, prod) = w
        .post(&w.admin, w.production, "daily", "resume", json!({}))
        .await;
    assert_eq!(prod["paused"], false);
    let (s, r) = w.run(&w.admin, w.staging, "daily", json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");

    let (s, b) = w
        .post(&w.admin, w.staging, "daily", "resume", json!({}))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["paused"], false);
    assert!(b["paused_by"].is_null() && b["paused_at"].is_null());
    let (s, b) = w
        .post(&w.admin, w.staging, "daily", "resume", json!({}))
        .await;
    assert_eq!((s, &b["paused"]), (StatusCode::OK, &json!(false)));

    let actions: Vec<String> =
        w.fx.drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                egret_audit::AuditEvent::Mutation { action, .. } => Some(action.to_string()),
                _ => None,
            })
            .filter(|a| a.contains("pause") || a.contains("resume"))
            .collect();
    assert_eq!(
        actions,
        vec!["dbt.pipeline.pause", "dbt.pipeline.resume"],
        "once each"
    );
}

#[tokio::test]
async fn pause_says_why_it_cannot() {
    let w = world().await;
    let code = |b: &Value| b["code"].as_str().unwrap_or_default().to_string();
    let (s, b) = w
        .post(&w.admin, w.staging, "nope", "pause", json!({}))
        .await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::NOT_FOUND, "pipeline_not_found"),
        "{b}"
    );
    let unpinned = w.env("empty", "staging", false).await;
    let (s, b) = w
        .post(&w.admin, unpinned, "daily", "pause", json!({}))
        .await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::CONFLICT, "pipeline_not_deployed"),
        "{b}"
    );
    let (s, _) = w
        .post(&w.admin, Uuid::new_v4(), "daily", "resume", json!({}))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let editor = w.fx.member("ws_editor").await;
    let (s, _) = w
        .post(&editor, w.staging, "daily", "pause", json!({}))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = w
        .post(&editor, w.staging, "daily", "resume", json!({}))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // A long reason is cut, not refused.
    let long = "x".repeat(500);
    let (s, _) = w
        .post(
            &w.admin,
            w.staging,
            "daily",
            "pause",
            json!({"reason": long}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let n: i32 = sqlx::query_scalar(
        "SELECT length(reason) FROM dbt.pipeline_env_state WHERE environment_id = $1",
    )
    .bind(w.staging)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 200);
}

#[tokio::test]
async fn pause_in_another_workspace_is_not_found() {
    let w = world().await;
    // An admin of a different workspace names this project and environment.
    let other = Fixture::with_executor(Arc::new(Exec::default())).await;
    other.set_feature(true).await;
    let stranger = other.member("ws_admin").await;
    for verb in ["pause", "resume"] {
        let (s, _) = other
            .send_json(
                "POST",
                &format!(
                    "/projects/{}/environments/{}/pipelines/daily/{verb}",
                    w.project, w.staging
                ),
                Some(&stranger),
                true,
                "{}",
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{verb}");
    }
    let (s, _) = other
        .send_json(
            "GET",
            &format!(
                "/projects/{}/pipelines/okpart/partitions?env={}",
                w.project, w.staging
            ),
            Some(&stranger),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let paused: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.pipeline_env_state WHERE project_id = $1")
            .bind(w.project)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(paused, 0);
}

#[tokio::test]
async fn the_partition_grid_follows_the_runs() {
    let w = world().await;
    let (s, g) = w
        .grid(
            &w.admin,
            "okpart",
            &format!("env={}&from=2026-03-01&to=2026-03-04", w.staging),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{g}");
    let status = |g: &Value| {
        g["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["status"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(status(&g), ["missing"; 4]);
    assert_eq!(g["range"]["from"], "2026-03-01");
    assert_eq!(g["pipeline"]["name"], "okpart");
    assert_eq!(g["pipeline"]["partition"]["timezone"], "UTC");

    let (s, r) = w
        .run(
            &w.admin,
            w.staging,
            "okpart",
            json!({"partition": "2026-03-02"}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let run = r["id"].as_str().unwrap();
    until(&w, run, "success").await;
    let (_, g) = w
        .grid(
            &w.admin,
            "okpart",
            &format!("env={}&from=2026-03-01&to=2026-03-04", w.staging),
        )
        .await;
    assert_eq!(status(&g), ["missing", "ready", "missing", "missing"]);
    let cell = &g["items"][1];
    assert_eq!(cell["key"], "2026-03-02");
    assert_eq!(cell["run_id"], run);
    assert_eq!(cell["release_id"], w.release.to_string());
    assert!(cell["finished_at"].is_string() && cell["duration_s"].is_number());
    assert!(cell["error_short"].is_null());

    // The other environment has its own grid.
    let (_, g) = w
        .grid(
            &w.admin,
            "okpart",
            &format!("env={}&from=2026-03-01&to=2026-03-04", w.production),
        )
        .await;
    assert_eq!(status(&g), ["missing"; 4]);

    // A run that does not finish well says so, in short.
    let (s, r) = w
        .run(
            &w.admin,
            w.staging,
            "boom",
            json!({"partition": "2026-03-03"}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let run = r["id"].as_str().unwrap();
    for _ in 0..200 {
        if !matches!(w.status_of(run).await.as_str(), "queued" | "running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (_, g) = w
        .grid(
            &w.admin,
            "boom",
            &format!("env={}&from=2026-03-03&to=2026-03-03", w.staging),
        )
        .await;
    assert_eq!(g["items"][0]["status"], "failed", "{g}");
    assert!(g["items"][0]["error_short"].is_string());
}

/// A run that finishes late does not take the partition back from a newer run.
///
/// The `WHERE` of the `ON CONFLICT` in `dbt.sync_partition_state()` (migration 0276) lets the
/// touched run (NEW) replace the stored state (`ps`) only when one of these holds:
///   1. the stored state is this run's own (`ps.run_id IS NOT DISTINCT FROM NEW.id`; NULL after
///      its run row is deleted): a run updates itself;
///   2. the stored state is final (`ready`, `failed`, `waiting_asset`): nothing in flight is
///      clobbered;
///   3. the run is itself queued or running: a newer start of the partition (the one-active-run
///      index leaves no other active run then).
/// What is left out is an older run, no longer the owner, ending late (sweeper, late cancel)
/// while a newer run is queued or running: its `failed` must not overwrite that `running`.
///
/// Run A ends and a newer run B starts
/// the same partition (the one-active-run index allows it: A is no longer active). Then A is
/// touched again, as the sweeper or a late cancel does, and moves to `timed_out`. The grid keeps
/// showing B, running; without the `WHERE` of the `ON CONFLICT` it would flip to A's `failed`.
#[tokio::test]
async fn an_old_run_that_ends_late_does_not_replace_a_newer_runs_partition_state() {
    let w = world().await;
    let day = "2026-03-10";
    let (s, r) = w
        .run(&w.admin, w.staging, "okpart", json!({"partition": day}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let a: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    until(&w, &a.to_string(), "success").await;

    // B: the newer run of the same partition, still running.
    let b: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, partition_key, \
             release_id, status, triggered_kind, started_at) \
         SELECT project_id, environment_id, pipeline_name, partition_key, release_id, \
             'running', triggered_kind, now() \
         FROM dbt.job_runs WHERE id = $1 RETURNING id",
    )
    .bind(a)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let cell = || async {
        let (s, g) = w
            .grid(
                &w.admin,
                "okpart",
                &format!("env={}&from={day}&to={day}", w.staging),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{g}");
        g["items"][0].clone()
    };
    let c = cell().await;
    assert_eq!(
        (c["status"].as_str(), c["run_id"].as_str()),
        (Some("running"), Some(b.to_string().as_str())),
        "{c}"
    );

    // A is touched again and ends differently: B must still own the partition.
    sqlx::query("UPDATE dbt.job_runs SET status = 'timed_out', finished_at = now() WHERE id = $1")
        .bind(a)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let c = cell().await;
    assert_eq!(
        (c["status"].as_str(), c["run_id"].as_str()),
        (Some("running"), Some(b.to_string().as_str())),
        "an old run replaced the state of the newer, running one: {c}"
    );

    // B ends: now the partition follows B.
    sqlx::query("UPDATE dbt.job_runs SET status = 'success', finished_at = now() WHERE id = $1")
        .bind(b)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let c = cell().await;
    assert_eq!(
        (c["status"].as_str(), c["run_id"].as_str()),
        (Some("ready"), Some(b.to_string().as_str())),
        "{c}"
    );
}

#[tokio::test]
async fn a_grid_starts_at_start_defaults_to_two_weeks_and_is_capped() {
    let w = world().await;
    let q = |extra: &str| format!("env={}{extra}", w.staging);
    let code = |b: &Value| b["code"].as_str().unwrap_or_default().to_string();

    let (s, g) = w.grid(&w.admin, "okpart", &q("")).await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(g["items"].as_array().unwrap().len(), 14);
    assert_eq!(g["items"][13]["key"], g["range"]["to"]);

    // Keys before the pipeline's start do not exist.
    let (_, g) = w
        .grid(&w.admin, "okpart", &q("&from=2025-12-30&to=2026-01-02"))
        .await;
    assert_eq!(g["items"].as_array().unwrap().len(), 2);
    assert_eq!(g["items"][0]["key"], "2026-01-01");

    let (s, b) = w
        .grid(&w.admin, "okpart", &q("&from=2025-01-01&to=2026-03-01"))
        .await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "range_too_large"),
        "{b}"
    );
    let (s, b) = w.grid(&w.admin, "daily", &q("")).await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "partition_not_supported"),
        "{b}"
    );
    let (s, b) = w.grid(&w.admin, "nope", &q("")).await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::NOT_FOUND, "pipeline_not_found"),
        "{b}"
    );
    let (s, _) = w
        .grid(&w.admin, "okpart", &format!("env={}", Uuid::new_v4()))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// A grid whose range is backwards is 422 `partition_invalid`; a missing or malformed `env`,
/// `from` or `to` is 400. Both are declared on the operation.
#[tokio::test]
async fn a_grid_refuses_a_backwards_range_and_a_malformed_query_and_declares_both() {
    let w = world().await;
    let q = |extra: &str| format!("env={}{extra}", w.staging);
    let code = |b: &Value| b["code"].as_str().unwrap_or_default().to_string();
    let (s, b) = w
        .grid(&w.admin, "okpart", &q("&from=2026-03-04&to=2026-03-01"))
        .await;
    assert_eq!(
        (s, code(&b).as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "partition_invalid"),
        "{b}"
    );
    for bad in [
        "env=not-a-uuid".to_string(),
        q("&from=yesterday"),
        q("&to=2026-13-40"),
        String::new(),
    ] {
        let (s, b) = w.grid(&w.admin, "okpart", &bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {b}");
    }
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let r = &doc["paths"]["/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/partitions"]
        ["get"]["responses"];
    assert!(r.get("400").is_some(), "400 is not declared");
    assert!(
        r["422"]["description"]
            .as_str()
            .unwrap()
            .contains("partition_invalid"),
        "422 partition_invalid is not declared"
    );
}

/// The first and last day a date can hold: `to` at either end used to overflow the default
/// `from` (`to` minus 13 days) or the walk to `to`, and panicked the handler, which has no panic
/// layer. Both are an answer now, not a crash. `+` is `%2B` in a query.
#[tokio::test]
async fn a_grid_at_the_first_and_last_day_a_date_can_hold_answers_instead_of_panicking() {
    let w = world().await;
    let q = |extra: &str| format!("env={}{extra}", w.staging);

    // The last day: the 14 days that end on it, and a one-day range.
    let (s, g) = w.grid(&w.admin, "okpart", &q("&to=%2B262142-12-31")).await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(g["items"].as_array().unwrap().len(), 14);
    assert_eq!(g["items"][13]["key"], "+262142-12-31");
    let (s, g) = w
        .grid(
            &w.admin,
            "okpart",
            &q("&from=%2B262142-12-31&to=%2B262142-12-31"),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(g["items"].as_array().unwrap().len(), 1);

    // The first day: no key exists before the pipeline's start, so the grid is empty, and the
    // default `from` stops at the first day instead of going 13 days before it.
    let (s, g) = w.grid(&w.admin, "okpart", &q("&to=-262143-01-01")).await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert!(g["items"].as_array().unwrap().is_empty(), "{g}");
    assert_eq!(g["range"]["from"], "-262143-01-01");
}

/// The widest range a date can hold is refused, not walked: `from=MIN&to=MAX` is 422
/// `range_too_large`, and the subtraction of the two ends does not overflow on the way.
#[tokio::test]
async fn a_grid_from_the_first_to_the_last_day_a_date_can_hold_is_too_large() {
    let w = world().await;
    let (s, b) = w
        .grid(
            &w.admin,
            "okpart",
            &format!("env={}&from=-262143-01-01&to=%2B262142-12-31", w.staging),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str().unwrap_or_default()),
        (StatusCode::UNPROCESSABLE_ENTITY, "range_too_large"),
        "{b}"
    );
}

/// The repo, not the route: of 8 pauses that race for one pipeline, exactly one says it
/// changed the state, and the same for 8 resumes, over 20 rounds. The handlers audit only on
/// `changed`, so this is what keeps the audit trail at one row. It needs real parallelism:
/// `tokio::join!` polls both futures on one task, so the route test below can pass on a
/// pre-read implementation by never interleaving the two requests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_pauses_and_resumes_report_one_change_each_round() {
    use egret_dbt::pipeline_state::PipelineStateRepo;
    let w = world().await;
    let db = w.fx.db.clone();
    let (env, project, user) = (w.staging, w.project, w.admin.id);
    for round in 0..20 {
        let pauses: Vec<_> = (0..8)
            .map(|_| {
                let repo = PipelineStateRepo::new(db.clone());
                tokio::spawn(async move { repo.pause(env, project, "daily", user, None).await })
            })
            .collect();
        let mut changed = 0;
        for p in pauses {
            let (state, c) = p.await.expect("joined").expect("pause");
            assert!(state.paused, "round {round}");
            changed += usize::from(c);
        }
        assert_eq!(
            changed, 1,
            "round {round}: pause reported {changed} changes"
        );

        let resumes: Vec<_> = (0..8)
            .map(|_| {
                let repo = PipelineStateRepo::new(db.clone());
                tokio::spawn(async move { repo.resume(env, "daily").await })
            })
            .collect();
        let mut changed = 0;
        for r in resumes {
            let (state, c) = r.await.expect("joined").expect("resume");
            assert!(!state.paused, "round {round}");
            changed += usize::from(c);
        }
        assert_eq!(
            changed, 1,
            "round {round}: resume reported {changed} changes"
        );
    }
}

/// Two pauses at once change the state once, so one audit row, not two. The same for resume.
/// (A smoke test of the handlers: the two requests are polled on one task, so the race itself
/// is covered by `racing_pauses_and_resumes_report_one_change_each_round`.)
#[tokio::test]
async fn pausing_twice_at_once_is_audited_once() {
    let w = world().await;
    let _ = w.fx.drain_audit().await;
    let other = w.fx.member("ws_admin").await;
    let (a, b) = tokio::join!(
        w.post(&w.admin, w.staging, "daily", "pause", json!({})),
        w.post(&other, w.staging, "daily", "pause", json!({})),
    );
    assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK), "{a:?} {b:?}");
    let (a, b) = tokio::join!(
        w.post(&w.admin, w.staging, "daily", "resume", json!({})),
        w.post(&other, w.staging, "daily", "resume", json!({})),
    );
    assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK), "{a:?} {b:?}");

    let mut actions: Vec<String> =
        w.fx.drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                egret_audit::AuditEvent::Mutation { action, .. } => Some(action.to_string()),
                _ => None,
            })
            .filter(|a| a.contains("pause") || a.contains("resume"))
            .collect();
    actions.sort();
    assert_eq!(
        actions,
        vec!["dbt.pipeline.pause", "dbt.pipeline.resume"],
        "once each"
    );
}

impl W {
    async fn read(&self, path: &str) -> Value {
        let (s, b) = self
            .fx
            .send_json(
                "GET",
                &format!("/projects/{}/pipelines{path}", self.project),
                Some(&self.admin),
                true,
                "",
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }
    fn item<'a>(page: &'a Value, name: &str) -> &'a Value {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == name)
            .unwrap_or_else(|| panic!("{name} not in {page}"))
    }
}

/// #1154: the detail and the list read the pause that was stored, per environment, and a resume
/// clears it.
#[tokio::test]
async fn pause_shows_in_the_detail_and_the_list_and_resume_clears_it() {
    let w = world().await;
    let env_state = |d: &Value, env: Uuid| {
        d["envs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["env"]["id"] == env.to_string())
            .unwrap_or_else(|| panic!("env {env} not in {d}"))
            .clone()
    };
    let d = w.read("/daily").await;
    assert_eq!(env_state(&d, w.staging)["paused"], false);
    let l = w.read(&format!("?env={}", w.staging)).await;
    assert_eq!(l["summary"]["paused"], 0);

    let (s, b) = w
        .post(
            &w.admin,
            w.staging,
            "daily",
            "pause",
            json!({"reason": "r"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let d = w.read("/daily").await;
    let st = env_state(&d, w.staging);
    assert_eq!(st["paused"], true, "{d}");
    assert_eq!(st["paused_by"]["id"], w.admin.id.to_string());
    assert_eq!(st["paused_at"], b["paused_at"]);
    // Pausing staging leaves production alone.
    assert_eq!(env_state(&d, w.production)["paused"], false);

    let l = w.read(&format!("?env={}", w.staging)).await;
    assert_eq!(l["summary"]["paused"], 1, "{l}");
    assert_eq!(W::item(&l, "daily")["status"], "paused", "{l}");
    assert_eq!(W::item(&l, "okpart")["status"], "ok", "{l}");
    let l = w.read(&format!("?env={}", w.production)).await;
    assert_eq!(l["summary"]["paused"], 0, "{l}");
    assert_eq!(W::item(&l, "daily")["status"], "ok", "{l}");

    let (s, _) = w
        .post(&w.admin, w.staging, "daily", "resume", json!({}))
        .await;
    assert_eq!(s, StatusCode::OK);
    let d = w.read("/daily").await;
    let st = env_state(&d, w.staging);
    assert_eq!(st["paused"], false);
    assert!(
        st["paused_by"].is_null() && st["paused_at"].is_null(),
        "{st}"
    );
    let l = w.read(&format!("?env={}", w.staging)).await;
    assert_eq!(l["summary"]["paused"], 0);
    assert_eq!(W::item(&l, "daily")["status"], "ok", "{l}");
}

/// #1155: a list row's `partition_summary` is the grid's default range (the 14 newest keys), so
/// the two agree on how many partitions are missing, and a built one is `ready` in both.
#[tokio::test]
async fn the_list_partition_summary_matches_the_partition_grid() {
    let w = world().await;
    let strip = |l: &Value| -> Vec<(String, String)> {
        W::item(l, "okpart")["partition_summary"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["key"].as_str().unwrap().to_string(),
                    c["status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let grid = |g: &Value| -> Vec<(String, String)> {
        g["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["key"].as_str().unwrap().to_string(),
                    c["status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let missing = |v: &[(String, String)]| v.iter().filter(|c| c.1 == "missing").count();

    let l = w.read(&format!("?env={}", w.staging)).await;
    let (s, g) = w
        .grid(&w.admin, "okpart", &format!("env={}", w.staging))
        .await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(strip(&l), grid(&g));
    assert_eq!(strip(&l).len(), 14);
    assert_eq!(missing(&strip(&l)), 14);
    // A pipeline without a partition has no strip.
    assert!(W::item(&l, "daily")["partition_summary"]
        .as_array()
        .unwrap()
        .is_empty());
    // 14 pipelines-days missing for each partitioned pipeline, 7 of them in the last 7 days.
    let partitioned = l["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| !i["partition_summary"].as_array().unwrap().is_empty())
        .count() as i64;
    assert_eq!(l["summary"]["missing_partitions_7d"], 7 * partitioned);

    // Build yesterday: ready in both, one fewer missing.
    let day = (chrono::Utc::now().date_naive() - chrono::Duration::days(1)).to_string();
    let (s, r) = w
        .run(&w.admin, w.staging, "okpart", json!({"partition": day}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    until(&w, r["id"].as_str().unwrap(), "success").await;
    let l = w.read(&format!("?env={}", w.staging)).await;
    let (_, g) = w
        .grid(&w.admin, "okpart", &format!("env={}", w.staging))
        .await;
    assert_eq!(strip(&l), grid(&g));
    assert_eq!(missing(&strip(&l)), 13);
    assert!(strip(&l).contains(&(day, "ready".to_string())));
    assert_eq!(
        l["summary"]["missing_partitions_7d"],
        7 * partitioned - 1,
        "{l}"
    );

    // Without an environment there is no state to show.
    let l = w.read("").await;
    assert!(W::item(&l, "okpart")["partition_summary"]
        .as_array()
        .unwrap()
        .is_empty());
}
