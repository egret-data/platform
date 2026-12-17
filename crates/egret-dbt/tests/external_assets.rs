//! External assets (G2): the data model (migration 0300), the permission and the publish API.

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
async fn a_condition_trigger_starts_one_run_per_partition_and_rows_without_snapshot_are_not_covered(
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
    // Rows without a snapshot (from before the migration) are not covered: each insert stands.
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

// ── The API (Task 3) ────────────────────────────────────────────────────────────────────────

use egret_audit::AuditEvent;
use egret_dbt::{AssetPublishHook, AssetPublishOutcome, AssetPublished};
use std::sync::{Arc, Mutex};

/// Stands in for the trigger evaluator Task 4 writes: records every event, notes whether the
/// partition was already stored when it was called, and starts a run the way the evaluator must,
/// through the dedupe index. The run is already `success` so only that index (not the older
/// one-active-run-per-partition index) can refuse the second.
struct Recorder {
    pool: sqlx::PgPool,
    release: Uuid,
    events: Mutex<Vec<(AssetPublished, bool)>>,
    start_runs: bool,
}

#[async_trait::async_trait]
impl AssetPublishHook for Recorder {
    async fn published(&self, e: &AssetPublished) -> AssetPublishOutcome {
        let stored: bool = match sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.asset_partitions WHERE environment_id = $1 \
               AND asset = $2 AND partition_key = $3 AND published_by = $4)",
        )
        .bind(e.environment_id)
        .bind(&e.asset)
        .bind(&e.partition_key)
        .bind(e.published_by)
        .fetch_one(&self.pool)
        .await
        {
            Ok(stored) => stored,
            Err(why) => {
                return AssetPublishOutcome {
                    started_runs: Vec::new(),
                    error: Some(why.to_string()),
                };
            }
        };
        self.events.lock().unwrap().push((e.clone(), stored));
        if !self.start_runs {
            return AssetPublishOutcome::default();
        }
        let id: Option<Uuid> = match sqlx::query_scalar(
            "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, partition_key, \
                 release_id, status, triggered_kind, triggered_asset, triggered_condition) \
             VALUES ($1, $2, 'etl', $3, $4, 'success', 'asset', $5, '{}'::jsonb) \
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(e.project_id)
        .bind(e.environment_id)
        .bind(&e.partition_key)
        .bind(self.release)
        .bind(&e.asset)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(id) => id,
            Err(why) => {
                return AssetPublishOutcome {
                    started_runs: Vec::new(),
                    error: Some(why.to_string()),
                };
            }
        };
        AssetPublishOutcome {
            started_runs: id.into_iter().collect(),
            error: None,
        }
    }
}

impl W {
    fn recorder(&self, start_runs: bool) -> Arc<Recorder> {
        let r = Arc::new(Recorder {
            pool: self.fx.db.pool.clone(),
            release: self.release,
            events: Mutex::new(Vec::new()),
            start_runs,
        });
        assert!(
            self.fx.state.asset_hook.set(r.clone()).is_ok(),
            "hook set once"
        );
        r
    }

    async fn api(&self, method: &str, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(method, rest, Some(who), true, &body.to_string())
            .await
    }

