//! P4.5 PR-B: run history, Health and Catalog on a real database.
//!
//! What a run did to each node is stored (also when the run failed), `node_state` says since
//! when a node fails, Health and Catalog read it back, and a workspace never sees another's.

mod common;
use axum::http::StatusCode;
use chrono::{DateTime, Duration as Days, NaiveTime, TimeZone, Utc};
use common::{engine, noread_role, only_role, set_pipelines, Fixture, User};
use egret_dbt::freshness::{self, SourceResult};
use egret_dbt::history_store::{HistoryRepo, RunInfo};
use egret_dbt::run_results;
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
use egret_dbt_api::DbtFreshnessStatus;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

const ORDERS: &str = "model.shop.orders";
const STG: &str = "model.shop.stg_orders";
const SRC: &str = "source.shop.raw.orders";
const T_UNIQUE: &str = "test.shop.unique_orders_id.1a";
const T_NOT_NULL: &str = "test.shop.not_null_orders_status.2b";

/// A pod whose `run_results.json` and `manifest.json` the test chooses. A step whose command
/// contains `fail` fails (and still leaves its results, as dbt does).
#[derive(Default)]
struct Pod {
    results: Mutex<Option<Vec<u8>>>,
    manifest: Mutex<Option<Vec<u8>>>,
    sources: Mutex<Option<Vec<u8>>>,
}

#[async_trait::async_trait]
impl JobExecutor for Pod {
    async fn put_state(&self, pod: &str, _m: &[u8]) -> Result<String, String> {
        Ok(format!("/state/{pod}"))
    }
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
        _timeout: Duration,
        _logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        if command.contains("fail") {
            StepEnd::Failed("dbt exited with status 1".into())
        } else {
            StepEnd::Success
        }
    }
    async fn artifact(&self, _pod: &str, name: &str) -> Option<Vec<u8>> {
        match name {
            "run_results.json" => self.results.lock().unwrap().clone(),
            "sources.json" => self.sources.lock().unwrap().clone(),
            "manifest.json" => self
                .manifest
                .lock()
                .unwrap()
                .clone()
                .or_else(|| Some(b"{}".to_vec())),
            _ => None,
        }
    }
    async fn abandon(&self, _run: &RunPlanRow) {}
    async fn cancel(&self, _pod: &str) {}
    async fn stop(&self, _pod: &str) {}
    async fn pods(&self) -> Vec<String> {
        vec![]
    }
}

fn manifest() -> Value {
    json!({
      "nodes": {
        ORDERS: {"name": "orders", "package_name": "shop", "path": "marts/orders.sql",
          "original_file_path": "models/marts/orders.sql", "schema": "analytics__r3",
          "database": "lake", "alias": "orders", "description": "One row per order",
          "config": {"materialized": "table", "contract": {"enforced": true}, "unique_key": "id"},
          "meta": {"owner": "data@acme.test", "grain": "order"}, "tags": ["core"],
          "columns": {"id": {"name": "id", "data_type": "bigint", "description": "key"}},
          "depends_on": {"nodes": [STG, SRC]}},
        STG: {"name": "stg_orders", "package_name": "shop", "path": "staging/stg_orders.sql",
          "original_file_path": "models/staging/stg_orders.sql", "schema": "analytics",
          "config": {"materialized": "view"}, "depends_on": {"nodes": [SRC]}},
        T_UNIQUE: {"name": "unique_orders_id", "column_name": "id",
          "attached_node": ORDERS, "test_metadata": {"name": "unique"},
          "config": {"severity": "ERROR"}, "depends_on": {"nodes": [ORDERS]}},
        T_NOT_NULL: {"name": "not_null_orders_status", "column_name": "status",
          "attached_node": ORDERS, "test_metadata": {"name": "not_null"},
          "config": {"severity": "warn"}, "depends_on": {"nodes": [ORDERS]}}
      },
      "sources": {
        SRC: {"name": "orders", "package_name": "shop", "schema": "raw", "database": "lake",
          "identifier": "orders_raw", "original_file_path": "models/sources.yml"}
      }
    })
}

/// A `run_results.json`: `(unique_id, status, seconds, rows, message)`.
fn results(rows: &[(&str, &str, f64, Option<i64>, &str)]) -> Vec<u8> {
    let r: Vec<Value> = rows
        .iter()
        .map(|(id, status, secs, n, msg)| {
            json!({"unique_id": id, "status": status, "execution_time": secs,
                   "adapter_response": {"rows_affected": n}, "message": msg,
                   "failures": if id.starts_with("test.") { json!(3) } else { Value::Null }})
        })
        .collect();
    serde_json::to_vec(&json!({"results": r})).unwrap()
}

const ORDERS_PIPELINE: &str = "name: orders\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2020-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const ADHOC_PIPELINE: &str = "name: adhoc\nsteps:\n  - id: a\n    type: dbt.build\n";

struct Env {
    fx: Fixture,
    admin: User,
    pod: Arc<Pod>,
    project: Uuid,
    env: Uuid,
    release: Uuid,
}

impl Env {
    async fn new() -> Env {
        let pod = Arc::new(Pod::default());
        let fx = Fixture::with_executor(pod.clone()).await;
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
                ("orders.yml", ORDERS_PIPELINE),
                ("adhoc.yml", ADHOC_PIPELINE),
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
        let (s, e) = fx
            .send_json(
                "POST",
                &format!("/projects/{project}/environments"),
                Some(&admin),
                true,
                &json!({"name": "prod", "deployment_type": "production",
                        "target_catalog": "analytics", "target_schema": "prod"})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
            .bind(env)
            .bind(release)
            .execute(&fx.db.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3) \
             ON CONFLICT DO NOTHING",
        )
        .bind(project)
        .bind(release)
        .bind(serde_json::to_vec(&manifest()).unwrap())
        .execute(&fx.db.pool)
        .await
        .unwrap();
        Env {
            fx,
            admin,
            pod,
            project,
            env,
            release,
        }
    }

    fn history(&self) -> HistoryRepo {
        self.fx.state.jobs.repo.history()
    }

