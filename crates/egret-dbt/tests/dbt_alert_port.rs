//! `DbtAlerts` (the `DbtAlertPort`) on a real Postgres: each condition, the scopes, the workspace
//! boundary and the warnings of `check`.

mod common;

use common::{engine, Fixture};
use egret_automation_api::{DbtAlertCondition, DbtAlertKind, DbtAlertScope, DbtAlertScopeKind};
use egret_dbt::DbtAlerts;
use egret_dbt_api::{DbtAlertPort, DbtAlertPortError};
use serde_json::json;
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
        "INSERT INTO dbt.release_pipelines (release_id, project_id, name, path, blob_sha, source_yaml) \
         VALUES ($1,$2,'nightly','p.yml','x','')",
    )
    .bind(release)
    .bind(project)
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
