//! `DbtAlerts` (the `DbtAlertPort`) on a real Postgres: each condition, the scopes, the workspace
//! boundary and the warnings of `check`.

mod common;

use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::Asia::Bangkok;
use common::{engine, Fixture};
use egret_automation_api::{
    DbtAlertCondition, DbtAlertDeadline, DbtAlertKind, DbtAlertScope, DbtAlertScopeKind,
};
use egret_dbt::DbtAlerts;
use egret_dbt_api::{DbtAlertPort, DbtAlertPortError};
use serde_json::json;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const A: &str = "model.shop.a";
const B: &str = "model.shop.b";

struct Ctx {
    fx: Fixture,
    port: DbtAlerts,
    project: Uuid,
    env: Uuid,
    release: Uuid,
}

async fn project(fx: &Fixture, ws: Uuid, name: &str) -> (Uuid, Uuid, Uuid) {
    let eng = engine(fx, ws, "trino", None, 1).await;
    let p: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         VALUES ($1,$2,'https://example.com/r.git',$3,'dev') RETURNING id",
    )
    .bind(ws)
    .bind(name)
    .bind(eng)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let rel: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
         VALUES ($1,1,$2,'1.9','manual') RETURNING id",
    )
    .bind(p)
    .bind("a".repeat(40))
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let env: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.environments (project_id, name, deployment_type, git_ref, target_catalog, \
         target_schema, dbt_version, run_as_principal, release_id) \
         VALUES ($1,'prod','production','','c','s','1.9','svc',$2) RETURNING id",
    )
    .bind(p)
    .bind(rel)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    (p, env, rel)
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    let (project, env, release) = project(&fx, fx.ws.0, "Shop").await;
    let manifest = json!({
        "nodes": {A: {"tags": ["core"]}, B: {"tags": []}},
        "sources": {}
    });
    sqlx::query(
        "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3)",
    )
    .bind(project)
    .bind(release)
    .bind(serde_json::to_vec(&manifest).unwrap())
    .execute(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.release_pipelines \
         (release_id, project_id, name, path, blob_sha, source_yaml, spec) \
         VALUES ($1,$2,'nightly','p.yml','x','',$3)",
    )
    .bind(release)
    .bind(project)
    .bind(json!({"name": "nightly", "triggers": [], "steps": []}))
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let port = DbtAlerts::new(fx.db.clone());
    Ctx {
        fx,
        port,
        project,
        env,
        release,
    }
}

impl Ctx {
    fn cond(
        &self,
        kind: DbtAlertKind,
        scope: DbtAlertScopeKind,
        v: Option<&str>,
    ) -> DbtAlertCondition {
        DbtAlertCondition {
            kind,
            project_id: self.project,
            environment_id: self.env,
            scope: DbtAlertScope {
                kind: scope,
                value: v.map(str::to_string),
            },
            threshold_pct: None,
            deadline: None,
            send_resolved: true,
        }
    }