    async fn get(&self, who: &User, rest: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "GET",
                &format!("/projects/{}{rest}", self.project),
                Some(who),
                true,
                "",
            )
            .await
    }
    async fn cat(&self, q: &str) -> Value {
        self.ok(&format!("/catalog?env={}{q}", self.env)).await
    }
    async fn ok(&self, rest: &str) -> Value {
        let (s, b) = self.get(&self.admin, rest).await;
        assert_eq!(s, StatusCode::OK, "{rest}: {b}");
        b
    }

    /// Store one run's nodes as the runner would, finishing `ago` minutes ago.
    async fn record(&self, run: Uuid, ago_min: i64, rows: &[(&str, &str, f64, Option<i64>, &str)]) {
        let m = serde_json::to_vec(&manifest()).unwrap();
        let nodes = run_results::parse(&results(rows), Some(&m));
        self.history()
            .record(
                &RunInfo {
                    run_id: run,
                    project_id: self.project,
                    environment_id: self.env,
                    release_id: Some(self.release),
                    ended_at: anchor(Utc::now()) - Days::minutes(ago_min),
                },
                &nodes,
            )
            .await
            .unwrap();
    }

    async fn job(&self) -> String {
        let (s, j) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/jobs", self.project),
                Some(&self.admin),
                true,
                &json!({"name": "nightly", "environment_id": self.env, "steps": ["build"],
                        "on_overlap": "queue", "timeout_s": 60})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{j}");
        j["id"].as_str().unwrap().to_string()
    }

    /// Run the job once and wait for it to end; returns the run id.
    async fn run(&self, job: &str, step: &str) -> Uuid {
        let (s, r) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/jobs/{job}/run", self.project),
                Some(&self.admin),
                true,
                &json!({"steps": [step]}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{r}");
        let id = r["id"].as_str().unwrap().to_string();
        for _ in 0..200 {
            let (_, r) = self
                .fx
                .send_json(
                    "GET",
                    &format!("/projects/{}/runs/{id}", self.project),
                    Some(&self.admin),
                    true,
                    "",
                )
                .await;
            if matches!(
                r["status"].as_str(),
                Some("success" | "error" | "timed_out")
            ) {
                return id.parse().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("run {id} never ended");
    }

    async fn rows_of(&self, run: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM dbt.run_models WHERE run_id = $1")
            .bind(run)
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
}

/// The moment "N minutes ago" counts back from. The health pages answer for one UTC day, so a
/// run recorded "60 minutes ago" a few minutes after 00:00 UTC would land on yesterday's page. The
/// anchor is `now`, pushed forward just enough that the oldest sample (60 min) is still today.
fn anchor(now: DateTime<Utc>) -> DateTime<Utc> {
    let midnight = now.date_naive().and_time(NaiveTime::MIN).and_utc();
    now.max(midnight + Days::minutes(61))
}

#[test]
fn the_anchor_keeps_every_sample_on_the_day_it_is_asked_for() {
    for (h, m) in [(0, 0), (0, 5), (0, 59), (1, 0), (12, 30), (23, 59)] {
        let now = Utc.with_ymd_and_hms(2026, 12, 11, h, m, 0).unwrap();
        let at = anchor(now) - Days::minutes(60);
        assert_eq!(at.date_naive(), now.date_naive(), "{h}:{m}");
    }
}

#[tokio::test]
async fn a_failed_run_still_records_its_nodes_and_health_shows_it() {
    let e = Env::new().await;
    *e.pod.manifest.lock().unwrap() = Some(serde_json::to_vec(&manifest()).unwrap());
    *e.pod.results.lock().unwrap() = Some(results(&[
        (STG, "success", 2.0, Some(10), ""),
        (
            ORDERS,
            "error",
            5.0,
            None,
            "Database Error in model orders (models/marts/orders.sql)\n  boom",
        ),
        (T_UNIQUE, "fail", 1.0, None, "Got 3 results"),
        (T_NOT_NULL, "warn", 1.0, None, "Got 1 result"),
        ("exposure.shop.x", "success", 0.0, None, ""),
    ]));
    let job = e.job().await;
    let run = e.run(&job, "build --select fail").await;
    let st: String = sqlx::query_scalar("SELECT status FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&e.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(st, "error");
    assert_eq!(
        e.rows_of(run).await,
        4,
        "the exposure is not a node of the history"
    );

    let h = e.ok("/health").await;
    assert_eq!(h["timezone"], "UTC");
    assert_eq!(h["release_id"], e.release.to_string());
    assert_eq!(h["totals"]["runs"], 1);
    assert_eq!(h["totals"]["failed_runs"], 1);
    assert_eq!(h["totals"]["models_built"], 1);
    assert_eq!(h["totals"]["tests_failed"], 1);
    assert_eq!(h["totals"]["tests_warn"], 1);
    assert_eq!(h["failures_total"], 3);
    let kinds: Vec<&str> = h["failures_preview"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["build_error", "test_fail", "test_warn"]);
    let first = &h["failures_preview"][0];
    assert_eq!(first["unique_id"], ORDERS);
    let msg = first["last_error_short"].as_str().unwrap();
    assert!(!msg.contains('/'), "no path reaches the UI: {msg}");
    assert_eq!(first["failing_since"]["run_id"], run.to_string());
    assert_eq!(h["failures_preview"][1]["attached_node"], ORDERS);
    assert_eq!(h["slowest"][0]["unique_id"], STG);
    assert_eq!(h["slowest"][0]["trend"].as_array().unwrap().len(), 14);

    // The summary of the Home counts the same day.
    let (s, sm) =
        e.fx.send_json("GET", "/health/summary", Some(&e.admin), true, "")
            .await;
    assert_eq!(s, StatusCode::OK, "{sm}");
    assert_eq!(sm["tests"]["failing"], 1);
    assert_eq!(sm["tests"]["warn"], 1);
    assert_eq!(sm["tests"]["total"], 2);
    assert_eq!(sm["pipelines"]["total"], 2, "the pipelines of the release");
    assert_eq!(sm["pipelines"]["failing"], 0, "no partition has failed");
    let row = sm["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project_id"] == e.project.to_string())
        .unwrap();
    assert_eq!(row["health"], "failing");
    assert_eq!(sm["build_time"]["today_s"], 2.0);
}

#[tokio::test]
async fn failing_since_follows_a_fail_fail_pass_fail_series() {
    let e = Env::new().await;
    let runs: Vec<Uuid> = (0..4).map(|_| Uuid::new_v4()).collect();
    let state = || async {
        let r: (Option<Uuid>, String, Uuid) = sqlx::query_as(
            "SELECT failing_since_run_id, last_status, last_run_id FROM dbt.node_state \
             WHERE environment_id = $1 AND unique_id = $2",
        )
        .bind(e.env)
        .bind(ORDERS)
        .fetch_one(&e.fx.db.pool)
        .await
        .unwrap();
        r
    };
    e.record(runs[0], 40, &[(ORDERS, "error", 1.0, None, "boom")])
        .await;
    assert_eq!(state().await.0, Some(runs[0]));
    e.record(runs[1], 30, &[(ORDERS, "error", 1.0, None, "boom")])
        .await;
    let s = state().await;
    assert_eq!(
        (s.0, s.2),
        (Some(runs[0]), runs[1]),
        "the second failure keeps the first"
    );
    // A node dbt skipped says nothing about it.
    e.record(Uuid::new_v4(), 25, &[(ORDERS, "skipped", 0.0, None, "")])
        .await;
    assert_eq!(state().await.0, Some(runs[0]));
    e.record(runs[2], 20, &[(ORDERS, "success", 3.0, Some(5), "")])
        .await;
    let s = state().await;
    assert_eq!((s.0, s.1.as_str()), (None, "success"), "a pass clears it");
    e.record(runs[3], 10, &[(ORDERS, "error", 1.0, None, "boom")])
        .await;
    assert_eq!(
        state().await.0,
        Some(runs[3]),
        "a new failure starts a new streak"
    );
    // Storing an older run late (an import) does not move the state back.
    e.record(runs[2], 20, &[(ORDERS, "success", 3.0, Some(5), "")])
        .await;
    let s = state().await;
    assert_eq!((s.0, s.2), (Some(runs[3]), runs[3]));
    // The same run twice is one row per node.
    assert_eq!(e.rows_of(runs[3]).await, 1);
    let node = e
        .ok(&format!("/catalog/nodes/{ORDERS}?env={}", e.env))
        .await;
    assert_eq!(node["health"], "failing");
    assert_eq!(node["last_build"]["run_id"], runs[3].to_string());
}

#[tokio::test]
async fn importing_the_history_twice_does_not_duplicate_it() {
    let e = Env::new().await;
    *e.pod.results.lock().unwrap() = Some(results(&[
        (STG, "success", 2.0, Some(10), ""),
        (ORDERS, "success", 5.0, Some(7), ""),
    ]));
    let job = e.job().await;
    let run = e.run(&job, "build").await;
    assert_eq!(e.rows_of(run).await, 2);
    // Pretend the run happened before the history existed.
    sqlx::query("DELETE FROM dbt.run_models WHERE run_id = $1")
        .bind(run)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM dbt.node_state WHERE environment_id = $1")
        .bind(e.env)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    let h = e.history();
    assert!(h.import_recent(30, 1000).await.unwrap() >= 1);
    assert_eq!(e.rows_of(run).await, 2);
    assert_eq!(
        h.import_recent(30, 1000).await.unwrap(),
        0,
        "already imported"
    );
    assert_eq!(e.rows_of(run).await, 2);
    let state: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.node_state WHERE environment_id = $1")
            .bind(e.env)
            .fetch_one(&e.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(state, 2);
    // A run older than the window is left alone.
    sqlx::query("DELETE FROM dbt.run_models WHERE run_id = $1")
        .bind(run)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.job_runs SET finished_at = now() - interval '31 days' WHERE id = $1")
        .bind(run)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    h.import_recent(30, 1000).await.unwrap();
    assert_eq!(e.rows_of(run).await, 0);
    // The history is pruned by its own clock.
    e.record(Uuid::new_v4(), 5, &[(STG, "success", 1.0, None, "")])
        .await;
    sqlx::query(
        "UPDATE dbt.run_models SET finished_at = now() - interval '200 days' WHERE project_id = $1",
    )
    .bind(e.project)
    .execute(&e.fx.db.pool)
    .await
    .ok();
    assert!(h.prune(180).await.unwrap() >= 1);
}

#[tokio::test]
async fn health_pages_its_failures_and_refuses_what_it_cannot_read() {
    let e = Env::new().await;
    e.record(
        Uuid::new_v4(),
        5,
        &[
            (ORDERS, "error", 5.0, None, "boom"),
            (T_UNIQUE, "fail", 1.0, None, "Got 3 results"),
            (T_NOT_NULL, "warn", 1.0, None, ""),
        ],
    )
    .await;
    let f = e.ok("/health/failures").await;
    assert_eq!(f["items"].as_array().unwrap().len(), 3);
    assert_eq!(f["next_cursor"], Value::Null);
    assert_eq!(f["truncated_by_retention"], false);

    for (rest, status, code) in [
        (
            "/health?day=2999-01-01",
            StatusCode::UNPROCESSABLE_ENTITY,
            "day_invalid",
        ),
        (
            "/health?day=banana",
            StatusCode::UNPROCESSABLE_ENTITY,
            "day_invalid",
        ),
        (
            "/health/failures?cursor=zz",
            StatusCode::BAD_REQUEST,
            "invalid_cursor",
        ),
    ] {
        let (s, b) = e.get(&e.admin, rest).await;
        assert_eq!(
            s,
            StatusCode::from_u16(status.as_u16()).unwrap(),
            "{rest}: {b}"
        );
        assert_eq!(b["code"], code, "{rest}: {b}");
    }
    // A day older than what is kept: 200, empty, and it says why.
    let old = (Utc::now() - Days::days(400))
        .format("%Y-%m-%d")
        .to_string();
    let h = e.ok(&format!("/health?day={old}")).await;
    assert_eq!(h["truncated_by_retention"], true);
    assert_eq!(h["failures_total"], 0);
    // An environment with no release: 200 and nothing.
    sqlx::query("UPDATE dbt.environments SET release_id = NULL WHERE id = $1")
        .bind(e.env)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    let h = e.ok("/health").await;
    assert_eq!(h["release_id"], Value::Null);
    assert_eq!(h["failures_preview"].as_array().unwrap().len(), 0);
    let c = e.ok(&format!("/catalog?env={}", e.env)).await;
    assert_eq!(c["release_id"], Value::Null);
    assert_eq!(c["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn the_catalog_lists_reads_and_follows_a_node() {
    let e = Env::new().await;
    e.record(
        Uuid::new_v4(),
        60,
        &[
            (STG, "success", 2.0, Some(10), ""),
            (ORDERS, "success", 4.0, Some(7), ""),
            (T_UNIQUE, "pass", 1.0, None, ""),
            (T_NOT_NULL, "warn", 1.0, None, "Got 1 result"),
        ],
    )
    .await;
    let run2 = Uuid::new_v4();
    e.record(
        run2,
        5,
        &[
            (ORDERS, "success", 6.0, Some(9), ""),
            (T_UNIQUE, "fail", 1.0, None, "Got 3"),
        ],
    )
    .await;

    let env = e.env;
    let list = e.ok(&format!("/catalog?env={env}")).await;
    let names: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["orders", "orders", "stg_orders"],
        "models and sources, no tests"
    );
    let orders = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["unique_id"] == ORDERS)
        .unwrap();
    assert_eq!(orders["schema"], "analytics", "no __r suffix");
    assert_eq!(orders["owner"], "data@acme.test");
    assert_eq!(orders["layer"], "marts");
    assert_eq!(orders["has_contract"], true);
    assert_eq!(orders["health"], "tests_failing");
    assert_eq!(
        orders["tests"],
        json!({"total": 2, "failing": 1, "warn": 1})
    );
    assert_eq!(orders["last_build"]["status"], "success");
    assert_eq!(orders["trend_7d"].as_array().unwrap().len(), 7);
    let src = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["unique_id"] == SRC)
        .unwrap();
    assert_eq!(src["health"], "unknown");

    assert_eq!(
        e.cat("&type=source").await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        e.cat("&type=test").await["items"].as_array().unwrap().len(),
        2
    );
    assert_eq!(e.cat("&q=STG").await["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        e.cat("&layer=staging").await["items"][0]["name"],
        "stg_orders"
    );
    assert_eq!(
        e.cat("&owner=data@acme.test").await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        e.cat("&status=tests_failing").await["items"][0]["unique_id"],
        ORDERS
    );
    let p1 = e.cat("&limit=1").await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 1);
    let cur = p1["next_cursor"].as_str().unwrap();
    let p2 = e.cat(&format!("&limit=2&cursor={cur}")).await;
    assert_eq!(p2["items"].as_array().unwrap().len(), 2);
    assert_eq!(p2["next_cursor"], Value::Null);
    let (s, b) = e
        .get(&e.admin, &format!("/catalog?env={env}&cursor=zz"))
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_cursor"))
    );

    let node = e.ok(&format!("/catalog/nodes/{ORDERS}?env={env}")).await;
    assert_eq!(node["in_release"], true);
    assert_eq!(node["description"], "One row per order");
    assert_eq!(node["grain"], "order");
    assert_eq!(node["unique_key"], json!(["id"]));
    assert_eq!(node["columns"][0]["tests"], json!(["unique"]));
    assert_eq!(
        node["published_table"],
        json!({"catalog": "lake", "schema": "analytics", "table": "orders"})
    );
    assert_eq!(node["last_7d"]["runs"], 2);
    assert_eq!(node["last_7d"]["success_pct"], 100.0);
    assert_eq!(node["last_7d"]["last_rows"], 9);

    let hist = e
        .ok(&format!("/catalog/nodes/{ORDERS}/history?env={env}"))
        .await;
    assert_eq!(hist["runs"].as_array().unwrap().len(), 2);
    assert_eq!(hist["runs"][0]["run_id"], run2.to_string(), "newest first");
    assert_eq!(hist["points"][0]["runs"], 2);
    assert_eq!(hist["points"][0]["duration_s"], 5.0);
    assert_eq!(hist["releases"][0]["release_id"], e.release.to_string());
    let (s, b) = e
        .get(
            &e.admin,
            &format!("/catalog/nodes/{ORDERS}/history?env={env}&days=181"),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("days_out_of_range"))
    );

    let tests = e
        .ok(&format!("/catalog/nodes/{ORDERS}/tests?env={env}"))
        .await;
    let items = tests["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let u = items.iter().find(|t| t["unique_id"] == T_UNIQUE).unwrap();
    assert_eq!(u["test_type"], "unique");
    assert_eq!(u["severity"], "error");
    assert_eq!(u["last"]["status"], "fail");
    assert_eq!(u["history"].as_array().unwrap().len(), 2);
    let n = items.iter().find(|t| t["unique_id"] == T_NOT_NULL).unwrap();
    assert_eq!(n["severity"], "warn");

    let lin = e
        .ok(&format!(
            "/catalog/lineage?env={env}&node={ORDERS}&up=1&down=0"
        ))
        .await;
    let ids: Vec<&str> = lin["lineage"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["unique_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [ORDERS, STG, SRC]);
    assert_eq!(lin["lineage"]["edges"].as_array().unwrap().len(), 2);
    assert_eq!(lin["health"][ORDERS], "tests_failing");
    assert_eq!(lin["health"][SRC], "unknown");

    // A source with no freshness rule: 200 and "not configured".
    let fr = e
        .ok(&format!("/catalog/nodes/{SRC}/freshness?env={env}"))
        .await;
    assert_eq!(fr["current"]["status"], "not_configured");
    assert_eq!(fr["current"]["resource_type"], "source");

    // A node the release dropped but whose history is kept: 200, `in_release` false.
    e.record(
        Uuid::new_v4(),
        3,
        &[("model.shop.old", "success", 1.0, None, "")],
    )
    .await;
    let old = e
        .ok(&format!("/catalog/nodes/model.shop.old?env={env}"))
        .await;
    assert_eq!(old["in_release"], false);
    let (s, b) = e
        .get(
            &e.admin,
            &format!("/catalog/nodes/model.shop.nope?env={env}"),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("node_not_found"))
    );
    let (s, b) = e
        .get(
            &e.admin,
            &format!("/catalog/lineage?env={env}&node=model.shop.nope"),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("node_not_found"))
    );
    // A release with no manifest: 409.
    sqlx::query("DELETE FROM dbt.release_manifests WHERE release_id = $1")
        .bind(e.release)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = e.get(&e.admin, &format!("/catalog?env={env}")).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("manifest_unavailable"))
    );
}

