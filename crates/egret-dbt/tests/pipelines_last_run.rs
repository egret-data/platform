//! #1228: the Pipelines list reports the newest run of each pipeline in the requested environment.

mod common;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use common::{engine, set_pipelines, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

const DAILY: &str = "name: daily\nsteps:\n  - id: a\n    type: dbt.build\n";
const OTHER: &str = "name: other\nsteps:\n  - id: a\n    type: dbt.build\n";
const THIRD: &str = "name: third\nsteps:\n  - id: a\n    type: dbt.build\n";

struct W {
    fx: Fixture,
    admin: User,
    project: Uuid,
    release: Uuid,
    prod: Uuid,
    staging: Uuid,
}

async fn project_with_prod(
    fx: &Fixture,
    admin: &User,
    name: &str,
    sha: &str,
    files: &[(&str, &str)],
) -> (Uuid, Uuid, Uuid) {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(admin),
            true,
            &json!({"name": name, "repo_url": "https://git.example.test:1/acme/shop.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    set_pipelines(sha, files);
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/releases"),
            Some(admin),
            true,
            &json!({"sha": sha}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let prod = add_env(fx, admin, project, release, "prod", "production").await;
    (project, release, prod)
}

async fn add_env(
    fx: &Fixture,
    admin: &User,
    project: Uuid,
    release: Uuid,
    name: &str,
    kind: &str,
) -> Uuid {
    let (s, e) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/environments"),
            Some(admin),
            true,
            &json!({"name": name, "deployment_type": kind,
                    "target_catalog": "analytics", "target_schema": name})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(release)
        .bind(env)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    env
}

async fn world() -> W {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let sha = "c".repeat(40);
    let (project, release, prod) = project_with_prod(
        &fx,
        &admin,
        "Shop",
        &sha,
        &[
            ("daily.yml", DAILY),
            ("other.yml", OTHER),
            ("third.yml", THIRD),
        ],
    )
    .await;
    let staging = add_env(&fx, &admin, project, release, "staging", "staging").await;
    W {
        fx,
        admin,
        project,
        release,
        prod,
        staging,
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_run(
    fx: &Fixture,
    id: Uuid,
    project: Uuid,
    env: Uuid,
    release: Uuid,
    pipeline: &str,
    status: &str,
    queued_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    partition: Option<&str>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.job_runs (id, project_id, environment_id, pipeline_name, release_id, \
             status, triggered_kind, queued_at, finished_at, partition_key) \
         VALUES ($1, $2, $3, $4, $5, $6, 'user', $7, $8, $9) RETURNING id",
    )
    .bind(id)
    .bind(project)
    .bind(env)
    .bind(pipeline)
    .bind(release)
    .bind(status)
    .bind(queued_at)
    .bind(finished_at)
    .bind(partition)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap()
}

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

async fn list(w: &W, env: Option<Uuid>) -> Value {
    let path = match env {
        Some(env) => format!("/projects/{}/pipelines?env={env}", w.project),
        None => format!("/projects/{}/pipelines", w.project),
    };
    let (s, body) = w.fx.send_json("GET", &path, Some(&w.admin), true, "").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    body
}

fn item<'a>(page: &'a Value, name: &str) -> &'a Value {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap()
}

#[tokio::test]
async fn no_runs_gives_null_and_without_env_last_run_is_null() {
    let w = world().await;
    let run = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "success",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:01:00Z")),
        None,
    )
    .await;
    let page = list(&w, Some(w.prod)).await;
    assert_eq!(item(&page, "daily")["last_run"]["id"], run.to_string());
    assert!(
        item(&page, "other")["last_run"].is_null(),
        "a pipeline with no runs must have null last_run"
    );
    let all = list(&w, None).await;
    assert!(
        item(&all, "daily")["last_run"].is_null(),
        "without an env there is no environment to take a last run from"
    );
}

#[tokio::test]
async fn only_a_failed_run_is_reported_with_its_fields() {
    let w = world().await;
    let run = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "error",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:05:00Z")),
        Some("2026-12-15"),
    )
    .await;
    let page = list(&w, Some(w.prod)).await;
    let lr = &item(&page, "daily")["last_run"];
    assert_eq!(lr["id"], run.to_string());
    assert_eq!(lr["status"], "error");
    assert_eq!(lr["partition"], "2026-12-15");
    assert!(lr["finished_at"].is_string(), "finished_at: {lr}");
}

#[tokio::test]
async fn a_newer_running_or_queued_run_is_reported_over_an_older_finished_run() {
    let w = world().await;
    let old_daily = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "error",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:01:00Z")),
        None,
    )
    .await;
    let running = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "running",
        at("2026-12-15T11:00:00Z"),
        None,
        None,
    )
    .await;
    let _old_other = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "other",
        "success",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:01:00Z")),
        None,
    )
    .await;
    let queued = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "other",
        "queued",
        at("2026-12-15T11:00:00Z"),
        None,
        None,
    )
    .await;
    let page = list(&w, Some(w.prod)).await;
    let daily = &item(&page, "daily")["last_run"];
    assert_eq!(daily["id"], running.to_string());
    assert_eq!(daily["status"], "running");
    assert!(daily["finished_at"].is_null());
    assert_ne!(daily["id"], old_daily.to_string());
    let other = &item(&page, "other")["last_run"];
    assert_eq!(other["id"], queued.to_string());
    assert_eq!(other["status"], "queued");
    assert!(other["finished_at"].is_null());
}