    async fn declare_api(&self, name: &str) {
        let (s, b) = self
            .api(
                "POST",
                &format!("/projects/{}/external-assets", self.project),
                &self.admin,
                json!({"name": name, "description": "d"}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }

    async fn publish(&self, who: &User, name: &str, body: Value) -> (StatusCode, Value) {
        self.publish_in(who, self.project, self.staging, name, body)
            .await
    }

    async fn publish_in(
        &self,
        who: &User,
        project: Uuid,
        env: Uuid,
        name: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        self.api(
            "POST",
            &format!("/projects/{project}/environments/{env}/assets/{name}/publish"),
            who,
            body,
        )
        .await
    }

    async fn rows(&self, asset: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM dbt.asset_partitions WHERE asset = $1 AND project_id = $2",
        )
        .bind(asset)
        .bind(self.project)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap()
    }
}

fn code(b: &Value) -> &str {
    b["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn declare_list_and_delete_with_the_name_rules() {
    let w = world().await;
    let base = format!("/projects/{}/external-assets", w.project);
    let (s, b) = w
        .api(
            "POST",
            &base,
            &w.admin,
            json!({"name": "ext.sales_raw", "description": "Daily extract"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["name"], "ext.sales_raw");
    assert_eq!(b["description"], "Daily extract");
    assert!(b["last_published_at"].is_null());
    // A second one with the same name, and the same name in a pipeline-style spelling.
    let (s, b) = w
        .api("POST", &base, &w.admin, json!({"name": "ext.sales_raw"}))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "asset_exists"), "{b}");
    let too_long = format!("ext.{}", "a".repeat(128));
    for bad in [
        "ext.",
        "ext",
        "Ext.a",
        "ext.Sales",
        "marts.orders",
        "ext..a",
        "ext.a b",
        too_long.as_str(),
    ] {
        let (s, b) = w.api("POST", &base, &w.admin, json!({"name": bad})).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "asset_name_invalid"),
            "{bad}: {b}"
        );
    }
    let longest = format!("ext.{}", "a".repeat(127));
    w.declare_api(&longest).await;
    let (s, b) = w
        .api(
            "POST",
            &base,
            &w.admin,
            json!({"name": "ext.d", "description": "x".repeat(501)}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let (s, b) = w.fx.send("GET", &base, Some(&w.admin), true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let names: Vec<&str> = b["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    let mut expect = vec!["ext.sales_raw", longest.as_str()];
    expect.sort();
    assert_eq!(names, expect);
    // Delete: gone, 404 the second time, audited.
    let del = format!("{base}/ext.sales_raw");
    let (s, _) = w.fx.send("DELETE", &del, Some(&w.admin), true).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, b) = w.fx.send("DELETE", &del, Some(&w.admin), true).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "asset_unknown"),
        "{b}"
    );
    let actions: Vec<String> =
        w.fx.drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                AuditEvent::Mutation { action, .. } => Some(action),
                _ => None,
            })
            .collect();
    for a in ["dbt.external_asset.create", "dbt.external_asset.delete"] {
        assert!(actions.iter().any(|x| x == a), "{a} in {actions:?}");
    }
}