#[tokio::test]
async fn another_workspace_gets_404_everywhere() {
    let e = Env::new().await;
    e.record(Uuid::new_v4(), 5, &[(ORDERS, "error", 1.0, None, "boom")])
        .await;
    // A second workspace with its own admin.
    let other = Fixture::new().await;
    other.set_feature(true).await;
    let stranger = other.member("ws_admin").await;
    let (p, env) = (e.project, e.env);
    for rest in [
        format!("/projects/{p}/health?env={env}"),
        format!("/projects/{p}/health/failures?env={env}"),
        format!("/projects/{p}/catalog?env={env}"),
        format!("/projects/{p}/catalog/nodes/{ORDERS}?env={env}"),
        format!("/projects/{p}/catalog/nodes/{ORDERS}/history?env={env}"),
        format!("/projects/{p}/catalog/nodes/{ORDERS}/tests?env={env}"),
        format!("/projects/{p}/catalog/nodes/{ORDERS}/freshness?env={env}"),
        format!("/projects/{p}/freshness?env={env}"),
        format!("/projects/{p}/catalog/lineage?env={env}&node={ORDERS}"),
        // The release is the first workspace's, the project the stranger's own.
        format!("/projects/{p}/catalog?env={env}&release={}", e.release),
    ] {
        let (s, b) = other
            .send_json("GET", &rest, Some(&stranger), true, "")
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}: {b}");
    }
    // The stranger's own project does not show our environment or release either.
    let eng = engine(&other, other.ws.0, "trino", Some("ranger"), 1).await;
    let (s, mine) = other
        .send_json(
            "POST",
            "/projects",
            Some(&stranger),
            true,
            &json!({"name": "Mine", "repo_url": "https://git.example.test:1/acme/mine.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{mine}");
    let mine = mine["id"].as_str().unwrap();
    for rest in [
        format!("/projects/{mine}/health?env={env}"),
        format!("/projects/{mine}/catalog?env={env}"),
        format!("/projects/{mine}/freshness?env={env}"),
        format!("/projects/{mine}/catalog/nodes/{ORDERS}/history?env={env}"),
    ] {
        let (s, b) = other
            .send_json("GET", &rest, Some(&stranger), true, "")
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}: {b}");
    }
    // The summary of the other workspace counts none of our projects.
    let (s, sm) = other
        .send_json("GET", "/health/summary", Some(&stranger), true, "")
        .await;
    assert_eq!(s, StatusCode::OK, "{sm}");
    assert!(sm["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["project_id"] != p.to_string()));
}

#[tokio::test]
async fn health_needs_dbt_read_and_run_read_and_the_catalog_only_dbt_read() {
    let e = Env::new().await;
    let env = e.env;
    let health = [
        "/health".to_string(),
        "/health/failures".to_string(),
        format!("/catalog/nodes/{ORDERS}/history?env={env}"),
        format!("/catalog/nodes/{ORDERS}/tests?env={env}"),
    ];
    let catalog = [
        format!("/catalog?env={env}"),
        format!("/catalog/nodes/{ORDERS}?env={env}"),
        format!("/catalog/lineage?env={env}&node={ORDERS}"),
        format!("/catalog/nodes/{ORDERS}/freshness?env={env}"),
        format!("/freshness?env={env}"),
    ];
    e.record(Uuid::new_v4(), 5, &[(ORDERS, "success", 1.0, None, "")])
        .await;
    // dbt:read without dbt:run:read.
    let reader = e.fx.member(&only_role("dbt:job:read")).await;
    // dbt:run:read without dbt:read.
    let runs_only = e.fx.member(&noread_role("dbt:run:read")).await;
    // Both.
    let both = e.fx.member(&only_role("dbt:run:read")).await;
    for rest in &health {
        assert_eq!(
            e.get(&reader, rest).await.0,
            StatusCode::FORBIDDEN,
            "reader {rest}"
        );
        assert_eq!(
            e.get(&runs_only, rest).await.0,
            StatusCode::FORBIDDEN,
            "runs-only {rest}"
        );
        assert_eq!(e.get(&both, rest).await.0, StatusCode::OK, "both {rest}");
    }
    for rest in &catalog {
        assert_eq!(
            e.get(&reader, rest).await.0,
            StatusCode::OK,
            "reader {rest}"
        );
        assert_eq!(
            e.get(&runs_only, rest).await.0,
            StatusCode::FORBIDDEN,
            "runs-only {rest}"
        );
    }
    let (s, _) =
        e.fx.send_json("GET", "/health/summary", Some(&reader), true, "")
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) =
        e.fx.send_json("GET", "/health/summary", Some(&both), true, "")
            .await;
    assert_eq!(s, StatusCode::OK);
}

// ── P4.5 PR-C: freshness ────────────────────────────────────────────────────────────────────

const LATE: &str = "source.shop.raw.payments";
const NEVER: &str = "source.shop.raw.refunds";

/// The manifest of `manifest()` plus two sources with a rule: `payments` (warn 6 h, error 1 d on
/// `_loaded_at`) and `refunds` (error after 2 h), the second of which no run ever checks.
fn manifest_with_rules() -> Value {
    let mut m = manifest();
    m["sources"][LATE] = json!({"name": "payments", "source_name": "raw", "package_name": "shop",
        "loaded_at_field": "_loaded_at", "original_file_path": "models/sources.yml",
        "freshness": {"warn_after": {"count": 6, "period": "hour"},
                      "error_after": {"count": 1, "period": "day"}}});
    m["sources"][NEVER] = json!({"name": "refunds", "source_name": "raw", "package_name": "shop",
        "original_file_path": "models/sources.yml",
        "freshness": {"warn_after": {"count": null, "period": null},
                      "error_after": {"count": 2, "period": "hour"}}});
    m
}

/// A `sources.json` written at `at` with `payments` in `status` (`pass`, `warn`, `error` or
/// `runtime error`) and that many seconds late.
fn sources_json(at: chrono::DateTime<Utc>, status: &str, lag_s: i64) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "metadata": {"generated_at": at.to_rfc3339()},
        "results": [{"unique_id": LATE, "status": status,
            "max_loaded_at": (at - Days::seconds(lag_s)).to_rfc3339(),
            "snapshotted_at": at.to_rfc3339(),
            "max_loaded_at_time_ago_in_s": lag_s as f64,
            "error": if status == "runtime error" { json!("Database Error (models/sources.yml)\n boom") } else { Value::Null }}]
    }))
    .unwrap()
}

