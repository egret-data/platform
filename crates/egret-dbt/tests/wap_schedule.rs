//! "Run again on a schedule": approval and lapse, gate rules at each run, owner rights,
//! open deployments, late skips, two replicas, failure mail and streak, and the last build
//! duration.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use egret_dbt::{
    redeploy_schedule_tick, RedeployScheduleOptions, RedeployScheduleRunner, WapScheduleNotifier,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone)]
struct MailSent {
    workspace: Uuid,
    owner: Uuid,
    environment: Uuid,
    name: String,
    reason: String,
}

#[derive(Default)]
struct FakeMail {
    sent: Mutex<Vec<MailSent>>,
}

#[async_trait::async_trait]
impl WapScheduleNotifier for FakeMail {
    async fn rerun_failed(
        &self,
        workspace: Uuid,
        owner: Uuid,
        environment: Uuid,
        name: &str,
        reason: &str,
    ) -> Result<(), String> {
        self.sent.lock().unwrap().push(MailSent {
            workspace,
            owner,
            environment,
            name: name.to_string(),
            reason: reason.to_string(),
        });
        Ok(())
    }
}

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
    env: Uuid,
    release: Uuid,
    mail: Arc<FakeMail>,
}

async fn setup() -> Ctx {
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
            &json!({"name": "qa", "deployment_type": "staging",
                    "target_catalog": "analytics", "target_schema": "mart"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, _) = fx
        .send_json(
            "PUT",
            &format!("/projects/{project}/environments/{env}/wap"),
            Some(&admin),
            true,
            &json!({"enabled": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopted}', 'true') WHERE id = $1",
    )
    .bind(env)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/releases"),
            Some(&admin),
            true,
            &json!({"sha": "a".repeat(40)}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
        .bind(env)
        .bind(release)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    Ctx {
        fx,
        admin,
        project,
        env,
        release,
        mail: Arc::new(FakeMail::default()),
    }
}

impl Ctx {
    async fn call(&self, user: &User, m: &str, rest: &str, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                m,
                &format!("/projects/{}{rest}", self.project),
                Some(user),
                true,
                &body.to_string(),
            )
            .await
    }

    async fn put_schedule(&self, user: &User, body: Value) -> (StatusCode, Value) {
        self.call(
            user,
            "PUT",
            &format!("/environments/{}/redeploy-schedule", self.env),
            body,
        )
        .await
    }

    fn daily(enabled: bool) -> Value {
        json!({"cadence": "daily", "hour": 2, "minute": 30, "timezone": "Asia/Ho_Chi_Minh",
               "enabled": enabled})
    }

    async fn get_schedule(&self) -> Value {
        let (s, v) = self
            .call(
                &self.admin,
                "GET",
                &format!("/environments/{}/redeploy-schedule", self.env),
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    /// The schedule form and release as the database holds them now: what an approver who
    /// has just opened the screen sees.
    async fn seen(&self) -> Value {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('release_id', e.release_id, 'cadence', s.cadence, \
                'hour', s.hour, 'minute', s.minute, 'weekday', s.weekday, \
                'timezone', s.timezone) \
               FROM dbt.redeploy_schedules s JOIN dbt.environments e ON e.id = s.environment_id \
              WHERE s.environment_id = $1",
        )
        .bind(self.env)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap()
    }

    async fn approve(&self, user: &User) -> (StatusCode, Value) {
        let seen = self.seen().await;
        self.approve_seen(user, seen).await
    }

    async fn approve_seen(&self, user: &User, seen: Value) -> (StatusCode, Value) {
        self.call(
            user,
            "POST",
            &format!("/environments/{}/redeploy-schedule/approve", self.env),
            seen,
        )
        .await
    }

    async fn take_over(&self, user: &User) -> (StatusCode, Value) {
        self.call(
            user,
            "POST",
            &format!("/environments/{}/redeploy-schedule/take-over", self.env),
            json!({}),
        )
        .await
    }

    async fn disable(&self, user: &User) {
        sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
            .bind(user.id)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
    }

    /// A release the environment is put on directly, as any path that changes it would.
    async fn switch_release(&self, sha: char) -> Uuid {
        let release = self.new_release(sha).await;
        sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
            .bind(self.env)
            .bind(release)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
        release
    }

    async fn new_release(&self, sha: char) -> Uuid {
        let (s, r) = self
            .call(
                &self.admin,
                "POST",
                "/releases",
                json!({"sha": sha.to_string().repeat(40)}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        r["id"].as_str().unwrap().parse().unwrap()
    }

    fn runner(&self) -> RedeployScheduleRunner {
        RedeployScheduleRunner::new(
            self.fx.db.clone(),
            self.fx.state.pdp.clone(),
            Some(self.mail.clone()),
            Some(self.fx.audit_sink()),
            RedeployScheduleOptions {
                only_workspace: Some(self.fx.ws.0),
                ..Default::default()
            },
        )
    }

    async fn due_now(&self) {
        sqlx::query(
            "UPDATE dbt.redeploy_schedules SET next_run_at = now() - interval '1 minute' \
             WHERE environment_id = $1",
        )
        .bind(self.env)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    async fn deployments(&self) -> Vec<(Uuid, String, Option<Uuid>)> {
        sqlx::query_as(
            "SELECT id, kind, requested_by FROM dbt.deployments \
              WHERE environment_id = $1 ORDER BY requested_at, id",
        )
        .bind(self.env)
        .fetch_all(&self.fx.db.pool)
        .await
        .unwrap()
    }

    async fn set_policy(&self, required: i32, freeze: Value) {
        let (s, b) = self
            .call(
                &self.admin,
                "PATCH",
                &format!("/environments/{}/promotion-policy", self.env),
                json!({"mode": "manual", "source_env": null,
                       "required_approvals": required, "allow_self_approval": false,
                       "wait_minutes": 0, "freeze_windows": freeze}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }

    async fn fail_last_deployment(&self, error: &str) {
        let dep: Uuid = sqlx::query_scalar(
            "SELECT last_deployment_id FROM dbt.redeploy_schedules WHERE environment_id = $1",
        )
        .bind(self.env)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE dbt.deployments SET status = 'failed', failed_phase = 'auditing', \
                error = $2, finished_at = now() WHERE id = $1",
        )
        .bind(dep)
        .bind(error)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn a_due_schedule_starts_nothing_while_dbt_is_off_and_is_not_caught_up() {
    let c = setup().await;
    let (s, b) = c.put_schedule(&c.admin, Ctx::daily(true)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    c.due_now().await;
    let before = c.deployments().await;

    c.fx.set_feature(false).await;
    let stats = redeploy_schedule_tick(&c.runner()).await;

    assert_eq!(stats.started, 0, "{stats:?}");
    assert_eq!(c.deployments().await, before, "nothing starts while off");
    let ahead: bool = sqlx::query_scalar(
        "SELECT next_run_at > now() AND claim_token IS NULL FROM dbt.redeploy_schedules \
          WHERE environment_id = $1",
    )
    .bind(c.env)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert!(ahead, "the schedule moved to its next tick");

    c.fx.set_feature(true).await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 0, "{stats:?}");
    assert_eq!(c.deployments().await, before, "nothing is caught up");
}

#[tokio::test]
async fn rule1_no_approval_needed_runs_at_once_and_starts_the_redeploy() {
    let c = setup().await;
    let (s, v) = c.put_schedule(&c.admin, Ctx::daily(true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "scheduled");
    assert!(v["schedule"]["next_run_at"].is_string());
    assert_eq!(v["schedule"]["needs_approval"], false);
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
    let deps = c.deployments().await;
    assert_eq!(deps.len(), 1, "{deps:?}");
    assert_eq!(deps[0].1, "redeploy");
    assert_eq!(deps[0].2, Some(c.admin.id));
    let dep: Value = sqlx::query_scalar(
        "SELECT to_jsonb(d) FROM (SELECT release_id, status, note FROM dbt.deployments WHERE id = $1) d",
    )
    .bind(deps[0].0)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(dep["release_id"], c.release.to_string());
    assert_eq!(dep["status"], "deploying");
}

#[tokio::test]
async fn rule1_approval_once_then_runs_start_and_lapses_on_edit_and_stricter_policy() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver = c.fx.member("ws_admin").await;
    let (s, v) = c.put_schedule(&c.admin, Ctx::daily(true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "waiting_approval");
    assert!(v["schedule"]["next_run_at"].is_null());
    // The owner cannot approve their own schedule.
    let (s, b) = c.approve(&c.admin).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "self_approval", "{b}");
    let (s, v) = c.approve(&approver).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "scheduled");
    assert_eq!(v["schedule"]["approval_lapsed"], false);
    // Runs after approval start by themselves.
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
    // Let the started deployment finish before editing the schedule.
    sqlx::query(
        "UPDATE dbt.deployments SET status = 'active', finished_at = now() \
          WHERE id = (SELECT last_deployment_id FROM dbt.redeploy_schedules WHERE environment_id = $1)",
    )
    .bind(c.env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let _ = redeploy_schedule_tick(&c.runner()).await;
    // Editing the form lapses the approval and records it.
    let (s, v) = c
        .put_schedule(
            &c.admin,
            json!({"cadence": "weekly", "hour": 3, "minute": 0, "weekday": 1,
                   "timezone": "Asia/Ho_Chi_Minh", "enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "waiting_approval");
    assert_eq!(v["schedule"]["approval_lapsed"], true);
    assert_eq!(v["schedule"]["approvals"], 0);
    // Approve the new form, then the policy getting stricter lapses it again.
    let (s, _) = c.approve(&approver).await;
    assert_eq!(s, StatusCode::OK);
    c.set_policy(2, json!([])).await;
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "waiting_approval");
    assert_eq!(v["schedule"]["approval_lapsed"], true);
    assert_eq!(v["schedule"]["approvals"], 0);
}

#[tokio::test]
async fn rule1_approval_lapses_on_rollback_as_well() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver = c.fx.member("ws_admin").await;
    let (s, r1) = c
        .call(
            &c.admin,
            "POST",
            "/releases",
            json!({"sha": "b".repeat(40)}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r1}");
    let r1: Uuid = r1["id"].as_str().unwrap().parse().unwrap();
    // r1 was run before (a superseded deployment with a published state).
    sqlx::query(
        "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, status, \
            required_approvals, wap) \
         VALUES ($1, $2, $3, 'promote', 'superseded', 0, \
            '{\"views_after\":{\"mart.orders\":\"mart__r1\"}}'::jsonb)",
    )
    .bind(c.project)
    .bind(c.env)
    .bind(r1)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let (s, _) = c.approve(&approver).await;
    assert_eq!(s, StatusCode::OK);
    // A rollback to r1 changes the environment's current release and lapses the approval.
    let (s, d) = c
        .call(
            &c.admin,
            "POST",
            &format!("/environments/{}/deployments", c.env),
            json!({"release_id": r1, "kind": "rollback", "confirm_adopt": true}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    let repo = egret_dbt::ReleaseRepo::new(c.fx.db.clone());
    repo.finish_wap(
        c.project,
        dep,
        &["mart__r1".to_string()],
        &[("mart.orders".to_string(), "mart__r1".to_string())],
    )
    .await
    .unwrap();
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "waiting_approval", "{v}");
    assert_eq!(v["schedule"]["approval_lapsed"], true, "{v}");
    assert_eq!(v["schedule"]["approvals"], 0);
    assert!(v["schedule"]["next_run_at"].is_null());
}

#[tokio::test]
async fn rule2_a_refused_run_is_recorded_with_its_reason_and_the_schedule_stays_on() {
    let c = setup().await;
    c.set_policy(
        0,
        json!([{"cron": "* * * * *", "duration_minutes": 120, "tz": "UTC"}]),
    )
    .await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.refused, 1, "{stats:?}");
    assert!(c.deployments().await.is_empty(), "no deployment started");
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["last_status"], "refused", "{v}");
    assert_eq!(
        v["schedule"]["last_message"],
        "Refused: the environment is in a freeze window."
    );
    assert_eq!(v["schedule"]["enabled"], true);
    assert!(v["schedule"]["next_run_at"].is_string());
    // Freeze lifts: the next due run goes ahead.
    c.set_policy(0, json!([])).await;
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
    assert_eq!(c.deployments().await.len(), 1);
}

#[tokio::test]
async fn rule3_owner_check_pauses_and_someone_who_may_deploy_takes_it_over() {
    let c = setup().await;
    let owner = c.fx.member("ws_admin").await;
    let (s, v) = c.put_schedule(&owner, Ctx::daily(true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(owner.id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.paused, 1, "{stats:?}");
    assert!(c.deployments().await.is_empty());
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "paused", "{v}");
    assert!(v["schedule"]["paused_reason"]
        .as_str()
        .unwrap()
        .starts_with("Paused: the owner can no longer deploy"));
    assert!(v["schedule"]["next_run_at"].is_null());
    assert_eq!(v["schedule"]["enabled"], true);
    // Someone who may deploy takes it over; the pause is cleared and it runs again.
    let (s, v) = c
        .call(
            &c.admin,
            "POST",
            &format!("/environments/{}/redeploy-schedule/take-over", c.env),
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "scheduled", "{v}");
    assert!(v["schedule"]["paused_reason"].is_null());
    assert_eq!(v["schedule"]["owner"], c.admin.id.to_string());
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
}

#[tokio::test]
async fn rule4_one_open_deployment_skips_without_queueing_and_a_late_run_is_skipped() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    // An open deployment in the environment.
    let open: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, status, \
            required_approvals) \
         VALUES ($1, $2, $3, 'promote', 'deploying', 0) RETURNING id",
    )
    .bind(c.project)
    .bind(c.env)
    .bind(c.release)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.skipped, 1, "{stats:?}");
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["last_status"], "skipped", "{v}");
    assert!(v["schedule"]["last_message"]
        .as_str()
        .unwrap()
        .contains("another deployment is running in this environment"));
    let deps = c.deployments().await;
    assert_eq!(
        deps.len(),
        1,
        "the open deployment is the only one: {deps:?}"
    );
    sqlx::query(
        "UPDATE dbt.deployments SET status = 'cancelled', finished_at = now(), \
        error = 'cancelled', failed_phase = NULL WHERE id = $1",
    )
    .bind(open)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    // More than 30 minutes late after downtime: skipped, not run late.
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET next_run_at = now() - interval '31 minutes' \
         WHERE environment_id = $1",
    )
    .bind(c.env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.skipped, 1, "{stats:?}");
    let v = c.get_schedule().await;
    assert_eq!(
        v["schedule"]["last_message"],
        "Skipped: it was more than 30 minutes late after downtime."
    );
    assert_eq!(c.deployments().await.len(), 1, "the late run made nothing");
    assert_eq!(v["schedule"]["enabled"], true);
}

#[tokio::test]
async fn rule4_two_replicas_start_a_due_run_once() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.due_now().await;
    let a = c.runner();
    let b = c.runner();
    let (sa, sb) = tokio::join!(redeploy_schedule_tick(&a), redeploy_schedule_tick(&b));
    assert_eq!(sa.started + sb.started, 1, "{sa:?} {sb:?}");
    assert_eq!(c.deployments().await.len(), 1);
}

#[tokio::test]
async fn rule5_failure_mails_once_stays_on_and_three_in_a_row_is_shown() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    for round in 1..=3 {
        c.due_now().await;
        let stats = redeploy_schedule_tick(&c.runner()).await;
        assert_eq!(stats.started, 1, "round {round}: {stats:?}");
        c.fail_last_deployment("audit_failed").await;
        let stats = redeploy_schedule_tick(&c.runner()).await;
        assert_eq!(stats.failed, 1, "round {round}: {stats:?}");
        assert_eq!(stats.mailed, 1, "round {round}: {stats:?}");
        // A second pass over the same failure does not mail again.
        let stats = redeploy_schedule_tick(&c.runner()).await;
        assert_eq!(stats.mailed, 0, "round {round}: {stats:?}");
        assert_eq!(c.mail.sent.lock().unwrap().len(), round);
        let v = c.get_schedule().await;
        assert_eq!(v["schedule"]["last_status"], "failed", "{v}");
        assert_eq!(v["schedule"]["consecutive_failures"], round);
        assert_eq!(v["schedule"]["enabled"], true);
        assert!(
            v["schedule"]["next_run_at"].is_string(),
            "next run at its time"
        );
        assert_eq!(
            v["schedule"]["last_message"],
            "The audit failed; readers kept the previous data."
        );
    }
    assert_eq!(c.mail.sent.lock().unwrap().len(), 3);
    let sent = c.mail.sent.lock().unwrap()[0].clone();
    assert_eq!(sent.workspace, c.fx.ws.0);
    assert_eq!(sent.owner, c.admin.id);
    assert_eq!(sent.environment, c.env);
    assert_eq!(sent.name, "qa");
    assert!(sent.reason.contains("The audit failed"));
    // Readers still see the release that was current before the failed reruns.
    let current: Option<Uuid> =
        sqlx::query_scalar("SELECT release_id FROM dbt.environments WHERE id = $1")
            .bind(c.env)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(current, Some(c.release));
}

#[tokio::test]
async fn rule8_the_view_reports_the_last_build_duration() {
    let c = setup().await;
    let dep: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, status, \
            required_approvals, started_at, finished_at) \
         VALUES ($1, $2, $3, 'redeploy', 'failed', 0, now() - interval '125 seconds', now()) \
         RETURNING id",
    )
    .bind(c.project)
    .bind(c.env)
    .bind(c.release)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    let v = c.get_schedule().await;
    assert!(v["schedule"].is_null(), "empty before a schedule is set");
    assert_eq!(v["last_build_seconds"], 125);
    let _ = dep;
    // The view also reports the duration before saving the schedule.
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let v = c.get_schedule().await;
    assert_eq!(v["last_build_seconds"], 125, "{v}");
}

#[tokio::test]
async fn a_run_at_the_moment_of_the_lapse_does_not_start_with_the_stale_approval() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let (s, _) = c.approve(&approver).await;
    assert_eq!(s, StatusCode::OK);
    c.due_now().await;
    // A deployment/rollback transaction holds the project lock while it changes the release.
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM dbt.projects WHERE id = $1 FOR UPDATE")
        .bind(c.project)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
         VALUES ($1, 99, $2, '1.10', 'manual') RETURNING id",
    )
    .bind(c.project)
    .bind("f".repeat(40))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let runner = c.runner();
    let tick = tokio::spawn(async move { redeploy_schedule_tick(&runner).await });
    tokio::time::sleep(Duration::from_millis(250)).await;
    sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
        .bind(c.env)
        .bind(other)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let stats = tick.await.unwrap();
    assert_eq!(stats.started, 0, "{stats:?}");
    assert!(
        c.deployments().await.is_empty(),
        "no run with the lapsed approval"
    );
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "waiting_approval", "{v}");
    assert_eq!(v["schedule"]["approval_lapsed"], true, "{v}");
}