#[tokio::test]
async fn deleting_an_asset_removes_what_was_published_for_it() {
    let w = world().await;
    w.declare_api("ext.a").await;
    let (s, _) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "2026-12-16"}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(w.rows("ext.a").await, 1);
    let (s, _) =
        w.fx.send(
            "DELETE",
            &format!("/projects/{}/external-assets/ext.a", w.project),
            Some(&w.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(w.rows("ext.a").await, 0);
    // And the name can be declared again, with no history.
    w.declare_api("ext.a").await;
    assert_eq!(w.rows("ext.a").await, 0);
}

#[tokio::test]
async fn publish_stores_the_partition_then_calls_the_evaluator_and_lists_it() {
    let w = world().await;
    let hook = w.recorder(false);
    w.declare_api("ext.sales_raw").await;
    let (s, b) = w
        .publish(
            &w.admin,
            "ext.sales_raw",
            json!({"partition_key": "2026-12-16"}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["asset"], "ext.sales_raw");
    assert_eq!(b["partition_key"], "2026-12-16");
    assert_eq!(b["started_runs"], json!([]));
    assert!(b["published_at"].is_string());
    let events = hook.events.lock().unwrap().clone();
    assert_eq!(events.len(), 1, "the evaluator ran once");
    let (e, stored) = &events[0];
    assert!(stored, "the partition was stored before the evaluator ran");
    assert_eq!(
        (
            e.project_id,
            e.environment_id,
            e.asset.as_str(),
            e.partition_key.as_str(),
            e.published_by
        ),
        (
            w.project,
            w.staging,
            "ext.sales_raw",
            "2026-12-16",
            w.admin.id
        )
    );
    // History: who published, no run.
    let (s, h) =
        w.fx.send(
            "GET",
            &format!(
                "/projects/{}/environments/{}/assets/ext.sales_raw/partitions",
                w.project, w.staging
            ),
            Some(&w.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{h}");
    let items = h["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["partition_key"], "2026-12-16");
    assert_eq!(items[0]["published_by"], w.admin.id.to_string());
    assert!(items[0]["run_id"].is_null());
    // The list says when it was last published.
    let (_, l) =
        w.fx.send(
            "GET",
            &format!("/projects/{}/external-assets", w.project),
            Some(&w.admin),
            true,
        )
        .await;
    assert!(l["items"][0]["last_published_at"].is_string(), "{l}");
    let actions: Vec<String> =
        w.fx.drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                AuditEvent::Mutation { action, .. } => Some(action),
                _ => None,
            })
            .collect();
    assert!(
        actions.iter().any(|a| a == "dbt.asset.publish"),
        "{actions:?}"
    );
}

#[tokio::test]
async fn the_evaluators_runs_are_reported_and_a_failing_evaluator_does_not_undo_the_publish() {
    struct Failing;
    #[async_trait::async_trait]
    impl AssetPublishHook for Failing {
        async fn published(&self, _: &AssetPublished) -> AssetPublishOutcome {
            AssetPublishOutcome {
                started_runs: Vec::new(),
                error: Some("boom".into()),
            }
        }
    }
    let w = world().await;
    w.declare_api("ext.a").await;
    assert!(w.fx.state.asset_hook.set(Arc::new(Failing)).is_ok());
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "k"}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"], json!([]));
    assert_eq!(w.rows("ext.a").await, 1, "the publication stands");
}

#[tokio::test]
async fn a_failing_listener_keeps_the_runs_healthy_listeners_started() {
    struct Partial {
        run: Uuid,
    }
    #[async_trait::async_trait]
    impl AssetPublishHook for Partial {
        async fn published(&self, _: &AssetPublished) -> AssetPublishOutcome {
            AssetPublishOutcome {
                started_runs: vec![self.run],
                error: Some("broken_listener: boom".into()),
            }
        }
    }
    let w = world().await;
    w.declare_api("ext.a").await;
    let run = w.asset_run("k", None).await.unwrap();
    assert!(w.fx.state.asset_hook.set(Arc::new(Partial { run })).is_ok());
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "k"}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"], json!([run.to_string()]));
    assert_eq!(w.rows("ext.a").await, 1, "the publication stands");
}

#[tokio::test]
async fn publishing_again_is_idempotent_and_moves_the_publisher() {
    let w = world().await;
    let editor = w.fx.member("ws_editor").await;
    w.declare_api("ext.a").await;
    let first = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "p"}))
        .await;
    assert_eq!(first.0, StatusCode::ACCEPTED, "{}", first.1);
    // A run claims the partition, as a pipeline would.
    let run = w.asset_run("p", None).await.unwrap();
    sqlx::query(
        "UPDATE dbt.asset_partitions SET run_id = $1 WHERE asset = 'ext.a' AND project_id = $2",
    )
    .bind(run)
    .bind(w.project)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let second = w
        .publish(&editor, "ext.a", json!({"partition_key": "p"}))
        .await;
    assert_eq!(second.0, StatusCode::ACCEPTED, "{}", second.1);
    assert_eq!(w.rows("ext.a").await, 1);
    let (by, run_id, at): (Option<Uuid>, Option<Uuid>, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT published_by, run_id, published_at FROM dbt.asset_partitions WHERE asset = 'ext.a' AND project_id = $1",
    )
    .bind(w.project)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(by, Some(editor.id), "the last publisher is recorded");
    assert_eq!(
        run_id, None,
        "an external republish detaches the partition from a run"
    );
    assert!(
        second.1["published_at"].as_str().unwrap() >= first.1["published_at"].as_str().unwrap()
    );
    assert_eq!(
        at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)[..19],
        second.1["published_at"].as_str().unwrap()[..19]
    );
}