impl Env {
    async fn set_manifest(&self, m: &Value) {
        sqlx::query("UPDATE dbt.release_manifests SET content = $2 WHERE release_id = $1")
            .bind(self.release)
            .bind(serde_json::to_vec(m).unwrap())
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
        *self.pod.manifest.lock().unwrap() = Some(serde_json::to_vec(m).unwrap());
    }

    /// Hand one `sources.json` result to the repo, as the runner does after a step.
    async fn check(&self, at: chrono::DateTime<Utc>, status: &str, lag_s: i64) {
        let r = freshness::parse(
            &sources_json(at, status, lag_s),
            Some(&manifest_with_rules()),
        );
        self.fx
            .state
            .jobs
            .repo
            .freshness()
            .record(
                &RunInfo {
                    run_id: Uuid::new_v4(),
                    project_id: self.project,
                    environment_id: self.env,
                    release_id: Some(self.release),
                    ended_at: at,
                },
                at,
                &r,
            )
            .await
            .unwrap();
    }

    async fn alerts(&self) -> Vec<(String, bool)> {
        sqlx::query_as(
            "SELECT status, resolved_at IS NOT NULL FROM dbt.freshness_alerts \
             WHERE environment_id = $1 ORDER BY opened_at",
        )
        .bind(self.env)
        .fetch_all(&self.fx.db.pool)
        .await
        .unwrap()
    }

