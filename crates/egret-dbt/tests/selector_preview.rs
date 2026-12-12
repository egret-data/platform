//! P4.4 selector preview: the models a selector matches in a stored manifest. It reads only what
//! is stored, never compiles, and never leaves its project or workspace.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

const DAILY: &str = "name: daily\nsteps:\n  - id: build\n    type: dbt.build\n";

struct W {
    fx: Fixture,
    admin: User,
    editor: User,
    viewer: User,
    pid: Uuid,
}

async fn world() -> W {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let editor = fx.member("ws_editor").await;
    let viewer = fx.member("ws_viewer").await;
    let pid = new_project(&fx, &admin, "Shop").await;
    W {
        fx,
        admin,
        editor,
        viewer,
        pid,
    }
}

async fn new_project(fx: &Fixture, admin: &User, name: &str) -> Uuid {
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
    p["id"].as_str().unwrap().parse().unwrap()
}

/// A release at `sha`, with `manifest` cached for it when given. Returns its id.
async fn release(w: &W, c: char, manifest: Option<Value>) -> Uuid {
    let sha = c.to_string().repeat(40);
    set_pipelines(&sha, &[("daily.yml", DAILY)]);
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/releases", w.pid),
            Some(&w.admin),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let id: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    if let Some(m) = manifest {
        store(w, id, m.to_string().as_bytes()).await;
    }
    id
}

async fn store(w: &W, release: Uuid, bytes: &[u8]) {
    sqlx::query(
        "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3) \
         ON CONFLICT (release_id) DO UPDATE SET content = EXCLUDED.content",
    )
    .bind(w.pid)
    .bind(release)
    .bind(bytes)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
}

/// raw -> a -> b -> c, a -> d; `daily` on a and b; e alone.
fn manifest(names: &[(&str, &[&str])]) -> Value {
    let mut nodes = serde_json::Map::new();
    for (n, tags) in names {
        nodes.insert(
            format!("model.shop.{n}"),
            json!({"name": n, "resource_type": "model", "tags": tags,
                   "original_file_path": format!("models/{n}.sql"),
                   "checksum": {"checksum": "x"}, "config": {"materialized": "table"}}),
        );
    }
    json!({"nodes": nodes, "child_map": {
        "model.shop.a": ["model.shop.b", "model.shop.d"],
        "model.shop.b": ["model.shop.c"],
    }})
}

fn small() -> Value {
    manifest(&[
        ("a", &["daily"]),
        ("b", &["daily"]),
        ("c", &[]),
        ("d", &[]),
        ("e", &[]),
    ])
}

async fn get(w: &W, who: &User, pid: Uuid, query: &str) -> (StatusCode, Value) {
    w.fx.send_json(
        "GET",
        &format!("/projects/{pid}/pipelines/selector-preview?{query}"),
        Some(who),
        true,
        "",
    )
    .await
}

/// A successful run of `env` at `sha`-of-`c` that kept `manifest.json`.
async fn run_with_manifest(w: &W, env: &str, c: char, manifest: &Value) -> Uuid {
    // `dbt.job_runs` has a foreign key to a real job of the project: one job per environment.
    let (s, j) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/jobs", w.pid),
            Some(&w.admin),
            true,
            &json!({"name": format!("job_{}", &env[..8]), "environment_id": env,
                    "steps": ["build"], "on_overlap": "queue", "timeout_s": 60})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let job: Uuid = j["id"].as_str().unwrap().parse().unwrap();
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, triggered_kind, \
         git_sha, started_at, finished_at) VALUES ($1,$2,$3,'success','user',$4,now(),now()) \
         RETURNING id",
    )
    .bind(w.pid)
    .bind(job)
    .bind(env.parse::<Uuid>().unwrap())
    .bind(c.to_string().repeat(40))
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let bytes = manifest.to_string().into_bytes();
    sqlx::query(
        "INSERT INTO dbt.job_run_artifacts (run_id, name, size, content) \
         VALUES ($1,'manifest.json',$2,$3)",
    )
    .bind(id)
    .bind(bytes.len() as i64)
    .bind(bytes)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    id
}

fn names(b: &Value) -> Vec<&str> {
    b["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_selector_counts_the_models_of_the_latest_release() {
    let w = world().await;
    release(&w, 'a', Some(manifest(&[("old", &[])]))).await;
    release(&w, 'b', Some(small())).await;
    let (s, b) = get(&w, &w.editor, w.pid, "select=tag%3Adaily").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["count"], 2, "{b}");
    assert_eq!(names(&b), ["a", "b"], "{b}");
    assert_eq!(b["models"][0]["unique_id"], "model.shop.a");
    assert_eq!(b["models"][0]["path"], "models/a.sql");
    assert_eq!(b["truncated"], false);
    assert_eq!(b["source"]["ref"], "release:2");
    assert_eq!(b["source"]["sha"], "b".repeat(40));
}