#[tokio::test]
async fn schedule_validation_and_ownership_rules() {
    let c = setup().await;
    let (s, b) = c
        .put_schedule(
            &c.admin,
            json!({"cadence": "weekly", "hour": 2, "minute": 0, "timezone": "UTC",
                   "enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let (s, b) = c
        .put_schedule(
            &c.admin,
            json!({"cadence": "daily", "hour": 2, "minute": 30, "timezone": "Mars/Base",
                   "enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let (s, _) = c.put_schedule(&c.admin, Ctx::daily(true)).await;
    assert_eq!(s, StatusCode::OK);
    let other = c.fx.member("ws_admin").await;
    let (s, b) = c.put_schedule(&other, Ctx::daily(false)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "schedule_not_owner", "{b}");
    // Off stops runs; on resumes at the next firing.
    let (s, v) = c.put_schedule(&c.admin, Ctx::daily(false)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "off");
    assert!(v["schedule"]["next_run_at"].is_null());
    // Hourly is valid and stores its cron.
    let (s, v) = c
        .put_schedule(
            &c.admin,
            json!({"cadence": "hourly", "hour": null, "minute": 15, "weekday": null,
                   "timezone": "UTC", "enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let cron: String =
        sqlx::query_scalar("SELECT cron FROM dbt.redeploy_schedules WHERE environment_id = $1")
            .bind(c.env)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(cron, "15 * * * *");
}

#[tokio::test]
async fn rule1_approval_lapses_on_a_new_deployment_as_well() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let (s, _) = c.approve(&approver).await;
    assert_eq!(s, StatusCode::OK);
    let (s, r2) = c
        .call(
            &c.admin,
            "POST",
            "/releases",
            json!({"sha": "b".repeat(40)}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r2}");
    let r2: Uuid = r2["id"].as_str().unwrap().parse().unwrap();
    let (s, d) = c
        .call(
            &c.admin,
            "POST",
            &format!("/environments/{}/deployments", c.env),
            json!({"release_id": r2, "kind": "promote", "confirm_adopt": true}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    let (s, b) = c
        .call(
            &approver,
            "POST",
            &format!("/deployments/{dep}/approve"),
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["status"], "deploying", "{b}");
    let repo = egret_dbt::ReleaseRepo::new(c.fx.db.clone());
    let (_, notes) = repo
        .finish_wap(
            c.project,
            dep,
            &["mart__r2".to_string()],
            &[("mart.orders".to_string(), "mart__r2".to_string())],
        )
        .await
        .unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n.action == "dbt_redeploy_schedule:lapse"),
        "{notes:?}"
    );
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "waiting_approval", "{v}");
    assert_eq!(v["schedule"]["approval_lapsed"], true, "{v}");
    assert!(v["schedule"]["next_run_at"].is_null());
}

#[tokio::test]
async fn rule2_wap_off_is_refused_and_recorded_without_switching_the_schedule_off() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let (s, _) = c
        .call(
            &c.admin,
            "PUT",
            &format!("/environments/{}/wap", c.env),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.refused, 1, "{stats:?}");
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["last_status"], "refused", "{v}");
    assert_eq!(
        v["schedule"]["last_message"],
        "Refused: this environment does not use safe publish."
    );
    assert_eq!(v["schedule"]["enabled"], true);
    assert!(v["schedule"]["next_run_at"].is_string());
    assert!(c.deployments().await.is_empty());
}

#[tokio::test]
async fn rule3_environment_access_that_excludes_the_owner_pauses_the_schedule() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let other = c.fx.member("ws_admin").await;
    sqlx::query(
        "INSERT INTO dbt.environment_access \
            (environment_id, project_id, principal_kind, principal_id, can_request, can_approve, can_rollback) \
         VALUES ($1, $3, 'user', $2, false, false, false)",
    )
    .bind(c.env)
    .bind(other.id.to_string())
    .bind(c.project)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.paused, 1, "{stats:?}");
    assert!(c.deployments().await.is_empty());
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "paused", "{v}");
    assert!(v["schedule"]["paused_reason"]
        .as_str()
        .unwrap()
        .contains("can no longer deploy"));
}

#[tokio::test]
async fn a_long_running_build_is_not_taken_for_lost_by_the_schedule_loop() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
    let dep = c.deployments().await[0].0;
    // The build has run for hours (a heartbeat keeps the worker alive; the schedule loop does
    // not look at elapsed time at all).
    sqlx::query(
        "UPDATE dbt.deployments SET started_at = now() - interval '5 hours', \
            phase = 'writing', status = 'deploying', updated_at = now() - interval '2 hours' \
          WHERE id = $1",
    )
    .bind(dep)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.skipped, 1, "{stats:?}");
    assert_eq!(
        c.deployments().await.len(),
        1,
        "no second run and no failure"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM dbt.deployments WHERE id = $1")
        .bind(dep)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(status, "deploying", "the long build is left alone");
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "running", "{v}");
    assert_eq!(v["schedule"]["last_status"], "running", "{v}");
    assert_eq!(v["schedule"]["enabled"], true);
    assert!(v["schedule"]["last_message"]
        .as_str()
        .unwrap()
        .contains("another deployment is running"));
    assert!(v["schedule"]["next_run_at"].is_string());
    // A failed deployment later is still reconciled normally.
    c.fail_last_deployment("audit_failed").await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.failed, 1, "{stats:?}");
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "failed", "{v}");
}