    async fn run_model(
        &self,
        run: Uuid,
        id: &str,
        status: &str,
        pipeline: Option<&str>,
        day: i32,
        dur: f64,
    ) {
        sqlx::query(
            "INSERT INTO dbt.run_models (run_id, unique_id, project_id, environment_id, release_id, name, \
             resource_type, status, finished_at, duration_s, pipeline) \
             VALUES ($1,$2,$3,$4,$5,$2,'model',$6, now() - make_interval(days => $7), $8, $9)",
        )
        .bind(run)
        .bind(id)
        .bind(self.project)
        .bind(self.env)
        .bind(self.release)
        .bind(status)
        .bind(day)
        .bind(dur)
        .bind(pipeline)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    async fn node_state(&self, id: &str, status: &str, run: Uuid) {
        sqlx::query(
            "INSERT INTO dbt.node_state (environment_id, project_id, unique_id, resource_type, \
             last_run_id, last_status, last_finished_at) VALUES ($1,$2,$3,'model',$4,$5,now())",
        )
        .bind(self.env)
        .bind(self.project)
        .bind(id)
        .bind(run)
        .bind(status)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    async fn freshness(&self, id: &str, status: &str) {
        sqlx::query(
            "INSERT INTO dbt.freshness_state (environment_id, project_id, unique_id, name, resource_type, \
             status, checked_at) VALUES ($1,$2,$3,$3,'source',$4,now())",
        )
        .bind(self.env)
        .bind(self.project)
        .bind(id)
        .bind(status)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    async fn n(&self, c: &DbtAlertCondition) -> usize {
        self.port
            .measure(self.fx.ws.0, c)
            .await
            .unwrap()
            .incidents
            .len()
    }

    fn deadline_cond(&self, pipeline: &str, finish_by: &str, tz: &str) -> DbtAlertCondition {
        let mut c = self.cond(
            DbtAlertKind::DeadlineMissed,
            DbtAlertScopeKind::Pipeline,
            Some(pipeline),
        );
        c.deadline = Some(DbtAlertDeadline {
            finish_by: finish_by.into(),
            timezone: tz.into(),
        });
        c
    }

    async fn set_triggers(&self, pipeline: &str, triggers: Vec<serde_json::Value>) {
        let spec = json!({"name": pipeline, "triggers": triggers, "steps": []});
        sqlx::query(
            "UPDATE dbt.release_pipelines SET spec = $1 \
             WHERE project_id = $2 AND release_id = $3 AND name = $4",
        )
        .bind(spec)
        .bind(self.project)
        .bind(self.release)
        .bind(pipeline)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    async fn job_run(
        &self,
        pipeline: &str,
        status: &str,
        finished_at: Option<DateTime<Utc>>,
        backfill_id: Option<Uuid>,
    ) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO dbt.job_runs \
             (id, project_id, environment_id, pipeline_name, status, triggered_kind, \
              queued_at, started_at, finished_at, backfill_id) \
             VALUES ($1,$2,$3,$4,$5,'schedule',now(),now(),$6,$7)",
        )
        .bind(id)
        .bind(self.project)
        .bind(self.env)
        .bind(pipeline)
        .bind(status)
        .bind(finished_at)
        .bind(backfill_id)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        id
    }
}

fn bkk(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Bangkok
        .with_ymd_and_hms(y, mo, d, h, mi, 0)
        .unwrap()
        .with_timezone(&Utc)
}

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

#[tokio::test]
async fn a_project_of_another_workspace_is_not_found() {
    let c = setup().await;
    let other = Fixture::new().await;
    let cond = c.cond(DbtAlertKind::NodeFailed, DbtAlertScopeKind::Project, None);
    // The same ids asked for from the other workspace.
    let e = c.port.measure(other.ws.0, &cond).await.unwrap_err();
    assert!(matches!(e, DbtAlertPortError::ProjectNotFound), "{e}");
    let e = c.port.check(other.ws.0, &cond).await.unwrap_err();
    assert!(matches!(e, DbtAlertPortError::ProjectNotFound), "{e}");
    // An environment of another project of the same workspace is not found either.
    let (_, env2, _) = project(&c.fx, c.fx.ws.0, "Other").await;
    let mut mixed = cond.clone();
    mixed.environment_id = env2;
    assert!(matches!(
        c.port.measure(c.fx.ws.0, &mixed).await.unwrap_err(),
        DbtAlertPortError::ProjectNotFound
    ));
}

#[tokio::test]
async fn node_failed_counts_failing_nodes_by_scope() {
    let c = setup().await;
    let run = Uuid::new_v4();
    c.run_model(run, A, "error", Some("nightly"), 0, 1.0).await;
    c.node_state(A, "error", run).await;
    c.node_state(B, "success", run).await;
    let all = c.cond(DbtAlertKind::NodeFailed, DbtAlertScopeKind::Project, None);
    let m = c.port.measure(c.fx.ws.0, &all).await.unwrap();
    assert_eq!(m.value, 1.0);
    assert_eq!(m.environment, "prod");
    assert_eq!(m.incidents[0].key, A);
    assert!(
        m.incidents[0].path.contains(&run.to_string()),
        "{}",
        m.incidents[0].path
    );
    assert_eq!(
        c.n(&c.cond(DbtAlertKind::NodeFailed, DbtAlertScopeKind::Node, Some(A)))
            .await,
        1
    );
    assert_eq!(
        c.n(&c.cond(DbtAlertKind::NodeFailed, DbtAlertScopeKind::Node, Some(B)))
            .await,
        0
    );
    assert_eq!(
        c.n(&c.cond(
            DbtAlertKind::NodeFailed,
            DbtAlertScopeKind::Tag,
            Some("core")
        ))
        .await,
        1
    );
    assert_eq!(
        c.n(&c.cond(
            DbtAlertKind::NodeFailed,
            DbtAlertScopeKind::Tag,
            Some("none")
        ))
        .await,
        0
    );
    assert_eq!(
        c.n(&c.cond(
            DbtAlertKind::NodeFailed,
            DbtAlertScopeKind::Pipeline,
            Some("nightly")
        ))
        .await,
        1
    );
    assert_eq!(
        c.n(&c.cond(
            DbtAlertKind::NodeFailed,
            DbtAlertScopeKind::Pipeline,
            Some("other")
        ))
        .await,
        0
    );
}

#[tokio::test]
async fn node_failed_is_zero_once_the_node_recovers() {
    let c = setup().await;
    c.node_state(A, "success", Uuid::new_v4()).await;
    assert_eq!(
        c.n(&c.cond(DbtAlertKind::NodeFailed, DbtAlertScopeKind::Project, None))
            .await,
        0
    );
}

#[tokio::test]
async fn freshness_error_and_warn_differ() {
    let c = setup().await;
    c.freshness("source.shop.raw.e", "error").await;
    c.freshness("source.shop.raw.w", "warn").await;
    c.freshness("source.shop.raw.f", "fresh").await;
    let err = c.cond(
        DbtAlertKind::FreshnessError,
        DbtAlertScopeKind::Project,
        None,
    );
    let warn = c.cond(
        DbtAlertKind::FreshnessWarn,
        DbtAlertScopeKind::Project,
        None,
    );
    // Each alert counts its own level: the source past the error limit is not also a warning.
    assert_eq!(c.n(&err).await, 1);
    assert_eq!(c.n(&warn).await, 1);
    let w = c.port.measure(c.fx.ws.0, &warn).await.unwrap();
    assert_eq!(w.incidents[0].key, "source.shop.raw.w");
    // The incident points at the source's catalog page, on its Freshness tab.
    assert_eq!(
        w.incidents[0].path,
        format!(
            "/catalog/{}/source.shop.raw.w?env={}&tab=freshness",
            c.project, c.env
        )
    );
    let one = c.cond(
        DbtAlertKind::FreshnessWarn,
        DbtAlertScopeKind::Node,
        Some("source.shop.raw.w"),
    );
    assert_eq!(c.n(&one).await, 1);
}

#[tokio::test]
async fn pipeline_failed_looks_at_the_newest_run_of_each_pipeline() {
    let c = setup().await;
    let old = Uuid::new_v4();
    c.run_model(old, A, "error", Some("nightly"), 2, 1.0).await;
    let cond = c.cond(
        DbtAlertKind::PipelineFailed,
        DbtAlertScopeKind::Pipeline,
        Some("nightly"),
    );
    assert_eq!(c.n(&cond).await, 1);
    // A newer clean run closes it.
    c.run_model(Uuid::new_v4(), A, "success", Some("nightly"), 0, 1.0)
        .await;
    assert_eq!(c.n(&cond).await, 0);
    assert_eq!(
        c.n(&c.cond(
            DbtAlertKind::PipelineFailed,
            DbtAlertScopeKind::Project,
            None
        ))
        .await,
        0
    );
}

#[tokio::test]
async fn build_time_above_compares_today_with_the_14_day_median() {
    let c = setup().await;
    for d in 1..=5 {
        c.run_model(Uuid::new_v4(), A, "success", None, d, 100.0)
            .await;
    }
    let mut cond = c.cond(
        DbtAlertKind::BuildTimeAbove,
        DbtAlertScopeKind::Project,
        None,
    );
    cond.threshold_pct = Some(50);
    // Today 120 s against a median of 100 s: +20 %, under 50 %.
    c.run_model(Uuid::new_v4(), A, "success", None, 0, 120.0)
        .await;
    assert_eq!(c.n(&cond).await, 0);
    // Another 100 s today: 220 s, +120 %.
    c.run_model(Uuid::new_v4(), B, "success", None, 0, 100.0)
        .await;
    assert_eq!(c.n(&cond).await, 1);
    // Without a threshold the condition is refused.
    cond.threshold_pct = None;
    assert!(matches!(
        c.port.measure(c.fx.ws.0, &cond).await.unwrap_err(),
        DbtAlertPortError::Invalid(_)
    ));
}

#[tokio::test]
async fn build_time_above_needs_a_baseline() {
    let c = setup().await;
    let mut cond = c.cond(
        DbtAlertKind::BuildTimeAbove,
        DbtAlertScopeKind::Project,
        None,
    );
    cond.threshold_pct = Some(10);
    c.run_model(Uuid::new_v4(), A, "success", None, 0, 500.0)
        .await;
    assert_eq!(c.n(&cond).await, 0);
}

#[tokio::test]
async fn check_warns_about_scopes_missing_from_the_release_without_failing() {
    let c = setup().await;
    let w = |k, v| c.cond(DbtAlertKind::NodeFailed, k, Some(v));
    let ok = c
        .port
        .check(c.fx.ws.0, &w(DbtAlertScopeKind::Node, A))
        .await
        .unwrap();
    assert!(ok.is_empty(), "{ok:?}");
    assert_eq!(
        c.port
            .check(c.fx.ws.0, &w(DbtAlertScopeKind::Node, "model.shop.gone"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        c.port
            .check(c.fx.ws.0, &w(DbtAlertScopeKind::Tag, "nope"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(c
        .port
        .check(c.fx.ws.0, &w(DbtAlertScopeKind::Tag, "core"))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        c.port
            .check(c.fx.ws.0, &w(DbtAlertScopeKind::Pipeline, "ghost"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(c
        .port
        .check(c.fx.ws.0, &w(DbtAlertScopeKind::Pipeline, "nightly"))
        .await
        .unwrap()
        .is_empty());
}

// ── deadline_missed (G5 Task 3) ─────────────────────────────────────────────

#[tokio::test]
async fn deadline_missed_is_zero_before_the_deadline() {
    let c = setup().await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 5, 59))
        .await
        .unwrap();
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn deadline_missed_with_no_run_reports_the_exact_incident() {
    let c = setup().await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    let incident = &got[0];
    assert_eq!(incident.key, "nightly:2026-12-15");
    assert_eq!(
        incident.title,
        "pipeline nightly did not finish by 06:00 (Asia/Bangkok) on 2026-12-15"
    );
    assert_eq!(incident.path, format!("/runs/{}", c.project));
    assert_eq!(incident.since, Some(utc(2026, 12, 14, 23, 0)));
}

#[tokio::test]
async fn deadline_missed_is_resolved_by_a_success_before_the_deadline() {
    let c = setup().await;
    c.job_run("nightly", "success", Some(bkk(2026, 12, 15, 5, 0)), None)
        .await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn deadline_missed_a_late_success_resolves_it() {
    let c = setup().await;
    c.job_run("nightly", "success", Some(bkk(2026, 12, 15, 6, 30)), None)
        .await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 7, 0))
        .await
        .unwrap();
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn deadline_missed_ignores_a_backfill_success() {
    let c = setup().await;
    c.job_run(
        "nightly",
        "success",
        Some(bkk(2026, 12, 15, 5, 0)),
        Some(Uuid::new_v4()),
    )
    .await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
}

#[tokio::test]
async fn deadline_missed_ignores_error_and_cancelled_runs() {
    let c = setup().await;
    c.job_run("nightly", "error", Some(bkk(2026, 12, 15, 5, 0)), None)
        .await;
    c.job_run("nightly", "cancelled", Some(bkk(2026, 12, 15, 5, 30)), None)
        .await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
}

#[tokio::test]
async fn deadline_missed_does_not_fire_for_a_paused_pipeline() {
    let c = setup().await;
    sqlx::query(
        "INSERT INTO dbt.pipeline_env_state (environment_id, project_id, pipeline, paused) \
         VALUES ($1,$2,'nightly',true)",
    )
    .bind(c.env)
    .bind(c.project)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let now = bkk(2026, 12, 15, 6, 30);
    let paused = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, now)
        .await
        .unwrap();
    assert!(paused.is_empty(), "{paused:?}");
    // An explicit false row means running again.
    sqlx::query(
        "UPDATE dbt.pipeline_env_state SET paused = false \
         WHERE environment_id = $1 AND pipeline = 'nightly'",
    )
    .bind(c.env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let running = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, now)
        .await
        .unwrap();
    assert_eq!(running.len(), 1);
}

#[tokio::test]
async fn deadline_missed_respects_the_schedule_weekday() {
    let c = setup().await;
    c.set_triggers(
        "nightly",
        vec![json!({
            "kind": "schedule",
            "cron": "0 5 * * 1-5",
            "timezone": "Asia/Bangkok"
        })],
    )
    .await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    // Saturday 2026-12-19: the weekday schedule does not fire today.
    let saturday = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 19, 7, 0))
        .await
        .unwrap();
    assert!(saturday.is_empty(), "{saturday:?}");
    // Friday 2026-12-18: it does.
    let friday = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 18, 7, 0))
        .await
        .unwrap();
    assert_eq!(friday.len(), 1);
}

#[tokio::test]
async fn deadline_missed_does_not_count_yesterdays_success() {
    let c = setup().await;
    // 23:50 on Dec 14 in Bangkok, before the local day start (17:00 UTC).
    c.job_run("nightly", "success", Some(bkk(2026, 12, 14, 23, 50)), None)
        .await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].key, "nightly:2026-12-15");
}

#[tokio::test]
async fn deadline_missed_uses_the_deadline_timezone_near_midnight() {
    let c = setup().await;
    let cond = c.deadline_cond("nightly", "00:15", "Asia/Bangkok");
    // 00:30 on Dec 16 in Bangkok is 17:30 UTC on Dec 15.
    let now = utc(2026, 12, 15, 17, 30);
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, now)
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].key, "nightly:2026-12-16");
    assert_eq!(
        got[0].title,
        "pipeline nightly did not finish by 00:15 (Asia/Bangkok) on 2026-12-16"
    );
    assert_eq!(got[0].since, Some(utc(2026, 12, 15, 17, 15)));
}