#[tokio::test]
async fn same_pipeline_name_in_another_environment_does_not_mix() {
    let w = world().await;
    let prod_run = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "success",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:01:00Z")),
        None,
    )
    .await;
    let staging_run = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.staging,
        w.release,
        "daily",
        "error",
        at("2026-12-15T11:00:00Z"),
        Some(at("2026-12-15T11:01:00Z")),
        None,
    )
    .await;
    let prod = list(&w, Some(w.prod)).await;
    let lr = &item(&prod, "daily")["last_run"];
    assert_eq!(lr["id"], prod_run.to_string());
    assert_eq!(lr["status"], "success");
    let staging = list(&w, Some(w.staging)).await;
    let lr = &item(&staging, "daily")["last_run"];
    assert_eq!(lr["id"], staging_run.to_string());
    assert_eq!(lr["status"], "error");
}

#[tokio::test]
async fn same_pipeline_name_in_another_project_does_not_mix() {
    let w = world().await;
    let sha = "b".repeat(40);
    let (project2, release2, prod2) =
        project_with_prod(&w.fx, &w.admin, "Other", &sha, &[("daily.yml", DAILY)]).await;
    let run1 = insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "success",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:01:00Z")),
        None,
    )
    .await;
    let run2 = insert_run(
        &w.fx,
        Uuid::new_v4(),
        project2,
        prod2,
        release2,
        "daily",
        "error",
        at("2026-12-15T12:00:00Z"),
        Some(at("2026-12-15T12:01:00Z")),
        None,
    )
    .await;
    let page1 = list(&w, Some(w.prod)).await;
    assert_eq!(item(&page1, "daily")["last_run"]["id"], run1.to_string());
    let (s, page2) =
        w.fx.send_json(
            "GET",
            &format!("/projects/{project2}/pipelines?env={prod2}"),
            Some(&w.admin),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{page2}");
    assert_eq!(item(&page2, "daily")["last_run"]["id"], run2.to_string());
}

#[tokio::test]
async fn a_pipeline_in_another_workspace_with_the_same_name_does_not_leak() {
    let w = world().await;
    let ws_b = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
        .bind(ws_b)
        .bind(format!("lr-{}", ws_b.simple()))
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let eng = engine(&w.fx, ws_b, "trino", None, 1).await;
    let project_b: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         VALUES ($1, 'Shop', 'https://git.example.test:1/acme/b.git', $2, 'dev') RETURNING id",
    )
    .bind(ws_b)
    .bind(eng)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let release_b: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
         VALUES ($1, 1, $2, '1.10', 'manual') RETURNING id",
    )
    .bind(project_b)
    .bind("e".repeat(40))
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let env_b: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
             target_schema, dbt_version, run_as_principal, release_id) \
         VALUES ($1, 'prod', 'production', 'analytics', 'prod', '1.10', 'svc', $2) RETURNING id",
    )
    .bind(project_b)
    .bind(release_b)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    insert_run(
        &w.fx,
        Uuid::new_v4(),
        project_b,
        env_b,
        release_b,
        "daily",
        "success",
        at("2026-12-15T12:00:00Z"),
        Some(at("2026-12-15T12:01:00Z")),
        None,
    )
    .await;
    let page = list(&w, Some(w.prod)).await;
    assert!(
        item(&page, "daily")["last_run"].is_null(),
        "another workspace's run must not appear here: {page}"
    );
}