// ── approvals belong to one release and one form ────────────────────────────

#[tokio::test]
async fn a_partial_approval_does_not_carry_over_to_another_release() {
    let c = setup().await;
    c.set_policy(2, json!([])).await;
    let a = c.fx.member("ws_admin").await;
    let b = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let (s, v) = c.approve(&a).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["approvals"], 1);
    c.switch_release('b').await;
    let (s, v) = c.approve(&b).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["schedule"]["approvals"], 1,
        "A never saw this release: {v}"
    );
    assert_eq!(v["schedule"]["state"], "waiting_approval", "{v}");
    assert!(v["schedule"]["next_run_at"].is_null(), "{v}");
}

#[tokio::test]
async fn publishing_another_release_clears_a_partial_approval() {
    let c = setup().await;
    c.set_policy(2, json!([])).await;
    let a = c.fx.member("ws_admin").await;
    let b = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let (s, v) = c.approve(&a).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let r2 = c.new_release('b').await;
    let (s, d) = c
        .call(
            &c.admin,
            "POST",
            &format!("/environments/{}/deployments", c.env),
            json!({"release_id": r2, "kind": "promote", "confirm_adopt": true}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    for who in [&a, &b] {
        let (s, body) = c
            .call(
                who,
                "POST",
                &format!("/deployments/{dep}/approve"),
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{body}");
    }
    egret_dbt::ReleaseRepo::new(c.fx.db.clone())
        .finish_wap(
            c.project,
            dep,
            &["mart__r2".to_string()],
            &[("mart.orders".to_string(), "mart__r2".to_string())],
        )
        .await
        .unwrap();
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["approvals"], 0, "{v}");
    assert_eq!(v["schedule"]["approval_lapsed"], true, "{v}");
}

#[tokio::test]
async fn a_stricter_policy_or_an_edit_clears_a_partial_approval() {
    let c = setup().await;
    c.set_policy(2, json!([])).await;
    let a = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.approve(&a).await;
    c.set_policy(3, json!([])).await;
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["approvals"], 0, "stricter policy: {v}");
    c.approve(&a).await;
    let (s, v) = c
        .put_schedule(
            &c.admin,
            json!({"cadence": "hourly", "hour": null, "minute": 15, "weekday": null,
                   "timezone": "UTC", "enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["approvals"], 0, "edit: {v}");
}

#[tokio::test]
async fn approving_what_has_changed_since_it_was_shown_is_refused() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let daily = c.seen().await;
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["release_id"], c.release.to_string(), "{v}");
    let (s, v) = c
        .put_schedule(
            &c.admin,
            json!({"cadence": "hourly", "hour": null, "minute": 15, "weekday": null,
                   "timezone": "UTC", "enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, b) = c.approve_seen(&approver, daily).await;
    assert_eq!(s, StatusCode::CONFLICT, "another form: {b}");
    assert_eq!(b["code"], "schedule_changed", "{b}");
    let hourly = c.seen().await;
    c.switch_release('b').await;
    let (s, b) = c.approve_seen(&approver, hourly).await;
    assert_eq!(s, StatusCode::CONFLICT, "another release: {b}");
    assert_eq!(b["code"], "schedule_changed", "{b}");
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["approvals"], 0, "{v}");
    let (s, b) = c.approve_seen(&approver, json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "nothing seen: {b}");
    let (s, v) = c.approve(&approver).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "scheduled", "{v}");
}

// ── take-over ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn take_over_drops_the_new_owners_own_approval() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver = c.fx.member("ws_admin").await;
    let owner = c.fx.member("ws_admin").await;
    c.put_schedule(&owner, Ctx::daily(true)).await;
    c.approve(&approver).await;
    c.disable(&owner).await;
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.paused, 1, "{stats:?}");
    let (s, v) = c.take_over(&approver).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["approvals"], 0, "{v}");
    assert_eq!(v["schedule"]["state"], "waiting_approval", "{v}");
    assert_eq!(v["schedule"]["approval_lapsed"], true, "{v}");
    assert!(v["schedule"]["next_run_at"].is_null(), "{v}");
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 0, "{stats:?}");
    assert!(c.deployments().await.is_empty());
}