#[tokio::test]
async fn deadline_missed_ignores_another_pipelines_success() {
    let c = setup().await;
    c.job_run("other", "success", Some(bkk(2026, 12, 15, 5, 0)), None)
        .await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
}

#[tokio::test]
async fn deadline_missed_does_not_leak_to_another_workspace() {
    let c = setup().await;
    let other = Fixture::new().await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let e = c
        .port
        .deadline_missed_at(other.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap_err();
    assert!(matches!(e, DbtAlertPortError::ProjectNotFound), "{e}");
}

#[tokio::test]
async fn deadline_missed_is_zero_when_the_pipeline_is_not_in_the_pinned_release() {
    let c = setup().await;
    let cond = c.deadline_cond("ghost", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert!(got.is_empty(), "{got:?}");
}

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> LogBuf {
        self.clone()
    }
}

fn captured_log() -> LogBuf {
    static LOG: std::sync::OnceLock<LogBuf> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let buf = LogBuf::default();
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_writer(buf.clone())
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .finish(),
        );
        buf
    })
    .clone()
}

#[tokio::test]
async fn deadline_missed_ignores_unparseable_schedule_and_warns() {
    let log_buf = captured_log();
    let c = setup().await;
    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let now = bkk(2026, 12, 15, 6, 30);

    c.set_triggers(
        "nightly",
        vec![json!({
            "kind": "schedule",
            "cron": "not a cron",
            "timezone": "Asia/Bangkok"
        })],
    )
    .await;
    let bad_cron = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, now)
        .await
        .unwrap();
    assert!(bad_cron.is_empty(), "{bad_cron:?}");

    c.set_triggers(
        "nightly",
        vec![json!({
            "kind": "schedule",
            "cron": "0 5 * * *",
            "timezone": "Mars/Base"
        })],
    )
    .await;
    let bad_tz = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, now)
        .await
        .unwrap();
    assert!(bad_tz.is_empty(), "{bad_tz:?}");

    let log = String::from_utf8(log_buf.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("pipeline=nightly"), "{log}");
    assert!(log.contains("not a cron"), "{log}");
    assert!(log.contains("Mars/Base"), "{log}");
}

