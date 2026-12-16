//! External assets (G2): the data model (migration 0299), the permission and the publish API.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

const ETL: &str = "name: etl\nsteps:\n  - id: a\n    type: dbt.build\n";

struct W {
    fx: Fixture,
    admin: User,
    project: Uuid,
    staging: Uuid,
    release: Uuid,
}

async fn world() -> W {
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
    let sha = "b".repeat(40);
    set_pipelines(&sha, &[("etl.yml", ETL)]);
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
    let (s, e) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/environments"),
            Some(&admin),
            true,
            &json!({"name": "staging", "deployment_type": "staging",
                    "target_catalog": "analytics", "target_schema": "staging"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let staging: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(release)
        .bind(staging)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    W {
        fx,
        admin,
        project,
        staging,
        release,
    }
}

impl W {
    /// Insert straight into the table, as the API will once it checks the name itself.
    async fn declare(&self, name: &str) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO dbt.external_assets (project_id, name) VALUES ($1, $2)")
            .bind(self.project)
            .bind(name)
            .execute(&self.fx.db.pool)
            .await
            .map(|_| ())
    }

    /// A pipeline run started by an asset trigger.
    async fn asset_run(
        &self,
        partition: &str,
        condition: Option<Value>,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, partition_key, \
                 release_id, status, triggered_kind, triggered_asset, triggered_condition) \
             VALUES ($1, $2, 'etl', $3, $4, 'success', 'asset', 'ext.a', $5) RETURNING id",
        )
        .bind(self.project)
        .bind(self.staging)
        .bind(partition)
        .bind(self.release)
        .bind(condition)
        .fetch_one(&self.fx.db.pool)
        .await
    }
}

fn is_check_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "23514")
}

fn is_unique_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "23505")
}

#[tokio::test]
async fn the_name_check_takes_ext_names_and_nothing_else() {
    let w = world().await;
    // 4 + 127 = 131 characters is the longest the contract regex allows.
    let longest = format!("ext.{}", "a".repeat(127));
    let too_long = format!("ext.{}", "a".repeat(128));
    let c128 = format!("ext.{}", "a".repeat(124));
    for ok in [
        "ext.sales_raw",
        "ext.a",
        "ext._x",
        "ext.0day",
        "ext.a.b.c",
        "ext.trailing.",
        longest.as_str(),
        c128.as_str(),
    ] {
        w.declare(ok).await.unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    for bad in [
        "ext.",
        "ext",
        "ext.Sales",
        "EXT.sales",
        "sales_raw",
        "marts.orders",
        "ext..x",
        "ext..",
        "ext.a-b",
        "ext.a b",
        "ext.é",
        "ext.a\n",
        " ext.a",
        "ext.a\nb",
        too_long.as_str(),
    ] {
        let e = w.declare(bad).await.expect_err(bad);
        assert!(is_check_violation(&e), "{bad:?}: {e}");
    }
}

#[tokio::test]
async fn a_name_is_unique_per_project_and_deleting_the_project_deletes_the_declarations() {
    let w = world().await;
    w.declare("ext.a").await.unwrap();
    let e = w.declare("ext.a").await.expect_err("same project");
    assert!(is_unique_violation(&e), "{e}");
    sqlx::query("INSERT INTO dbt.asset_partitions (environment_id, project_id, asset, partition_key) VALUES ($1, $2, 'ext.a', '2026-12-16')")
        .bind(w.staging)
        .bind(w.project)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let (s, b) =
        w.fx.send(
            "DELETE",
            &format!("/projects/{}", w.project),
            Some(&w.admin),
            true,
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.external_assets WHERE project_id = $1")
            .bind(w.project)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(left, 0, "the project's declarations went with it");
    let parts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.asset_partitions WHERE project_id = $1")
            .bind(w.project)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(parts, 0, "and so did its published partitions");
}

#[tokio::test]
async fn partitions_published_by_a_pipeline_keep_published_by_null() {
    let w = world().await;
    // The insert `pipeline_assets::published` makes names no `published_by`.
    sqlx::query("INSERT INTO dbt.asset_partitions (environment_id, project_id, asset, partition_key) VALUES ($1, $2, 'marts.orders', '2026-12-16')")
        .bind(w.staging)
        .bind(w.project)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let by: Option<Uuid> =
        sqlx::query_scalar("SELECT published_by FROM dbt.asset_partitions WHERE asset = 'marts.orders' AND project_id = $1")
            .bind(w.project)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(by, None);
    let cond: Option<Value> = sqlx::query_scalar(
        "SELECT triggered_condition FROM dbt.job_runs WHERE project_id = $1 LIMIT 1",
    )
    .bind(w.project)
    .fetch_optional(&w.fx.db.pool)
    .await
    .unwrap()
    .flatten();
    assert_eq!(cond, None, "no run has a condition snapshot yet");
}

#[tokio::test]
async fn a_condition_trigger_starts_one_run_per_partition_and_the_single_asset_trigger_is_unchanged(
) {
    let w = world().await;
    let snap = json!({"satisfied": ["ext.a"]});
    w.asset_run("2026-12-16", Some(snap.clone())).await.unwrap();
    // The same partition again: the index refuses it.
    let e = w
        .asset_run("2026-12-16", Some(snap.clone()))
        .await
        .expect_err("dup");
    assert!(is_unique_violation(&e), "{e}");
    // Another partition is another run.
    w.asset_run("2026-12-17", Some(snap)).await.unwrap();
    // Runs without a snapshot (the single `asset:` trigger, and rows from before the migration)
    // are not covered: each publication still starts one.
    w.asset_run("2026-12-16", None).await.unwrap();
    w.asset_run("2026-12-16", None).await.unwrap();
}

#[tokio::test]
async fn the_permission_is_in_the_catalog_and_held_by_admin_and_editor_only() {
    let w = world().await;
    assert!(egret_core::rbac::PERMISSIONS
        .iter()
        .any(|p| p.key == "dbt:asset:publish"));
    let holders: Vec<String> = sqlx::query_scalar(
        "SELECT r.scope || ':' || r.name FROM role_permissions p JOIN roles r ON r.id = p.role_id \
         WHERE p.permission = 'dbt:asset:publish' AND r.name LIKE 'ws\\_%' ORDER BY 1",
    )
    .fetch_all(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(holders, ["workspace:ws_admin", "workspace:ws_editor"]);
}
