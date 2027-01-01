//! Guard suite, the wiring half: `egret_bin::background::start`, the one function `main` calls
//! to run dbt jobs and pipelines behind the scenes, against a real database. Nothing here calls
//! `fire_due`, `tick`, installs a port or hands flows to the runner: if `start` does not do it,
//! it does not happen. `hidden_dbt_flows.rs` covers what the engine does once it is wired.
//!
//! The installs are process-wide, so this binary has exactly one test and one `start`.

#[path = "../../egret-dbt/tests/common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_automation::deliver::email::{EmailError, EmailMessage};
use egret_automation::deliver::smtp_config::SmtpConfig;
use egret_automation::deliver::webhook::WebhookError;
use egret_bin::dbt_notify::StepTransport;
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

/// A pod in which every dbt command succeeds.
struct Exec;

#[async_trait]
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
        _command: &str,
        _engine: &Value,
        _timeout: Duration,
        _logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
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

struct NoSecrets;

#[async_trait]
impl egret_workflow::runners::secrets::SecretSource for NoSecrets {
    async fn get(
        &self,
        _: Uuid,
        _: &str,
    ) -> Result<BTreeMap<String, String>, egret_workflow::runners::secrets::SecretError> {
        unreachable!("a hidden dbt flow reads no secret")
    }
}

struct NoQuery;

#[async_trait]
impl egret_query_api::QueryExecPort for NoQuery {
    async fn describe_as(
        &self,
        _: Uuid,
        _: Uuid,
        _: egret_core::UserId,
        _: &str,
    ) -> egret_core::Result<Vec<egret_query_api::ColumnMeta>> {
        unreachable!("a hidden dbt flow runs no egret.sql task")
    }
    async fn execute_as(
        &self,
        _: Uuid,
        _: Uuid,
        _: egret_core::UserId,
        _: &str,
        _: egret_query_api::Limits,
    ) -> egret_core::Result<egret_query_api::TabularResult> {
        unreachable!("a hidden dbt flow runs no egret.sql task")
    }
}

/// Records what would leave the process: each webhook's url and signing key.
#[derive(Default)]
struct Sent(Mutex<Vec<(String, Option<String>)>>);

#[async_trait]
impl StepTransport for Sent {
    async fn deliver_webhook(
        &self,
        url: &str,
        signing_key: Option<&str>,
        _: Vec<u8>,
        _: &egret_egress::SsrfPolicy,
        _: Arc<dyn egret_egress::Resolver>,
    ) -> Result<(), WebhookError> {
        self.0
            .lock()
            .unwrap()
            .push((url.to_string(), signing_key.map(str::to_string)));
        Ok(())
    }

    async fn send_email(
        &self,
        _: &SmtpConfig,
        _: Option<String>,
        _: &EmailMessage<'_>,
    ) -> Result<(), EmailError> {
        unreachable!("no mail is configured")
    }
}

const PLAIN_URL: &str = "https://git.example.test/plain";
const SIGNED_URL: &str = "https://git.example.test/signed";

const EXT: &str = "name: ext\ntriggers:\n  - kind: asset\n    asset: ext.feed\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const HOOK: &str = "name: hook\nsteps:\n  - id: a\n    type: dbt.build\n  - id: plain\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/plain\n      when: always\n  - id: signed\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/signed\n      secret: hooksecret\n      when: always\n";
const DUE: &str = "name: due\ntriggers:\n  - kind: schedule\n    cron: \"* * * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n";
const MANUAL: &str = "name: manual\nsteps:\n  - id: a\n    type: dbt.build\n";
const DAYS: &str = "name: days\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const RAW: &str = "name: raw\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    publish_assets: [raw.orders]\n";
const MART: &str = "name: mart\ntriggers:\n  - kind: asset\n    asset: raw.orders\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";

/// Every loop `start` starts and every port it installs, with everything configured. A new one
/// is added here; a missing one is a dbt feature that silently stops working.
const LOOPS: &[&str] = &[
    "dbt-asset-hook",
    "dbt-ci-runner",
    "dbt-cr-reconciler",
    "dbt-engine-run-port",
    "dbt-engine-runs",
    "dbt-job-flow-reconciler",
    "dbt-pipeline-flow-reconciler",
    "dbt-plan-mail",
    "dbt-redeploy-schedules",
    "dbt-release-contents",
    "dbt-replica-heartbeat",
    "dbt-run-job-port",
    "dbt-run-maintenance",
    "dbt-run-pipeline-port",
    "dbt-session-sweeper",
    "dbt-status-outbox",
    "workflow-claim-loop",
    "workflow-kv-sweeper",
    "workflow-log-pruner",
    "workflow-log-writer",
    "workflow-reaper",
    "workflow-scheduler",
    "workflow-staging-sweeper",
    "workflow-storage-pruner",
    "workflow-wd-sweeper",
];