#[tokio::test]
async fn take_over_keeps_the_other_approvals_and_recounts() {
    let c = setup().await;
    c.set_policy(2, json!([])).await;
    let a = c.fx.member("ws_admin").await;
    let b = c.fx.member("ws_admin").await;
    let owner = c.fx.member("ws_admin").await;
    c.put_schedule(&owner, Ctx::daily(true)).await;
    c.approve(&a).await;
    c.approve(&b).await;
    c.disable(&owner).await;
    let (s, v) = c.take_over(&a).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["approvals"], 1, "{v}");
    assert_eq!(v["schedule"]["state"], "waiting_approval", "{v}");
}

#[tokio::test]
async fn only_a_paused_schedule_or_one_whose_owner_lost_the_right_is_taken_over() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let owner = c.fx.member("ws_admin").await;
    c.put_schedule(&owner, Ctx::daily(true)).await;
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["take_over_open"], false, "{v}");
    let (s, b) = c.take_over(&c.admin).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "schedule_not_paused", "{b}");
    // Waiting for approval, so the loop never reaches it to pause it.
    c.disable(&owner).await;
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["take_over_open"], true, "{v}");
    let (s, v) = c.take_over(&c.admin).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["owner"], c.admin.id.to_string());
    assert_eq!(v["schedule"]["take_over_open"], false, "{v}");
}