#[tokio::test]
async fn graph_operators_union_and_exclude_are_applied() {
    let w = world().await;
    release(&w, 'a', Some(small())).await;
    let q = |sel: &str, exc: &str| format!("select={sel}&exclude={exc}");
    let (_, b) = get(&w, &w.editor, w.pid, &q("a%2B", "d")).await;
    assert_eq!(names(&b), ["a", "b", "c"], "{b}");
    let (_, b) = get(&w, &w.editor, w.pid, &q("%2Bc", "")).await;
    assert_eq!(names(&b), ["a", "b", "c"], "{b}");
    let (_, b) = get(&w, &w.editor, w.pid, &q("c%20e", "")).await;
    assert_eq!(names(&b), ["c", "e"], "{b}");
    let (_, b) = get(&w, &w.editor, w.pid, "").await;
    assert_eq!(b["count"], 5, "no selector is every model: {b}");
}

#[tokio::test]
async fn ref_picks_a_release_and_the_default_branch_picks_the_latest() {
    let w = world().await;
    release(&w, 'a', Some(manifest(&[("old", &[])]))).await;
    release(&w, 'b', Some(small())).await;
    let (s, b) = get(&w, &w.editor, w.pid, "ref=release%3A1").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(names(&b), ["old"], "{b}");
    assert_eq!(b["source"]["ref"], "release:1");
    let (s, b) = get(&w, &w.editor, w.pid, "ref=branch%3Amain").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["count"], 5, "{b}");
    assert_eq!(b["source"]["ref"], "release:2");
}

#[tokio::test]
async fn an_environment_reads_its_pin_else_its_own_newest_successful_run() {
    let w = world().await;
    let r1 = release(&w, 'a', Some(manifest(&[("old", &[])]))).await;
    release(&w, 'b', Some(small())).await;
    let (s, e) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/environments", w.pid),
            Some(&w.admin),
            true,
            &json!({"name": "stg", "deployment_type": "staging",
                    "target_catalog": "a", "target_schema": "stg"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env = e["id"].as_str().unwrap().to_string();
    // Not pinned, and no run with a manifest: nothing to read.
    let (s, b) = get(&w, &w.editor, w.pid, &format!("env={env}")).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "manifest_unavailable");
    // Not pinned, but its newest successful run kept a manifest: that one, though the environment
    // is staging (the contract is not limited to production).
    run_with_manifest(&w, &env, 'c', &manifest(&[("fresh", &[])])).await;
    let (s, b) = get(&w, &w.editor, w.pid, &format!("env={env}")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(names(&b), ["fresh"], "{b}");
    assert_eq!(b["source"]["sha"], "c".repeat(40), "{b}");
    sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
        .bind(env.parse::<Uuid>().unwrap())
        .bind(r1)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = get(&w, &w.editor, w.pid, &format!("env={env}")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(names(&b), ["old"], "{b}");
    assert_eq!(b["source"]["ref"], "release:1");
    // `ref` wins over `env`.
    let (_, b) = get(&w, &w.editor, w.pid, &format!("env={env}&ref=release%3A2")).await;
    assert_eq!(b["count"], 5, "{b}");
}

#[tokio::test]
async fn at_most_fifty_models_are_listed_and_the_count_is_the_whole() {
    let w = world().await;
    let all: Vec<String> = (0..60).map(|i| format!("m{i:02}")).collect();
    let spec: Vec<(&str, &[&str])> = all.iter().map(|n| (n.as_str(), &[][..])).collect();
    release(&w, 'a', Some(manifest(&spec))).await;
    let (s, b) = get(&w, &w.editor, w.pid, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["count"], 60);
    assert_eq!(b["models"].as_array().unwrap().len(), 50);
    assert_eq!(b["truncated"], true);
    let (_, b) = get(&w, &w.editor, w.pid, "select=m0*").await;
    assert_eq!(b["count"], 10);
    assert_eq!(b["truncated"], false);
}

#[tokio::test]
async fn no_manifest_is_409_and_nothing_is_compiled() {
    let w = world().await;
    // No release at all.
    let (s, b) = get(&w, &w.editor, w.pid, "").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "manifest_unavailable");
    // A release nobody compiled.
    let r = release(&w, 'a', None).await;
    let (s, b) = get(&w, &w.editor, w.pid, "ref=release%3A1").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "manifest_unavailable");
    // Only the default branch is read; any other branch would need a compile.
    store(&w, r, small().to_string().as_bytes()).await;
    let (s, b) = get(&w, &w.editor, w.pid, "ref=branch%3Afeature").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "manifest_unavailable");
    // A stored manifest that is not one.
    store(&w, r, b"not json").await;
    let (s, b) = get(&w, &w.editor, w.pid, "").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs")
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(runs, 0, "a preview starts nothing");
}