struct World {
    fx: Fixture,
    admin: User,
    project: Uuid,
}

impl World {
    async fn post(&self, path: &str, body: Value, want: StatusCode) -> Value {
        let (status, answer) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/{path}", self.project),
                Some(&self.admin),
                true,
                &body.to_string(),
            )
            .await;
        assert_eq!(status, want, "{path}: {answer}");
        answer
    }

    async fn environment(
        &self,
        name: &str,
        kind: &str,
        release: Uuid,
        engine_runtime: bool,
    ) -> Uuid {
        let e = self
            .post(
                "environments",
                json!({"name": name, "deployment_type": kind,
                       "target_catalog": "analytics", "target_schema": name}),
                StatusCode::CREATED,
            )
            .await;
        let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        sqlx::query(
            "UPDATE dbt.environments SET release_id = $2, engine_runtime = $3 WHERE id = $1",
        )
        .bind(id)
        .bind(release)
        .bind(engine_runtime)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        id
    }

    /// An environment with write-audit-publish on and adopted, and a redeploy schedule that
    /// is due.
    async fn due_redeploy(&self, release: Uuid) -> Uuid {
        sqlx::query(
            "WITH c AS (INSERT INTO registry.catalogs (name, kind, config) \
                        VALUES ('analytics', 'iceberg', '{}'::jsonb) \
                        ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id) \
             INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
             SELECT d.engine_id, c.id FROM c, dbt.projects p JOIN query.databases d \
               ON d.id = p.engine_database_id WHERE p.id = $1 ON CONFLICT DO NOTHING",
        )
        .bind(self.project)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        let env = self.environment("safe", "staging", release, false).await;
        let (status, answer) = self
            .fx
            .send_json(
                "PUT",
                &format!("/projects/{}/environments/{env}/wap", self.project),
                Some(&self.admin),
                true,
                &json!({"enabled": true}).to_string(),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        sqlx::query(
            "UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopted}', 'true') WHERE id = $1",
        )
        .bind(env)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        let (status, answer) = self
            .fx
            .send_json(
                "PUT",
                &format!(
                    "/projects/{}/environments/{env}/redeploy-schedule",
                    self.project
                ),
                Some(&self.admin),
                true,
                &json!({"cadence": "daily", "hour": 2, "minute": 30, "timezone": "UTC",
                        "enabled": true})
                .to_string(),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        sqlx::query(
            "UPDATE dbt.redeploy_schedules SET next_run_at = now() - interval '1 minute' \
             WHERE environment_id = $1",
        )
        .bind(env)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        env
    }

    /// Give the run-as account of `env` the right to use secrets.
    async fn let_run_as_use_secrets(&self, env: Uuid) {
        let account: Uuid = sqlx::query_scalar(
            "SELECT a.user_id FROM service_accounts a JOIN dbt.environments e \
               ON e.run_as_principal = a.name \
             WHERE e.id = $1 AND a.scope = 'workspace' AND a.workspace_id = $2",
        )
        .bind(env)
        .bind(self.fx.ws.0)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap();
        egret_workspace::members::MemberRepo::new(self.fx.db.clone())
            .add(
                self.fx.ws,
                "user",
                account,
                "dbt_runas_secrets",
                self.fx.owner,
            )
            .await
            .unwrap();
    }

    /// Run `hook` by hand and wait until both its `notify` steps are settled. Returns the
    /// status and error of the step that signs with a secret.
    async fn hook_run(&self, env: Uuid) -> (String, Option<String>) {
        let run = self
            .post(
                &format!("environments/{env}/pipelines/hook/runs"),
                json!({}),
                StatusCode::ACCEPTED,
            )
            .await;
        let run: Uuid = run["id"].as_str().unwrap().parse().unwrap();
        let mut steps: Vec<(String, String, Option<String>)> = Vec::new();
        for _ in 0..300 {
            steps = sqlx::query_as(
                "SELECT step_id, status, error FROM dbt.job_run_steps \
                  WHERE run_id = $1 AND step_id IN ('plain', 'signed') ORDER BY step_id",
            )
            .bind(run)
            .fetch_all(&self.fx.db.pool)
            .await
            .unwrap();
            if steps.len() == 2 && steps.iter().all(|s| s.1 == "success" || s.1 == "error") {
                let (_, status, error) = steps.pop().unwrap();
                return (status, error);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the notify steps of {run} were never settled: {steps:?}");
    }

    /// Wait for a run of `filter` to succeed, and return its driver and hidden-flow execution.
    async fn succeeded(&self, what: &str, filter: &str) -> (String, Option<Uuid>) {
        let sql = format!(
            "SELECT executor, workflow_execution_id FROM dbt.job_runs \
              WHERE status = 'success' AND {filter} ORDER BY queued_at LIMIT 1"
        );
        // A schedule is due within the minute; the rest takes a few ticks.
        for _ in 0..1200 {
            let found: Option<(String, Option<Uuid>)> =
                sqlx::query_as(sqlx::AssertSqlSafe(sql.clone()))
                    .fetch_optional(&self.fx.db.pool)
                    .await
                    .unwrap();
            if let Some(found) = found {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let runs: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT coalesce(pipeline_name, 'job'), triggered_kind, status, executor \
               FROM dbt.job_runs ORDER BY queued_at",
        )
        .fetch_all(&self.fx.db.pool)
        .await
        .unwrap();
        let executions: Vec<(String, String)> =
            sqlx::query_as("SELECT flow_key, state FROM workflow.executions ORDER BY id")
                .fetch_all(&self.fx.db.pool)
                .await
                .unwrap();
        panic!("no successful run: {what}\nruns: {runs:?}\nexecutions: {executions:?}");
    }

    /// The hidden flow executions of `key`, ids only.
    async fn executions(&self, namespace: &str, key: &str) -> Vec<Uuid> {
        sqlx::query_scalar(
            "SELECT id FROM workflow.executions \
              WHERE workspace_id = $1 AND namespace = $2 AND flow_key = $3",
        )
        .bind(self.fx.ws.0)
        .bind(namespace)
        .bind(key)
        .fetch_all(&self.fx.db.pool)
        .await
        .unwrap()
    }

    /// A pipeline run of `env` went to the engine, on an execution of that pipeline's own flow.
    async fn engine_run(&self, env: Uuid, pipeline: &str, trigger: &str) {
        let (executor, execution) = self
            .succeeded(
                &format!("{trigger} run of {pipeline}"),
                &format!(
                    "environment_id = '{env}' AND pipeline_name = '{pipeline}' \
                     AND triggered_kind = '{trigger}'"
                ),
            )
            .await;
        assert_eq!(executor, "engine", "{trigger} run of {pipeline}");
        let own = self
            .executions("egret.dbt.pipeline", &format!("pipe-{env}-{pipeline}"))
            .await;
        assert!(
            execution.is_some_and(|e| own.contains(&e)),
            "{trigger} run of {pipeline}: {execution:?} is not one of {own:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn start_runs_dbt_jobs_and_pipelines() {
    egret_test_db::assert_database_url_is_exported();
    let exec: Arc<dyn JobExecutor> = Arc::new(Exec);
    let fx = Fixture::with_executor(exec.clone()).await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let engine_db = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (status, project) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
                    "engine_database_id": engine_db, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    let mut w = World {
        project: project["id"].as_str().unwrap().parse().unwrap(),
        fx,
        admin,
    };

    let sha = "a".repeat(40);
    w.fx.secrets
        .create(Some(w.fx.ws.0), "hooksecret", None, "s1gn")
        .await
        .unwrap();
    w.post(
        "external-assets",
        json!({"name": "ext.feed"}),
        StatusCode::CREATED,
    )
    .await;
    set_pipelines(
        &sha,
        &[
            ("due.yml", DUE),
            ("manual.yml", MANUAL),
            ("days.yml", DAYS),
            ("raw.yml", RAW),
            ("mart.yml", MART),
            ("ext.yml", EXT),
            ("hook.yml", HOOK),
        ],
    );
    let release = w
        .post("releases", json!({ "sha": sha }), StatusCode::CREATED)
        .await;
    let release: Uuid = release["id"].as_str().unwrap().parse().unwrap();
    // Staging runs on the engine; production's runs are the job runner's.
    let staging = w.environment("staging", "staging", release, true).await;
    let production = w.environment("prod", "production", release, false).await;
    let job = w
        .post(
            "jobs",
            json!({"name": "nightly", "environment_id": production, "steps": ["build"],
                   "schedule": {"cron": "*/5 * * * *", "timezone": "UTC"}, "timeout_s": 600}),
            StatusCode::CREATED,
        )
        .await;
    let job: Uuid = job["id"].as_str().unwrap().parse().unwrap();
    // The API's floor is five minutes; the test cannot wait that long for a due one.
    sqlx::query("UPDATE dbt.jobs SET schedule_cron = '* * * * *' WHERE id = $1")
        .bind(job)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();

    let safe = w.due_redeploy(release).await;

    // A plan mail record past its day: only the mailer's retention removes it.
    let old_mail = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO dbt.plan_notice_mails (target_id, user_id, sent_at) \
         SELECT $1, id, now() - interval '2 days' FROM users LIMIT 1",
    )
    .bind(old_mail)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(inserted.rows_affected(), 1);

    // ── Start ───────────────────────────────────────────────────────────────────────────────
    let db = w.fx.db.clone();
    let mut workflow = egret_config::Config::default().workflow;
    workflow.worker_enabled = true;
    workflow.scheduler_enabled = true;
    workflow.tick_interval_secs = 1;
    workflow.trigger_interval_secs = 1;
    workflow.log_retention_days = 30;
    workflow.storage_retention_days = 30;
    let replica = egret_dbt::Replica::register(db.clone(), Uuid::new_v4())
        .await
        .expect("replica");
    let studio_dir = std::env::temp_dir().join(format!("egret-wiring-{}", Uuid::new_v4()));
    let studio = egret_dbt::SessionManager::new(
        egret_dbt::SessionRepo::new(db.clone()).owned_by(replica.id()),
        Arc::new(egret_dbt::SubprocessDbtLauncher::new(
            egret_config::Config::default().dbt.command,
            studio_dir.clone(),
            Duration::from_secs(5),
        )),
        Arc::new(egret_dbt::ExternallyGrantedProvisioner),
        Duration::from_secs(600),
        Duration::from_secs(5),
    );
    let mut dbt = w.fx.state.clone();
    dbt.studio = Some(studio);
    // The runner as `main` builds it: nothing wired that `start` should wire.
    dbt.jobs = egret_dbt::JobRunner::new(
        egret_dbt::RunRepo::new(db.clone()).with_secrets(w.fx.secrets.clone()),
        Some(exec.clone()),
        dbt.runs.tokens.clone(),
        egret_dbt::EngineDirectory::new(db.clone()),
        w.fx.audit_sink(),
    )
    .for_workspace(w.fx.ws.0);
    let sent = Arc::new(Sent::default());
    let shutdown = tokio_util::sync::CancellationToken::new();
    let started = egret_bin::background::start(egret_bin::background::Parts {
        db: db.clone(),
        workflow,
        object_store: Arc::new(egret_storage::MemStore::default()),
        bucket: "egret".into(),
        secrets_crypto: None,
        workflow_secrets: Arc::new(NoSecrets),
        query: Arc::new(NoQuery),
        dbt,
        max_concurrent_runs: 4,
        history_retention_days: 30,
        transport: sent.clone(),
        slack: Arc::new(egret_bin::dbt_notify::RealSlack),
        slack_tokens: Arc::new(
            egret_automation::deliver::slack_config::SlackConfigRepo::new(
                db.clone(),
                egret_secrets::SecretStore::new(db.clone(), None),
            ),
        ),
        steps: egret_dbt::step_exec::StepRegistry::default(),
        executor: Some(exec),
        smtp: egret_automation::deliver::smtp_config::SmtpConfigRepo::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
        ),
        replica,
        removed_user_sweep_minutes: 60,
        shutdown: shutdown.clone(),
    })
    .await
    .expect("start");

    let mut loops = started.loops.clone();
    loops.sort_unstable();
    assert_eq!(loops, LOOPS);
    // The routes run on what `start` returned, as they do in `main`.
    w.fx.state = started.dbt;
    w.fx = w.fx.with_supported_dbt_versions(vec!["1.10"]);

    // ── What a pinned release contains: a due row is worked on ──────────────────────────────
    let mut worked = false;
    for _ in 0..600 {
        worked = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.release_contents \
              WHERE release_id = $1 AND (tries > 0 OR state <> 'due'))",
        )
        .bind(release)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
        if worked {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(worked, "nothing read what the pinned release contains");

    // The plan mailer is running, not only listed: its first round prunes.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM dbt.plan_notice_mails WHERE target_id = $1")
                .bind(old_mail)
                .fetch_one(&w.fx.db.pool)
                .await
                .unwrap();
        if left == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the plan mailer never pruned the old record"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // ── Schedules: a job and a pipeline, through the ports ──────────────────────────────────
    w.succeeded(
        "the due job",
        &format!("job_id = '{job}' AND triggered_kind = 'schedule'"),
    )
    .await;
    assert!(
        !w.executions("egret.dbt", &format!("job-{job}"))
            .await
            .is_empty(),
        "the job ran off its hidden flow"
    );
    w.succeeded(
        "the due pipeline",
        &format!(
            "environment_id = '{production}' AND pipeline_name = 'due' \
             AND triggered_kind = 'schedule'"
        ),
    )
    .await;
    assert!(
        !w.executions("egret.dbt.pipeline", &format!("pipe-{production}-due"))
            .await
            .is_empty(),
        "the pipeline ran off its hidden flow"
    );

    // ── By hand, by an asset and as a backfill, on the engine ───────────────────────────────
    w.post(
        &format!("environments/{staging}/pipelines/manual/runs"),
        json!({}),
        StatusCode::ACCEPTED,
    )
    .await;
    w.engine_run(staging, "manual", "user").await;

    w.post(
        &format!("environments/{staging}/pipelines/raw/runs"),
        json!({"partition": "2026-03-01"}),
        StatusCode::ACCEPTED,
    )
    .await;
    w.engine_run(staging, "raw", "user").await;
    w.engine_run(staging, "mart", "asset").await;

    let mut backfill = json!({"env": staging, "from": "2026-03-01", "to": "2026-03-02"});
    let plan = w
        .post(
            "pipelines/days/backfills/plan",
            backfill.clone(),
            StatusCode::OK,
        )
        .await;
    backfill["plan_token"] = plan["plan_token"].clone();
    w.post("pipelines/days/backfills", backfill, StatusCode::CREATED)
        .await;
    // Only the backfill makes runs of `days`.
    w.engine_run(staging, "days", "user").await;

    // ── A redeploy schedule that is due ─────────────────────────────────────────────────────
    let mut redeployed = false;
    for _ in 0..300 {
        redeployed = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.deployments \
              WHERE environment_id = $1 AND kind = 'redeploy')",
        )
        .bind(safe)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
        if redeployed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(redeployed, "the due redeploy schedule started nothing");

    // ── An external asset event ─────────────────────────────────────────────────────────────
    let published = w
        .post(
            &format!("environments/{staging}/assets/ext.feed/publish"),
            json!({"partition_key": "2026-03-01"}),
            StatusCode::ACCEPTED,
        )
        .await;
    assert_eq!(
        published["started_runs"].as_array().map(Vec::len),
        Some(1),
        "the external asset started no run: {published}"
    );
    w.engine_run(staging, "ext", "asset").await;

    // ── Notifications of a finished run, and the access a secret needs ──────────────────────
    let (status, error) = w.hook_run(production).await;
    assert_eq!(
        (status.as_str(), error.as_deref()),
        ("error", Some("secret_not_permitted")),
        "a notify step whose run-as account may not use secrets is refused"
    );
    assert_eq!(
        *sent.0.lock().unwrap(),
        [(PLAIN_URL.to_string(), None)],
        "the finished run sent its notification, and nothing with the secret"
    );
    w.let_run_as_use_secrets(production).await;
    sent.0.lock().unwrap().clear();
    let (status, error) = w.hook_run(production).await;
    assert_eq!(status, "success", "{error:?}");
    assert!(
        sent.0
            .lock()
            .unwrap()
            .contains(&(SIGNED_URL.to_string(), Some("s1gn".to_string()))),
        "the permitted step signs with the secret: {sent:?}",
        sent = sent.0.lock().unwrap()
    );

    shutdown.cancel();
    let _ = std::fs::remove_dir_all(studio_dir);
}