#[tokio::test]
async fn publishing_needs_the_permission_and_dbt_read() {
    let w = world().await;
    let hook = w.recorder(false);
    w.declare_api("ext.a").await;
    let body = json!({"partition_key": "p"});
    let viewer = w.fx.member("ws_viewer").await;
    let noread = w.fx.member(&common::noread_role("dbt:asset:publish")).await;
    let manager = w.fx.member("dbt_manager_only").await;
    for (who, label) in [
        (&viewer, "viewer"),
        (&noread, "no dbt:read"),
        (&manager, "dbt:manage only"),
    ] {
        let (s, b) = w.publish(who, "ext.a", body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{label}: {b}");
    }
    let anonymous =
        w.fx.send_json(
            "POST",
            &format!(
                "/projects/{}/environments/{}/assets/ext.a/publish",
                w.project, w.staging
            ),
            None,
            true,
            &body.to_string(),
        )
        .await;
    assert!(
        matches!(
            anonymous.0,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ),
        "{}",
        anonymous.0
    );
    assert_eq!(w.rows("ext.a").await, 0, "a refused publish writes nothing");
    assert!(hook.events.lock().unwrap().is_empty(), "and calls nothing");
    // The grant alone (with dbt:read), the editor default and the admin default are enough.
    let granted = w.fx.member(&common::only_role("dbt:asset:publish")).await;
    let editor = w.fx.member("ws_editor").await;
    for (who, label) in [
        (&granted, "grant"),
        (&editor, "ws_editor"),
        (&w.admin, "ws_admin"),
    ] {
        let (s, b) = w.publish(who, "ext.a", body.clone()).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{label}: {b}");
    }
}

#[tokio::test]
async fn declaring_and_deleting_need_manage_and_the_history_needs_run_read() {
    let w = world().await;
    let granted = w.fx.member(&common::only_role("dbt:asset:publish")).await;
    let editor = w.fx.member("ws_editor").await;
    let base = format!("/projects/{}/external-assets", w.project);
    for who in [&granted, &editor] {
        let (s, _) = w.api("POST", &base, who, json!({"name": "ext.x"})).await;
        // The editor role has no dbt:manage: publishing is not declaring.
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) =
            w.fx.send("DELETE", &format!("{base}/ext.x"), Some(who), true)
                .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }
    w.declare_api("ext.x").await;
    let hist = format!(
        "/projects/{}/environments/{}/assets/ext.x/partitions",
        w.project, w.staging
    );
    let (s, _) = w.fx.send("GET", &hist, Some(&granted), true).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "dbt:run:read is needed for the history"
    );
    let reader = w.fx.member(&common::only_role("dbt:run:read")).await;
    let (s, _) = w.fx.send("GET", &hist, Some(&reader), true).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn another_workspaces_project_and_a_foreign_environment_are_404() {
    let w = world().await;
    let other = world().await; // its own workspace, project and environment
    other.declare_api("ext.theirs").await;
    w.declare_api("ext.mine").await;
    let hook = w.recorder(false);
    let body = json!({"partition_key": "p"});
    // Their project in my workspace's route, with my admin.
    let (s, b) = w
        .publish_in(
            &w.admin,
            other.project,
            other.staging,
            "ext.theirs",
            body.clone(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    // My project but their environment.
    let (s, b) = w
        .publish_in(&w.admin, w.project, other.staging, "ext.mine", body.clone())
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    // Their project's list, declare, delete and history.
    let theirs = format!("/projects/{}/external-assets", other.project);
    let (s, _) = w.fx.send("GET", &theirs, Some(&w.admin), true).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = w
        .api("POST", &theirs, &w.admin, json!({"name": "ext.new"}))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) =
        w.fx.send(
            "DELETE",
            &format!("{theirs}/ext.theirs"),
            Some(&w.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) =
        w.fx.send(
            "GET",
            &format!(
                "/projects/{}/environments/{}/assets/ext.theirs/partitions",
                other.project, other.staging
            ),
            Some(&w.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The same answers for a project that does not exist at all (no existence leak).
    let (s, _) = w
        .publish_in(&w.admin, Uuid::new_v4(), Uuid::new_v4(), "ext.mine", body)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.asset_partitions WHERE asset IN ('ext.theirs', 'ext.mine')",
    )
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 0, "nothing was written");
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.external_assets WHERE project_id = $1")
            .bind(other.project)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(left, 1, "their declaration is untouched");
    assert!(hook.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_dbt_asset_is_409_and_an_undeclared_or_misspelled_external_one_is_404() {
    let w = world().await;
    w.declare_api("ext.a").await;
    let body = json!({"partition_key": "p"});
    let (s, b) = w.publish(&w.admin, "marts.orders", body.clone()).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "asset_not_external"),
        "{b}"
    );
    for name in ["ext.nope", "ext.A", "ext.", "ext.a "] {
        let (s, b) = w
            .publish(&w.admin, &name.replace(' ', "%20"), body.clone())
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "asset_unknown"),
            "{name}: {b}"
        );
    }
    // Declared in another project of the same workspace is still unknown here.
    assert_eq!(w.rows("ext.nope").await + w.rows("marts.orders").await, 0);
}