#[tokio::test]
async fn a_bad_or_unsupported_selector_is_422_selector_invalid() {
    let w = world().await;
    release(&w, 'a', Some(small())).await;
    for q in [
        "select=tag%3A",
        "select=a%2B%2B",
        "select=source%3Araw.t",
        "select=config.materialized%3Atable",
        "select=a&exclude=state%3Amodified",
        "select=21%2Ba",
        "select=a%3Bb",
        "select=pkg.a",
        "select=a.sql",
        "select=-a",
    ] {
        let (s, b) = get(&w, &w.editor, w.pid, q).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{q}: {b}");
        assert_eq!(b["code"], "selector_invalid", "{q}: {b}");
        assert!(!b["error"].as_str().unwrap().is_empty(), "{q}: {b}");
    }
}

#[tokio::test]
async fn a_graph_selector_on_a_manifest_without_a_graph_is_409_but_a_name_still_works() {
    let w = world().await;
    let mut m = small();
    m.as_object_mut().unwrap().remove("child_map");
    release(&w, 'a', Some(m)).await;
    let (s, b) = get(&w, &w.editor, w.pid, "select=a%2B").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "manifest_unavailable");
    let (s, b) = get(&w, &w.editor, w.pid, "select=a").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(names(&b), ["a"]);
}

#[tokio::test]
async fn a_malformed_ref_or_env_is_400() {
    let w = world().await;
    release(&w, 'a', Some(small())).await;
    for q in [
        "ref=main",
        "ref=release%3A0",
        "ref=release%3Ax",
        "ref=branch%3A",
        "env=nope",
    ] {
        let (s, b) = get(&w, &w.editor, w.pid, q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}: {b}");
    }
}

#[tokio::test]
async fn a_project_release_or_environment_that_is_not_there_is_404() {
    let w = world().await;
    release(&w, 'a', Some(small())).await;
    let (s, _) = get(&w, &w.editor, Uuid::new_v4(), "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = get(&w, &w.editor, w.pid, "ref=release%3A99").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = get(&w, &w.editor, w.pid, &format!("env={}", Uuid::new_v4())).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn another_projects_release_and_environment_are_not_readable() {
    let w = world().await;
    release(&w, 'a', Some(small())).await;
    let other = new_project(&w.fx, &w.admin, "Other").await;
    // `release:1` exists in Shop only.
    let (s, _) = get(&w, &w.editor, other, "ref=release%3A1").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, b) = get(&w, &w.editor, other, "").await;
    assert_eq!(s, StatusCode::CONFLICT, "Other has no release: {b}");
    let (s, e) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/environments", w.pid),
            Some(&w.admin),
            true,
            &json!({"name": "stg", "deployment_type": "staging",
                    "target_catalog": "a", "target_schema": "stg"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let (s, _) = get(
        &w,
        &w.editor,
        other,
        &format!("env={}", e["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_disabled_module_is_403() {
    let w = world().await;
    release(&w, 'a', Some(small())).await;
    w.fx.set_feature(false).await;
    let (s, b) = get(&w, &w.editor, w.pid, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}

/// `dbt:read` is held by `ws_editor` and `ws_admin` only (migration 0249): a viewer is refused.
#[tokio::test]
async fn a_viewer_does_not_hold_dbt_read_and_is_403() {
    let w = world().await;
    release(&w, 'a', Some(small())).await;
    let (s, b) = get(&w, &w.viewer, w.pid, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = get(&w, &w.editor, w.pid, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn an_unpinned_environment_whose_run_recorded_no_sha_is_409() {
    let w = world().await;
    let (s, e) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/environments", w.pid),
            Some(&w.admin),
            true,
            &json!({"name": "stg2", "deployment_type": "staging",
                    "target_catalog": "a", "target_schema": "stg2"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env = e["id"].as_str().unwrap().to_string();
    let run = run_with_manifest(&w, &env, 'd', &small()).await;
    let (s, b) = get(&w, &w.editor, w.pid, &format!("env={env}")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for sha in [None, Some("")] {
        sqlx::query("UPDATE dbt.job_runs SET git_sha = $2 WHERE id = $1")
            .bind(run)
            .bind(sha)
            .execute(&w.fx.db.pool)
            .await
            .unwrap();
        let (s, b) = get(&w, &w.editor, w.pid, &format!("env={env}")).await;
        assert_eq!(s, StatusCode::CONFLICT, "{sha:?}: {b}");
        assert_eq!(b["code"], "manifest_unavailable");
    }
}