#[tokio::test]
async fn deadline_missed_uses_only_the_pinned_releases_spec() {
    let c = setup().await;
    // The old release has a schedule that does not fire before the deadline. The
    // environment is pinned to a newer release with no schedule triggers, so the
    // pipeline is expected every day and the incident must be open.
    c.set_triggers(
        "nightly",
        vec![json!({
            "kind": "schedule",
            "cron": "0 7 * * *",
            "timezone": "UTC"
        })],
    )
    .await;
    let newer: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
         VALUES ($1,2,$2,'1.9','manual') RETURNING id",
    )
    .bind(c.project)
    .bind("b".repeat(40))
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.release_pipelines \
         (release_id, project_id, name, path, blob_sha, source_yaml, spec) \
         VALUES ($1,$2,'nightly','p.yml','y','',$3)",
    )
    .bind(newer)
    .bind(c.project)
    .bind(json!({"name": "nightly", "triggers": [], "steps": []}))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(newer)
        .bind(c.env)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();

    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
}

#[tokio::test]
async fn deadline_missed_does_not_count_a_success_in_another_environment() {
    let c = setup().await;
    let other_env: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.environments \
         (project_id, name, deployment_type, git_ref, target_catalog, target_schema, \
          dbt_version, run_as_principal, release_id) \
         VALUES ($1,'staging','staging','','c','s','1.9','svc',$2) RETURNING id",
    )
    .bind(c.project)
    .bind(c.release)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO dbt.job_runs \
         (id, project_id, environment_id, pipeline_name, status, triggered_kind, \
          queued_at, started_at, finished_at, backfill_id) \
         VALUES ($1,$2,$3,'nightly','success','schedule',now(),now(),$4,$5)",
    )
    .bind(id)
    .bind(c.project)
    .bind(other_env)
    .bind(Some(bkk(2026, 12, 15, 5, 30)))
    .bind(None::<Uuid>)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    let cond = c.deadline_cond("nightly", "06:00", "Asia/Bangkok");
    let got = c
        .port
        .deadline_missed_at(c.fx.ws.0, &cond, bkk(2026, 12, 15, 6, 30))
        .await
        .unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
}