#[tokio::test]
async fn partition_keys_unpartitioned_long_unicode_and_refused() {
    let w = world().await;
    w.declare_api("ext.a").await;
    // No key: the asset has no partitions, stored as ''. A key on an asset whose consumers are not
    // partitioned is stored as given: the asset is not tied to a pipeline.
    let (s, b) = w.publish(&w.admin, "ext.a", json!({})).await;
    assert_eq!(
        (s, b["partition_key"].as_str()),
        (StatusCode::ACCEPTED, Some("")),
        "{b}"
    );
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": null}))
        .await;
    assert_eq!(
        (s, b["partition_key"].as_str()),
        (StatusCode::ACCEPTED, Some("")),
        "{b}"
    );
    assert_eq!(w.rows("ext.a").await, 1, "no key twice is one partition");
    let (s, _) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "2026-12-16"}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(w.rows("ext.a").await, 2);
    // 200 characters pass, even when each is several bytes; 201 do not.
    let long = "é".repeat(200);
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": long}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "a".repeat(201)}))
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "partition_key_invalid"),
        "{b}"
    );
    // Unicode comes back as it went in.
    let uni = "日本語/ключ 🚀";
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": uni}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let (_, h) =
        w.fx.send(
            "GET",
            &format!(
                "/projects/{}/environments/{}/assets/ext.a/partitions?limit=500",
                w.project, w.staging
            ),
            Some(&w.admin),
            true,
        )
        .await;
    let keys: Vec<&str> = h["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["partition_key"].as_str().unwrap())
        .collect();
    assert!(
        keys.contains(&uni) && keys.contains(&long.as_str()),
        "{keys:?}"
    );
    // Control characters, including NUL (which Postgres text cannot hold), are 422, never 500.
    for bad in ["a\nb", "a\u{0}b", "\t", "a\u{7f}"] {
        let (s, b) = w
            .publish(&w.admin, "ext.a", json!({"partition_key": bad}))
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "partition_key_invalid"),
            "{bad:?}: {b}"
        );
    }
    assert_eq!(
        w.rows("ext.a").await,
        4,
        "'', 2026-12-16, the long one and the unicode one"
    );
    // `limit` bounds the history; the newest first.
    let (_, h) =
        w.fx.send(
            "GET",
            &format!(
                "/projects/{}/environments/{}/assets/ext.a/partitions?limit=1",
                w.project, w.staging
            ),
            Some(&w.admin),
            true,
        )
        .await;
    assert_eq!(h["items"].as_array().unwrap().len(), 1);
    assert_eq!(h["items"][0]["partition_key"], uni);
}

/// Two publishers of the same partition at the same moment, on separate tasks and pool
/// connections: one row, both answer 202, and the run the publication completes is started once
/// (the dedupe index is what refuses the second).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_concurrent_publishes_of_one_partition_make_one_row_and_one_run() {
    let w = Arc::new(world().await);
    let hook = w.recorder(true);
    w.declare_api("ext.a").await;
    let editor = Arc::new(w.fx.member("ws_editor").await);
    let rounds = 25;
    for i in 0..rounds {
        let key = format!("2026-12-{:02}", i + 1);
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut tasks = Vec::new();
        for who_is_editor in [false, true] {
            let (w, editor, barrier, key) =
                (w.clone(), editor.clone(), barrier.clone(), key.clone());
            tasks.push(tokio::spawn(async move {
                let who = if who_is_editor { &*editor } else { &w.admin };
                barrier.wait().await;
                w.publish(who, "ext.a", json!({"partition_key": key})).await
            }));
        }
        let mut started = 0;
        for t in tasks {
            let (s, b) = t.await.unwrap();
            assert_eq!(s, StatusCode::ACCEPTED, "round {i}: {b}");
            started += b["started_runs"].as_array().unwrap().len();
        }
        assert_eq!(
            started, 1,
            "round {i}: exactly one publication started the run"
        );
        let rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.asset_partitions WHERE asset = 'ext.a' AND partition_key = $1 AND project_id = $2",
        )
        .bind(&key)
        .bind(w.project)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
        assert_eq!(rows, 1, "round {i}: one row");
        let runs: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.job_runs WHERE triggered_kind = 'asset' AND partition_key = $1 AND project_id = $2",
        )
        .bind(&key)
        .bind(w.project)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
        assert_eq!(runs, 1, "round {i}: one run");
    }
    assert_eq!(
        hook.events.lock().unwrap().len(),
        rounds * 2,
        "the evaluator ran for each publication"
    );
}