// ── policy, switching off, claims ───────────────────────────────────────────

#[tokio::test]
async fn lowering_the_policy_gives_a_waiting_schedule_its_next_run() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.set_policy(0, json!([])).await;
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "scheduled", "{v}");
    assert!(v["schedule"]["next_run_at"].is_string(), "{v}");
}

#[tokio::test]
async fn lowering_the_policy_to_the_approvals_already_given_completes_it() {
    let c = setup().await;
    c.set_policy(2, json!([])).await;
    let a = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.approve(&a).await;
    c.set_policy(1, json!([])).await;
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "scheduled", "{v}");
    assert!(v["schedule"]["next_run_at"].is_string(), "{v}");
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
}

#[tokio::test]
async fn a_new_release_keeps_the_next_run_where_no_approval_is_needed() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let a = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.approve(&a).await;
    c.set_policy(0, json!([])).await;
    let r2 = c.new_release('b').await;
    let (s, d) = c
        .call(
            &c.admin,
            "POST",
            &format!("/environments/{}/deployments", c.env),
            json!({"release_id": r2, "kind": "promote", "confirm_adopt": true}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    egret_dbt::ReleaseRepo::new(c.fx.db.clone())
        .finish_wap(
            c.project,
            dep,
            &["mart__r2".to_string()],
            &[("mart.orders".to_string(), "mart__r2".to_string())],
        )
        .await
        .unwrap();
    let v = c.get_schedule().await;
    assert_eq!(v["schedule"]["state"], "scheduled", "{v}");
    assert!(v["schedule"]["next_run_at"].is_string(), "{v}");
}

#[tokio::test]
async fn switching_off_works_without_safe_publish_or_a_current_release() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    let (s, _) = c
        .call(
            &c.admin,
            "PUT",
            &format!("/environments/{}/wap", c.env),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = c.put_schedule(&c.admin, Ctx::daily(false)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["schedule"]["state"], "off", "{v}");
    sqlx::query("UPDATE dbt.environments SET release_id = NULL WHERE id = $1")
        .bind(c.env)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, v) = c.put_schedule(&c.admin, Ctx::daily(false)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // Switching it on again still needs safe publish.
    let (s, b) = c.put_schedule(&c.admin, Ctx::daily(true)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_not_enabled", "{b}");
    // The list says there is a schedule, so the screen keeps the way to it.
    let (s, envs) = c.call(&c.admin, "GET", "/environments", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{envs}");
    assert_eq!(envs[0]["has_redeploy_schedule"], true, "{envs}");
}

#[tokio::test]
async fn a_claimed_run_does_not_start_after_an_edit_moved_it() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.due_now().await;
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM dbt.projects WHERE id = $1 FOR UPDATE")
        .bind(c.project)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let runner = c.runner();
    let tick = tokio::spawn(async move { redeploy_schedule_tick(&runner).await });
    // Wait for the claim, which the tick takes before it asks for the project lock.
    for _ in 0..1500 {
        let claimed: bool = sqlx::query_scalar(
            "SELECT claim_token IS NOT NULL FROM dbt.redeploy_schedules WHERE environment_id = $1",
        )
        .bind(c.env)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
        if claimed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET next_run_at = now() + interval '20 hours' \
          WHERE environment_id = $1",
    )
    .bind(c.env)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let stats = tick.await.unwrap();
    assert_eq!(stats.started, 0, "{stats:?}");
    assert!(c.deployments().await.is_empty());
    let claimed: bool = sqlx::query_scalar(
        "SELECT claim_token IS NOT NULL FROM dbt.redeploy_schedules WHERE environment_id = $1",
    )
    .bind(c.env)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert!(!claimed, "the claim is given back");
}

/// Decided behaviour: an approval counts when it was given, as for a deployment.
#[tokio::test]
async fn an_approval_from_a_person_disabled_since_still_counts() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver = c.fx.member("ws_admin").await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.approve(&approver).await;
    c.disable(&approver).await;
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
}

#[tokio::test]
async fn the_deployment_says_which_approval_it_ran_on() {
    let c = setup().await;
    c.set_policy(1, json!([])).await;
    let approver =
        c.fx.member_with_email("ws_admin", "ada.approver@example.test")
            .await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.approve(&approver).await;
    let name: String = sqlx::query_scalar(
        "SELECT COALESCE(NULLIF(name, ''), email::text) FROM users WHERE id = $1",
    )
    .bind(approver.id)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    c.due_now().await;
    let stats = redeploy_schedule_tick(&c.runner()).await;
    assert_eq!(stats.started, 1, "{stats:?}");
    let note: String = sqlx::query_scalar("SELECT note FROM dbt.deployments WHERE id = $1")
        .bind(c.deployments().await[0].0)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    let today = chrono::Utc::now().format("%Y-%m-%d");
    assert_eq!(
        note,
        format!("Scheduled run. Schedule approved by {name} on {today} (UTC).")
    );
}

#[tokio::test]
async fn a_failed_publish_that_left_views_behind_does_not_say_readers_kept_the_data() {
    let c = setup().await;
    c.put_schedule(&c.admin, Ctx::daily(true)).await;
    c.due_now().await;
    redeploy_schedule_tick(&c.runner()).await;
    sqlx::query(
        "UPDATE dbt.deployments SET wap = wap || \
           '{\"events\":[{\"kind\":\"revert_failed\",\"detail\":\"mart.orders\"}]}'::jsonb \
          WHERE environment_id = $1",
    )
    .bind(c.env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.fail_last_deployment("publish_failed").await;
    redeploy_schedule_tick(&c.runner()).await;
    let v = c.get_schedule().await;
    assert_eq!(
        v["schedule"]["last_message"],
        "Publishing the views failed and not every view could be put back; open the deployment.",
        "{v}"
    );
}