#[tokio::test]
async fn same_queued_at_breaks_ties_by_id_deterministically() {
    let w = world().await;
    let low: Uuid = "00000000-0000-0000-0000-000000000001".parse().unwrap();
    let high: Uuid = "00000000-0000-0000-0000-000000000002".parse().unwrap();
    let queued = at("2026-12-15T10:00:00Z");
    insert_run(
        &w.fx,
        low,
        w.project,
        w.prod,
        w.release,
        "daily",
        "error",
        queued,
        Some(at("2026-12-15T10:01:00Z")),
        None,
    )
    .await;
    insert_run(
        &w.fx,
        high,
        w.project,
        w.prod,
        w.release,
        "daily",
        "success",
        queued,
        Some(at("2026-12-15T10:02:00Z")),
        None,
    )
    .await;
    for _ in 0..3 {
        let page = list(&w, Some(w.prod)).await;
        let lr = &item(&page, "daily")["last_run"];
        assert_eq!(
            lr["id"],
            high.to_string(),
            "same queued_at must pick the higher id: {lr}"
        );
        assert_eq!(lr["status"], "success");
    }
}

#[tokio::test]
async fn last_run_needs_dbt_run_read_like_the_runs_list() {
    let w = world().await;
    insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "success",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:05:00Z")),
        None,
    )
    .await;
    let reader = w.fx.member("dbt_d_none").await; // dbt:read only
    let path = format!("/projects/{}/pipelines?env={}", w.project, w.prod);
    let (s, page) = w.fx.send_json("GET", &path, Some(&reader), true, "").await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(
        item(&page, "daily")["last_run"].is_null(),
        "dbt:read alone must not see run ids: {page}"
    );
    // The same list for a caller with dbt:run:read still carries it.
    let page = list(&w, Some(w.prod)).await;
    assert!(item(&page, "daily")["last_run"]["id"].is_string(), "{page}");
}

#[tokio::test]
async fn many_runs_across_pipelines_keep_only_the_newest_and_none_stays_null() {
    let w = world().await;
    let mut ids = Vec::new();
    for (pipeline, when) in [
        ("daily", "2026-12-15T09:00:00Z"),
        ("daily", "2026-12-15T10:00:00Z"),
        ("daily", "2026-12-15T11:00:00Z"),
        ("other", "2026-12-15T08:00:00Z"),
        ("other", "2026-12-15T12:00:00Z"),
    ] {
        let id = insert_run(
            &w.fx,
            Uuid::new_v4(),
            w.project,
            w.prod,
            w.release,
            pipeline,
            "success",
            at(when),
            Some(at(when)),
            Some("2026-12-15"),
        )
        .await;
        ids.push(id);
    }
    let page = list(&w, Some(w.prod)).await;
    assert_eq!(item(&page, "daily")["last_run"]["id"], ids[2].to_string());
    assert_eq!(item(&page, "other")["last_run"]["id"], ids[4].to_string());
    assert!(
        item(&page, "third")["last_run"].is_null(),
        "a pipeline with no run in this environment must stay null: {page}"
    );
}

#[tokio::test]
async fn an_environment_with_no_pinned_release_reports_no_last_run() {
    let w = world().await;
    sqlx::query("UPDATE dbt.environments SET release_id = NULL WHERE id = $1")
        .bind(w.prod)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    insert_run(
        &w.fx,
        Uuid::new_v4(),
        w.project,
        w.prod,
        w.release,
        "daily",
        "success",
        at("2026-12-15T10:00:00Z"),
        Some(at("2026-12-15T10:01:00Z")),
        None,
    )
    .await;
    let page = list(&w, Some(w.prod)).await;
    let daily = item(&page, "daily");
    assert_eq!(daily["status"], "not_deployed", "{page}");
    assert!(
        daily["last_run"].is_null(),
        "a pipeline not deployed in the environment must not show a run from the fallback release: {page}"
    );
}