    async fn inbox(&self, who: &User) -> Vec<Value> {
        let (s, b) = self
            .fx
            .send_json("GET", "/inbox", Some(who), true, "{}")
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "freshness_late")
            .cloned()
            .collect()
    }
}

#[tokio::test]
async fn a_run_that_leaves_sources_json_sets_freshness_everywhere_it_shows() {
    let e = Env::new().await;
    e.set_manifest(&manifest_with_rules()).await;
    let at = Utc::now() - Days::minutes(2);
    *e.pod.sources.lock().unwrap() = Some(sources_json(at, "warn", 8 * 3600));
    // No run_results.json at all (`dbt source freshness` writes only sources.json).
    let job = e.job().await;
    let run = e.run(&job, "source freshness").await;
    let env = e.env;

    let fr = e
        .ok(&format!("/catalog/nodes/{LATE}/freshness?env={env}"))
        .await;
    let cur = &fr["current"];
    assert_eq!(cur["status"], "warn", "{fr}");
    assert_eq!(cur["lag_s"], 8 * 3600);
    assert_eq!(cur["check_run_id"], run.to_string());
    assert_eq!(cur["name"], "raw.payments");
    assert_eq!(cur["policy"]["warn_after_s"], 6 * 3600);
    assert_eq!(cur["policy"]["error_after_s"], 24 * 3600);
    assert_eq!(cur["policy"]["column"], "_loaded_at");
    assert_eq!(cur["policy"]["measure"], "loaded_at_field");
    assert_eq!(fr["points"].as_array().unwrap().len(), 1);

    // The list: the late one first, the rule nobody has checked is `unknown`, in that order.
    let list = e.ok(&format!("/freshness?env={env}")).await;
    let got: Vec<(&str, &str)> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["unique_id"].as_str().unwrap(),
                i["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(got, [(LATE, "warn"), (NEVER, "unknown")]);
    let only: Value = e.ok(&format!("/freshness?env={env}&status=unknown")).await;
    assert_eq!(only["items"].as_array().unwrap().len(), 1);

    // The catalog rows: checked, never checked, and no rule at all (no error).
    let rows = e.cat("&type=source").await;
    let by = |id: &str| {
        rows["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["unique_id"] == id)
            .unwrap_or_else(|| panic!("{id} in {rows}"))["freshness"]
            .clone()
    };
    assert_eq!(by(LATE), "warn");
    assert_eq!(by(NEVER), "unknown");
    assert_eq!(by(SRC), "not_configured");
    let node = e.ok(&format!("/catalog/nodes/{LATE}?env={env}")).await;
    assert_eq!(node["freshness"], "warn", "{node}");
    // A source with no rule: its freshness answers, `not_configured`, no error.
    let none = e
        .ok(&format!("/catalog/nodes/{SRC}/freshness?env={env}"))
        .await;
    assert_eq!(none["current"]["status"], "not_configured");
    assert!(none["current"]["policy"].is_null());

    // Health: the project page lists it, the summary counts it.
    let h = e.ok(&format!("/health?env={env}")).await;
    assert_eq!(h["freshness_total"], 2, "{h}");
    assert_eq!(h["freshness"][0]["unique_id"], LATE);
    let (s, sm) =
        e.fx.send_json("GET", "/health/summary", Some(&e.admin), true, "")
            .await;
    assert_eq!(s, StatusCode::OK, "{sm}");
    let counts = &sm["freshness"];
    assert!(counts["warn"].as_i64().unwrap() >= 1, "{sm}");

    // The inbox says so once.
    let inbox = e.inbox(&e.admin).await;
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert_eq!(inbox[0]["status"], "warn");
    assert!(inbox[0]["title"].as_str().unwrap().contains("raw.payments"));
}

#[tokio::test]
async fn lateness_is_told_once_and_again_only_after_it_cleared() {
    let e = Env::new().await;
    e.set_manifest(&manifest_with_rules()).await;
    let now = Utc::now();
    let t = move |m: i64| now - Days::minutes(60 - m);
    // Late on three checks in a row (and worse on the third): one item, not three.
    e.check(t(1), "warn", 7 * 3600).await;
    e.check(t(2), "warn", 8 * 3600).await;
    let first = e.inbox(&e.admin).await;
    assert_eq!(first.len(), 1);
    e.check(t(3), "error", 25 * 3600).await;
    assert_eq!(e.alerts().await, [("error".to_string(), false)]);
    let worse = e.inbox(&e.admin).await;
    assert_eq!(
        (worse.len(), worse[0]["status"].as_str()),
        (1, Some("error"))
    );
    // The same file read again (a later step of the run) changes nothing, not even the points.
    e.check(t(3), "error", 25 * 3600).await;
    let points: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.freshness_points WHERE environment_id = $1 AND unique_id = $2",
    )
    .bind(e.env)
    .bind(LATE)
    .fetch_one(&e.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(points, 3);
    // An older measurement than the state does not move it.
    e.check(t(0), "pass", 60).await;
    assert_eq!(e.alerts().await, [("error".to_string(), false)]);
    // Unreadable: neither closes nor opens anything.
    e.check(t(4), "runtime error", 0).await;
    assert_eq!(e.alerts().await, [("error".to_string(), false)]);
    let cur = e
        .ok(&format!("/catalog/nodes/{LATE}/freshness?env={}", e.env))
        .await;
    assert_eq!(cur["current"]["status"], "unknown");
    assert!(!cur["current"]["error"].as_str().unwrap().contains('/'));
    // Fresh again: the item goes away.
    e.check(t(5), "pass", 600).await;
    assert!(e.inbox(&e.admin).await.is_empty());
    assert_eq!(e.alerts().await, [("error".to_string(), true)]);
    // Late again: a second item.
    e.check(t(6), "warn", 7 * 3600).await;
    assert_eq!(
        e.alerts().await,
        [("error".to_string(), true), ("warn".to_string(), false)]
    );
    assert_eq!(e.inbox(&e.admin).await.len(), 1);
    // Whoever cannot read runs does not hear of it.
    let reader = e.fx.member(&only_role("dbt:job:read")).await;
    assert!(e.inbox(&reader).await.is_empty());
    let runs = e.fx.member(&only_role("dbt:run:read")).await;
    assert_eq!(e.inbox(&runs).await.len(), 1);
    // The other workspace's inbox never carries it.
    let other = Fixture::new().await;
    other.set_feature(true).await;
    let stranger = other.member("ws_admin").await;
    let (_, b) = other
        .send_json("GET", "/inbox", Some(&stranger), true, "{}")
        .await;
    assert!(b["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["kind"] != "freshness_late"));
    // Old points and closed alerts are pruned; an open one stays.
    sqlx::query(
        "UPDATE dbt.freshness_points SET at = at - interval '40 days' WHERE environment_id = $1",
    )
    .bind(e.env)
    .execute(&e.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE dbt.freshness_alerts SET resolved_at = now() - interval '400 days' WHERE environment_id = $1 AND resolved_at IS NOT NULL")
        .bind(e.env)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    e.fx.state.jobs.repo.freshness().prune(180).await.unwrap();
    assert_eq!(e.alerts().await, [("warn".to_string(), false)]);
}

#[tokio::test]
async fn a_source_without_a_rule_or_a_check_is_not_an_error() {
    let e = Env::new().await;
    // The default manifest has one source and no rule; no run has left a sources.json.
    let env = e.env;
    let list = e.ok(&format!("/freshness?env={env}")).await;
    assert!(list["items"].as_array().unwrap().is_empty());
    assert!(list["next_cursor"].is_null());
    let (s, b) = e
        .get(&e.admin, &format!("/freshness?env={env}&cursor=zz"))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let (s, b) = e
        .get(&e.admin, &format!("/freshness?env={env}&status=late"))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    // A source in sources.json that the manifest does not know (a stale file) is kept as it is.
    e.set_manifest(&manifest_with_rules()).await;
    let r = freshness::parse(&sources_json(Utc::now(), "pass", 10), None);
    assert_eq!(r[0].status, DbtFreshnessStatus::Fresh);
    let _: &SourceResult = &r[0];
    let (s, b) = e
        .get(
            &e.admin,
            &format!("/catalog/nodes/{NEVER}/freshness?env={env}"),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["current"]["status"], "unknown");
    assert_eq!(b["current"]["policy"]["error_after_s"], 7200);
    assert!(b["current"]["policy"]["warn_after_s"].is_null());
    let (s, _) = e
        .get(
            &e.admin,
            &format!("/catalog/nodes/source.shop.raw.nope/freshness?env={env}"),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ── P4.5 PR-C2: the freshness snippet and "Check now" ───────────────────────────────────────

impl Env {
    async fn post(&self, who: &User, rest: &str, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}{rest}", self.project),
                Some(who),
                true,
                &body.to_string(),
            )
            .await
    }
    async fn wait_run(&self, run: &str) {
        for _ in 0..200 {
            let r = self.ok(&format!("/runs/{run}")).await;
            if matches!(
                r["status"].as_str(),
                Some("success" | "error" | "timed_out")
            ) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("run {run} never ended");
    }
}

#[tokio::test]
async fn the_snippet_inserts_or_replaces_a_rule_and_writes_nothing() {
    let e = Env::new().await;
    e.set_manifest(&manifest_with_rules()).await;
    // A source with no rule: insert, in the units dbt wants.
    let (s, b) = e
        .post(
            &e.admin,
            "/freshness/snippet",
            json!({"node": SRC, "warn_after_s": 43200, "error_after_s": 90000,
                   "measure": "loaded_at_field", "column": "updated_at"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["action"], "insert", "{b}");
    assert_eq!(b["path"], "models/sources.yml");
    assert_eq!(
        b["yaml"],
        "freshness:\n  warn_after: {count: 12, period: hour}\n  error_after: {count: 25, period: hour}\nloaded_at_field: updated_at\n"
    );
    // A source that has one: replace; the column it already has is kept when none is given.
    let (s, b) = e
        .post(
            &e.admin,
            "/freshness/snippet",
            json!({"node": LATE, "error_after_s": 172800, "measure": "loaded_at_field"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["action"], "replace", "{b}");
    assert_eq!(
        b["yaml"],
        "freshness:\n  error_after: {count: 2, period: day}\nloaded_at_field: _loaded_at\n"
    );
    // Refused: unknown node, a model, no column, bad numbers, a column that is not a name.
    let cases = [
        (
            json!({"node": "source.shop.raw.nope", "warn_after_s": 60, "measure": "loaded_at_field", "column": "c"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"node": ORDERS, "warn_after_s": 60, "measure": "loaded_at_field", "column": "c"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"node": SRC, "warn_after_s": 60, "measure": "loaded_at_field"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"node": SRC, "measure": "loaded_at_field", "column": "c"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"node": SRC, "warn_after_s": 0, "measure": "loaded_at_field", "column": "c"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"node": SRC, "warn_after_s": 600, "error_after_s": 60, "measure": "loaded_at_field", "column": "c"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"node": SRC, "warn_after_s": 60, "measure": "loaded_at_field", "column": "a: b\nc"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"node": SRC, "warn_after_s": 60, "measure": "last_success"}),
            StatusCode::BAD_REQUEST,
        ),
    ];
    for (body, want) in cases {
        let (s, b) = e.post(&e.admin, "/freshness/snippet", body.clone()).await;
        assert_eq!(s, want, "{body}: {b}");
    }
}

#[tokio::test]
async fn check_now_queues_a_source_freshness_run_and_one_at_a_time() {
    let e = Env::new().await;
    e.set_manifest(&manifest_with_rules()).await;
    let url = format!("/environments/{}/freshness/check", e.env);
    // A named source: the run is `source freshness --select source:…`.
    let (s, b) = e.post(&e.admin, &url, json!({"select": [LATE]})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let run = b["run_id"].as_str().unwrap().to_string();
    e.wait_run(&run).await;
    let r = e.ok(&format!("/runs/{run}")).await;
    assert_eq!(r["status"], "success", "{r}");
    let steps: Vec<String> =
        sqlx::query_scalar("SELECT unnest(steps_override) FROM dbt.job_runs WHERE id = $1")
            .bind(run.parse::<Uuid>().unwrap())
            .fetch_all(&e.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        steps,
        ["source freshness --select source:shop.raw.payments"]
    );
    // The run is of its own kind and belongs to no job.
    assert_eq!(r["kind"], "freshness", "{r}");
    assert!(r["job_id"].is_null(), "{r}");
    // It names the environment it checked.
    assert_eq!(r["env"]["id"], json!(e.env), "{r}");
    assert!(r["env"]["name"].is_string(), "{r}");
    let jobs = e.ok("/jobs").await;
    assert!(jobs.to_string().find("__freshness").is_none(), "{jobs}");
    // Everything with a rule.
    let (s, b) = e.post(&e.admin, &url, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    e.wait_run(b["run_id"].as_str().unwrap()).await;
    // While one runs, a second is refused.
    sqlx::query("UPDATE dbt.job_runs SET status = 'running' WHERE id = $1")
        .bind(run.parse::<Uuid>().unwrap())
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = e.post(&e.admin, &url, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "freshness_check_running", "{b}");
    // Refused before anything runs: a source without a rule, a bad id, an empty list.
    for (body, code) in [
        (json!({"select": [SRC]}), StatusCode::CONFLICT),
        (
            json!({"select": ["source.shop.raw.payments; rm -rf /"]}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"select": [ORDERS]}), StatusCode::BAD_REQUEST),
        (json!({"select": []}), StatusCode::BAD_REQUEST),
    ] {
        let (s, b) = e.post(&e.admin, &url, body.clone()).await;
        assert_eq!(s, code, "{body}: {b}");
    }
}

#[tokio::test]
async fn a_freshness_check_is_no_job_and_leaves_environment_health_and_state_alone() {
    let e = Env::new().await;
    e.set_manifest(&manifest_with_rules()).await;
    let env_url = format!("/environments/{}", e.env);
    let jobs_before = e.ok("/jobs").await;
    let env_before = e.ok(&env_url).await;
    let health_before = e.ok(&format!("/health?env={}", e.env)).await;
    let url = format!("{env_url}/freshness/check");
    e.fx.drain_audit().await;
    let (s, b) = e.post(&e.admin, &url, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let run = b["run_id"].as_str().unwrap().to_string();
    e.wait_run(&run).await;
    let run_id: Uuid = run.parse().unwrap();
    // A successful check that kept a manifest must not become the state of the environment.
    sqlx::query(
        "INSERT INTO dbt.job_run_artifacts (run_id, name, size, content) \
         VALUES ($1, 'manifest.json', 2, '{}') ON CONFLICT DO NOTHING",
    )
    .bind(run_id)
    .execute(&e.fx.db.pool)
    .await
    .unwrap();
    let (kind, job, purpose): (String, Option<Uuid>, String) =
        sqlx::query_as("SELECT triggered_kind, job_id, purpose FROM dbt.job_runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&e.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        (kind.as_str(), job, purpose.as_str()),
        ("user", None, "freshness")
    );
    // The run is listed in Runs with its kind, and counts as no job.
    let runs = e.ok("/runs").await;
    let listed = runs["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == run.as_str())
        .unwrap_or_else(|| panic!("{runs}"));
    assert_eq!(listed["kind"], "freshness");
    assert!(listed["job_id"].is_null());
    assert_eq!(e.ok("/jobs").await, jobs_before);
    let env_after = e.ok(&env_url).await;
    assert_eq!(
        env_after["job_count"], env_before["job_count"],
        "{env_after}"
    );
    assert_eq!(env_after["state"], env_before["state"], "{env_after}");
    let health_after = e.ok(&format!("/health?env={}", e.env)).await;
    assert_eq!(
        health_after["totals"], health_before["totals"],
        "{health_after}"
    );
    // The check is audited.
    let events = e.fx.drain_audit().await;
    assert!(
        events.iter().any(|ev| matches!(ev, egret_audit::AuditEvent::Mutation {
            action, resource_id, ..
        } if action == "dbt_freshness:check" && resource_id.as_deref() == Some(&e.env.to_string()))),
        "no dbt_freshness:check audit event"
    );
    // Nothing holds the environment back: deleting it succeeds and takes the check with it.
    let (s, b) =
        e.fx.send_json(
            "DELETE",
            &format!("/projects/{}{env_url}", e.project),
            Some(&e.admin),
            true,
            "",
        )
        .await;
    assert!(s.is_success(), "{s}: {b}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE id = $1")
        .bind(run_id)
        .fetch_one(&e.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn eight_checks_at_once_are_refused_while_one_is_active() {
    let e = Env::new().await;
    e.set_manifest(&manifest_with_rules()).await;
    let url = format!("/environments/{}/freshness/check", e.env);
    // One check is running: all eight at once are refused and none queues a run.
    sqlx::query(
        "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, triggered_kind, \
         purpose, started_at) VALUES ($1, NULL, $2, 'running', 'user', 'freshness', now())",
    )
    .bind(e.project)
    .bind(e.env)
    .execute(&e.fx.db.pool)
    .await
    .unwrap();
    let all = (0..8).map(|_| e.post(&e.admin, &url, json!({})));
    for (s, b) in futures_util::future::join_all(all).await {
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        assert_eq!(b["code"], "freshness_check_running", "{b}");
    }
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.job_runs WHERE environment_id = $1 AND purpose = 'freshness'",
    )
    .bind(e.env)
    .fetch_one(&e.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
    // The database itself refuses a second active check of the environment.
    let second = sqlx::query(
        "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, triggered_kind, \
         purpose) VALUES ($1, NULL, $2, 'queued', 'user', 'freshness')",
    )
    .bind(e.project)
    .bind(e.env)
    .execute(&e.fx.db.pool)
    .await;
    assert!(second.is_err());
}

/// One finished run of `env`; `purpose` `job` needs a `job`, `freshness` has none.
async fn finished_run(e: &Env, job: Option<Uuid>, ago_min: i64, with_manifest: bool) -> Uuid {
    let purpose = if job.is_some() { "job" } else { "freshness" };
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, triggered_kind, \
         purpose, queued_at, finished_at) \
         VALUES ($1, $2, $3, 'success', 'user', $4, now() - make_interval(mins => $5::int), \
                 now() - make_interval(mins => $5::int)) RETURNING id",
    )
    .bind(e.project)
    .bind(job)
    .bind(e.env)
    .bind(purpose)
    .bind(ago_min as i32)
    .fetch_one(&e.fx.db.pool)
    .await
    .unwrap();
    if with_manifest {
        sqlx::query(
            "INSERT INTO dbt.job_run_artifacts (run_id, name, size, content) \
             VALUES ($1, 'manifest.json', 2, '{}')",
        )
        .bind(id)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    }
    id
}

async fn exists(e: &Env, run: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM dbt.job_runs WHERE id = $1)")
        .bind(run)
        .fetch_one(&e.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn retain_freshness_keeps_the_newest_checks_of_each_environment_and_the_active_ones() {
    let e = Env::new().await;
    let repo = &e.fx.state.jobs.repo;
    let mut ids = Vec::new();
    for i in 0..35 {
        // Oldest first: 35 minutes ago, down to 1 minute ago.
        ids.push(finished_run(&e, None, 35 - i, false).await);
    }
    let active: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, triggered_kind, \
         purpose, queued_at) VALUES ($1, NULL, $2, 'running', 'user', 'freshness', \
         now() - interval '2 days') RETURNING id",
    )
    .bind(e.project)
    .bind(e.env)
    .fetch_one(&e.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(repo.retain_freshness(e.env, 30).await.unwrap(), 5);
    for old in &ids[..5] {
        assert!(!exists(&e, *old).await, "the 5 oldest are gone");
    }
    for kept in &ids[5..] {
        assert!(exists(&e, *kept).await, "the newest 30 stay");
    }
    assert!(exists(&e, active).await, "a running check is never deleted");
    // Another environment's checks are not counted.
    assert_eq!(repo.retain_freshness(Uuid::new_v4(), 30).await.unwrap(), 0);
    assert_eq!(repo.retain_freshness(e.env, 30).await.unwrap(), 0);
}

#[tokio::test]
async fn a_freshness_check_never_holds_a_job_run_back_from_retention() {
    let e = Env::new().await;
    let job: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.jobs (project_id, environment_id, name, steps) \
         VALUES ($1, $2, 'nightly', ARRAY['build']) RETURNING id",
    )
    .bind(e.project)
    .bind(e.env)
    .fetch_one(&e.fx.db.pool)
    .await
    .unwrap();
    // The job's oldest run kept the environment's newest manifest; a newer check also kept one
    // (dbt writes a manifest when it checks sources), and the job's newest success has none.
    let state_run = finished_run(&e, Some(job), 30, true).await;
    let newest_success = finished_run(&e, Some(job), 10, false).await;
    let check = finished_run(&e, None, 5, true).await;
    let (n,) = (e.fx.state.jobs.repo.retain(job, 0).await.unwrap(),);
    assert_eq!(n, 0, "the newest success and the state run both stay");
    assert!(exists(&e, newest_success).await);
    assert!(
        exists(&e, state_run).await,
        "the check's manifest must not be what is kept"
    );
    assert!(exists(&e, check).await, "a check is not a run of the job");
}

#[tokio::test]
async fn check_now_says_when_nothing_is_configured_or_the_environment_is_not_pinned() {
    let e = Env::new().await;
    let url = format!("/environments/{}/freshness/check", e.env);
    // The default manifest has no rule at all.
    let (s, b) = e.post(&e.admin, &url, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "freshness_not_configured", "{b}");
    sqlx::query("UPDATE dbt.environments SET release_id = NULL WHERE id = $1")
        .bind(e.env)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = e.post(&e.admin, &url, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "not_pinned", "{b}");
}

#[tokio::test]
async fn freshness_snippet_and_check_need_their_permissions_and_stay_in_the_workspace() {
    let e = Env::new().await;
    e.set_manifest(&manifest_with_rules()).await;
    let snippet =
        json!({"node": SRC, "warn_after_s": 60, "measure": "loaded_at_field", "column": "c"});
    let url = format!("/environments/{}/freshness/check", e.env);
    // dbt:job:run alone cannot write a rule; dbt:job:read cannot check.
    let runner = e.fx.member(&only_role("dbt:job:run")).await;
    let reader = e.fx.member(&only_role("dbt:job:read")).await;
    let (s, b) = e.post(&runner, "/freshness/snippet", snippet.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = e.post(&reader, &url, json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = e.post(&runner, &url, json!({"select": [LATE]})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    e.wait_run(b["run_id"].as_str().unwrap()).await;
    // Another workspace: 404 for the project, and for our environment under its own project.
    let other = Fixture::new().await;
    other.set_feature(true).await;
    let stranger = other.member("ws_admin").await;
    for rest in [
        format!("/projects/{}/freshness/snippet", e.project),
        format!("/projects/{}{url}", e.project),
    ] {
        let body = if rest.ends_with("snippet") {
            snippet.to_string()
        } else {
            "{}".into()
        };
        let (s, b) = other
            .send_json("POST", &rest, Some(&stranger), true, &body)
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}: {b}");
    }
    let eng = engine(&other, other.ws.0, "trino", Some("ranger"), 1).await;
    let (s, mine) = other
        .send_json(
            "POST",
            "/projects",
            Some(&stranger),
            true,
            &json!({"name": "Mine", "repo_url": "https://git.example.test:1/acme/mine.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{mine}");
    let (s, b) = other
        .send_json(
            "POST",
            &format!("/projects/{}{url}", mine["id"].as_str().unwrap()),
            Some(&stranger),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

/// F-18: Health counted jobs as pipelines and never filled the partition grid, so a production
/// environment with pipelines read "0 of 0" and "No pipeline has partitions".
#[tokio::test]
async fn health_counts_the_pipelines_of_the_release_and_shows_their_partitions() {
    let e = Env::new().await;
    // Days inside the window, not its edges: the test must not flake when UTC midnight passes
    // between the inserts and the request.
    let today = Utc::now().date_naive();
    let (failed_day, ready_day) = (
        today - chrono::Duration::days(3),
        today - chrono::Duration::days(2),
    );
    for (key, status) in [(failed_day, "failed"), (ready_day, "ready")] {
        sqlx::query(
            "INSERT INTO dbt.partition_state \
             (environment_id, project_id, pipeline, partition_key, status, updated_at) \
             VALUES ($1, $2, 'orders', $3, $4, now())",
        )
        .bind(e.env)
        .bind(e.project)
        .bind(key.to_string())
        .bind(status)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    }
    let (s, sm) =
        e.fx.send_json("GET", "/health/summary", Some(&e.admin), true, "")
            .await;
    assert_eq!(s, StatusCode::OK, "{sm}");
    assert_eq!(sm["pipelines"]["total"], 2);
    assert_eq!(sm["pipelines"]["failing"], 1);
    assert_eq!(sm["projects"][0]["health"], "failing");

    let h = e.ok("/health").await;
    let rows = h["partitions"].as_array().unwrap();
    let names: Vec<&str> = rows
        .iter()
        .map(|r| r["pipeline"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["adhoc", "orders"]);
    assert_eq!(rows[0]["cells"].as_array().unwrap().len(), 0);
    let cells = rows[1]["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 7);
    let status_of = |d: chrono::NaiveDate| {
        cells
            .iter()
            .find(|c| c["key"] == d.to_string())
            .map(|c| c["status"].clone())
    };
    assert_eq!(status_of(failed_day), Some(json!("failed")));
    assert_eq!(status_of(ready_day), Some(json!("ready")));
    assert_eq!(cells[0]["status"], "missing");
}

/// #1176: a pipeline without partitions is failing when its latest finished run failed, and the
/// tile and the project row follow the same rule, so they cannot disagree.
#[tokio::test]
async fn a_pipeline_without_partitions_is_failing_when_its_latest_run_failed() {
    let e = Env::new().await;
    let run = |status: &'static str, ago_min: i32| {
        let (pool, project, env, release) = (e.fx.db.pool.clone(), e.project, e.env, e.release);
        async move {
            sqlx::query(
                "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, release_id, \
                 status, triggered_kind, started_at, finished_at) \
                 VALUES ($1, $2, 'adhoc', $3, $4, 'user', now() - make_interval(mins => $5), \
                 now() - make_interval(mins => $5))",
            )
            .bind(project)
            .bind(env)
            .bind(release)
            .bind(status)
            .bind(ago_min)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let read = || async {
        let (s, sm) =
            e.fx.send_json("GET", "/health/summary", Some(&e.admin), true, "")
                .await;
        assert_eq!(s, StatusCode::OK, "{sm}");
        sm
    };
    // Nothing ran: nothing is failing.
    let sm = read().await;
    assert_eq!(sm["pipelines"]["failing"], 0);
    assert_eq!(sm["projects"][0]["health"], "ok");

    run("error", 10).await;
    let sm = read().await;
    assert_eq!(sm["pipelines"]["total"], 2);
    assert_eq!(sm["pipelines"]["failing"], 1);
    assert_eq!(sm["projects"][0]["health"], "failing");

    // A later success ends it.
    run("success", 1).await;
    let sm = read().await;
    assert_eq!(sm["pipelines"]["failing"], 0);
    assert_eq!(sm["projects"][0]["health"], "ok");
}

/// #1176: a failed run nobody re-ran stops counting once it is older than the 7-day grid.
#[tokio::test]
async fn a_failed_run_older_than_the_grid_no_longer_makes_a_pipeline_failing() {
    let e = Env::new().await;
    let insert = |status: &'static str, ago_min: i32| {
        let (pool, project, env, release) = (e.fx.db.pool.clone(), e.project, e.env, e.release);
        async move {
            sqlx::query(
                "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, release_id, \
                 status, triggered_kind, started_at, finished_at) \
                 VALUES ($1, $2, 'adhoc', $3, $4, 'user', now() - make_interval(mins => $5), \
                 now() - make_interval(mins => $5))",
            )
            .bind(project)
            .bind(env)
            .bind(release)
            .bind(status)
            .bind(ago_min)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let failing = || async {
        let (s, sm) =
            e.fx.send_json("GET", "/health/summary", Some(&e.admin), true, "")
                .await;
        assert_eq!(s, StatusCode::OK, "{sm}");
        sm["pipelines"]["failing"].as_i64().unwrap()
    };
    // Six days ago: inside the window. Eight days ago: outside it.
    insert("error", 6 * 24 * 60).await;
    assert_eq!(failing().await, 1);
    // Only this test's environment: the tests of one binary share a database, and a delete by
    // pipeline name alone removed the `adhoc` runs the other tests had just seeded.
    sqlx::query("DELETE FROM dbt.job_runs WHERE environment_id = $1 AND pipeline_name = 'adhoc'")
        .bind(e.env)
        .execute(&e.fx.db.pool)
        .await
        .unwrap();
    insert("error", 8 * 24 * 60).await;
    assert_eq!(failing().await, 0);
}

/// #1182: the Health row of a failing pipeline says which run failed and why, from the same
/// batch as the failing flag.
#[tokio::test]
async fn a_failing_pipeline_row_names_its_latest_failed_run() {
    let e = Env::new().await;
    let insert = |status: &'static str, ago_min: i32, error: Option<String>| {
        let (pool, project, env, release) = (e.fx.db.pool.clone(), e.project, e.env, e.release);
        async move {
            let id: uuid::Uuid = sqlx::query_scalar(
                "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, release_id, \
                 status, triggered_kind, started_at, finished_at, error) \
                 VALUES ($1, $2, 'adhoc', $3, $4, 'user', now() - make_interval(mins => $5), \
                 now() - make_interval(mins => $5), $6) RETURNING id",
            )
            .bind(project)
            .bind(env)
            .bind(release)
            .bind(status)
            .bind(ago_min)
            .bind(error)
            .fetch_one(&pool)
            .await
            .unwrap();
            id
        }
    };
    let adhoc = || async {
        let h = e.ok("/health").await;
        h["partitions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["pipeline"] == "adhoc")
            .unwrap()
            .clone()
    };
    // Nothing ran: no reason.
    assert!(adhoc().await["last_run_failed"].is_null());

    // An error, with a long first line carrying a token and a path, and a second line.
    let long = format!(
        "dbt failed: Bearer abc123secret token=hunter2 {} /srv/work/models/x.sql\nsecond line",
        "x".repeat(400)
    );
    let err = insert("error", 30, Some(long)).await;
    let row = adhoc().await;
    let f = &row["last_run_failed"];
    assert_eq!(f["run_id"], err.to_string());
    assert_eq!(f["status"], "error");
    assert!(f["finished_at"].is_string(), "{f}");
    let short = f["error_short"].as_str().unwrap();
    assert!(short.chars().count() <= 300, "{short}");
    assert!(
        !short.contains('\n') && !short.contains("second line"),
        "{short}"
    );
    for leak in [
        "abc123secret",
        "hunter2",
        "/srv/work",
        "xxxxxxxxxxxxxxxxxxxxxxxx",
    ] {
        assert!(!short.contains(leak), "{short}");
    }
    assert!(short.starts_with("dbt failed:"), "{short}");

    // A later cancelled run is neither: the error is still the reason.
    insert("cancelled", 20, None).await;
    assert_eq!(adhoc().await["last_run_failed"]["run_id"], err.to_string());

    // A later timed_out run replaces it, with no error text.
    let slow = insert("timed_out", 10, None).await;
    let f = adhoc().await["last_run_failed"].clone();
    assert_eq!(f["run_id"], slow.to_string());
    assert_eq!(f["status"], "timed_out");
    assert!(f["error_short"].is_null(), "{f}");

    // A later success ends it.
    insert("success", 1, None).await;
    assert!(adhoc().await["last_run_failed"].is_null());
}

/// #1182: a failure older than the 7-day window gives no reason, as it gives no failing flag.
#[tokio::test]
async fn a_failed_run_older_than_the_grid_gives_no_reason() {
    let e = Env::new().await;
    sqlx::query(
        "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, release_id, \
         status, triggered_kind, started_at, finished_at, error) \
         VALUES ($1, $2, 'adhoc', $3, 'error', 'user', now() - interval '8 days', \
         now() - interval '8 days', 'boom')",
    )
    .bind(e.project)
    .bind(e.env)
    .bind(e.release)
    .execute(&e.fx.db.pool)
    .await
    .unwrap();
    let h = e.ok("/health").await;
    let row = h["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["pipeline"] == "adhoc")
        .unwrap();
    assert!(row["last_run_failed"].is_null(), "{row}");
}