#[tokio::test]
async fn history_of_a_foreign_environment_is_404() {
    let w = world().await;
    let other = world().await;
    w.declare_api("ext.mine").await;
    let (s, b) =
        w.fx.send(
            "GET",
            &format!(
                "/projects/{}/environments/{}/assets/ext.mine/partitions",
                w.project, other.staging
            ),
            Some(&w.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn publish_after_delete_is_404_and_writes_no_partition() {
    let w = world().await;
    w.declare_api("ext.a").await;
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "p"}))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let (s, b) =
        w.fx.send(
            "DELETE",
            &format!("/projects/{}/external-assets/ext.a", w.project),
            Some(&w.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    assert_eq!(w.rows("ext.a").await, 0);
    let (s, b) = w
        .publish(&w.admin, "ext.a", json!({"partition_key": "p"}))
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "asset_unknown"),
        "{b}"
    );
    assert_eq!(w.rows("ext.a").await, 0);
}

#[tokio::test]
async fn validate_resolves_declared_external_assets_in_step_and_trigger_conditions() {
    let w = world().await;
    w.declare_api("ext.a").await;
    let yaml = "\
name: etl
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      any:
        - asset: ext.a
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      condition:
        all:
          - asset: marts.orders
          - asset: ext.a
";
    let path = format!("/projects/{}/pipelines/validate", w.project);
    let (s, b) = w.api("POST", &path, &w.admin, json!({"yaml": yaml})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["valid"], true, "{b}");

    let bad = yaml.replace("ext.a", "ext.b");
    let (s, b) = w.api("POST", &path, &w.admin, json!({"yaml": bad})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["valid"], false, "{b}");
    let mut found: Vec<(String, String)> = b["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["code"].as_str().unwrap().to_string(),
                e["path"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            (
                "asset_unknown".to_string(),
                "steps[0].params.condition.all[1]".to_string()
            ),
            (
                "asset_unknown".to_string(),
                "triggers[0].condition.any[0]".to_string()
            ),
        ]
    );
}

#[tokio::test]
async fn validate_splits_an_empty_trigger_from_an_empty_condition_node() {
    let w = world().await;
    let path = format!("/projects/{}/pipelines/validate", w.project);
    let trigger_empty = "\
name: etl
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
steps:
  - id: a
    type: dbt.build
";
    let (s, b) = w
        .api("POST", &path, &w.admin, json!({"yaml": trigger_empty}))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["valid"], false, "{b}");
    assert_eq!(b["errors"][0]["code"], "asset_trigger_empty", "{b}");
    assert_eq!(b["errors"][0]["path"], "triggers[0].condition");

    let condition_empty = trigger_empty.replace(
        "  - kind: asset",
        "  - kind: asset\n    condition:\n      all: []",
    );
    let (s, b) = w
        .api("POST", &path, &w.admin, json!({"yaml": condition_empty}))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["valid"], false, "{b}");
    assert_eq!(b["errors"][0]["code"], "asset_condition_empty", "{b}");
    assert_eq!(b["errors"][0]["path"], "triggers[0].condition");
}

#[tokio::test]
async fn the_publish_insert_checks_the_declaration_in_the_same_statement() {
    let w = world().await;
    w.declare_api("ext.a").await;
    sqlx::query("DELETE FROM dbt.external_assets WHERE project_id = $1 AND name = 'ext.a'")
        .bind(w.project)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let repo = egret_dbt::external_asset_store::ExternalAssetRepo::new(w.fx.db.clone());
    let got = repo
        .publish(w.staging, w.project, "ext.a", "p", w.admin.id)
        .await
        .unwrap();
    assert_eq!(got, None, "an undeclared asset publishes nothing");
    assert_eq!(w.rows("ext.a").await, 0);
}
