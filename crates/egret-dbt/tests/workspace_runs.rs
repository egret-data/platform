//! #1128: the workspace Runs list on a real database: `model=` filter, `progress` of a running
//! run, `triggered_by.asset`, the 400s that stay and the workspace boundary.

mod common;
use axum::http::StatusCode;
use common::{engine, noread_role, set_pipelines, Fixture, User};
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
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
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        if command.contains("progress") {
            for l in [
                "1 of 2 START sql table model s.stg_orders",
                "1 of 2 OK created sql view model s.stg_orders [OK in 0.1s]",
                "2 of 2 OK created sql table model s.orders [OK in 0.3s]",
            ] {
                let _ = logs.send(("info".into(), l.into()));
            }
        }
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
        set_pipelines(&sha, &[]);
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
}

impl Env {
    async fn runs(&self, who: &User, q: &str) -> (StatusCode, Value) {
        self.fx
            .send_json("GET", &format!("/runs?{q}"), Some(who), true, "")
            .await
    }
    async fn runs_ok(&self, q: &str) -> Value {
        let (s, b) = self.runs(&self.admin, q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {b}");
        b
    }
    fn ids(page: &Value) -> Vec<String> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect()
    }
}

#[tokio::test]
async fn the_list_is_live_and_the_model_filter_uses_the_stored_models() {
    let e = Env::new().await;
    *e.pod.manifest.lock().unwrap() = Some(serde_json::to_vec(&manifest()).unwrap());
    *e.pod.results.lock().unwrap() = Some(results(&[
        (STG, "success", 2.0, Some(10), ""),
        (
            ORDERS,
            "error",
            5.0,
            None,
            "Database Error in model orders\n  boom",
        ),
    ]));
    let job = e.job().await;
    let failing = e.run(&job, "build --select fail").await;
    *e.pod.results.lock().unwrap() = Some(results(&[(STG, "success", 1.0, Some(1), "")]));
    let other = e.run(&job, "build").await;

    let all = e.runs_ok("kind=job").await;
    assert_eq!(Env::ids(&all).len(), 2);
    assert!(all["items"][0]["env"]["name"] == "prod");

    let by_orders = e.runs_ok("kind=job&model=orders").await;
    assert_eq!(Env::ids(&by_orders), vec![failing.to_string()]);
    let row = &by_orders["items"][0];
    assert_eq!(row["status"], "error");
    assert_eq!(row["failed_model"], "orders");
    assert!(row["waiting"].is_null());

    let by_stg = e.runs_ok("kind=job&model=stg_orders").await;
    assert_eq!(Env::ids(&by_stg).len(), 2);
    assert!(Env::ids(&by_stg).contains(&other.to_string()));
    assert!(Env::ids(&e.runs_ok("kind=job&model=nope").await).is_empty());

    // a test is not a model of that name
    assert!(Env::ids(&e.runs_ok("kind=job&model=unique_orders_id").await).is_empty());
}

#[tokio::test]
async fn progress_is_counted_from_the_step_log_and_shown_only_while_running() {
    let e = Env::new().await;
    let job = e.job().await;
    let run = e.run(&job, "build --select progress").await;
    let (done, total): (i32, Option<i32>) =
        sqlx::query_as("SELECT models_done, models_total FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_one(&e.fx.db.pool)
            .await
            .unwrap();
    assert_eq!((done, total), (2, Some(2)));
    let page = e.runs_ok("kind=job").await;
    assert!(
        page["items"][0]["progress"].is_null(),
        "a finished run has no progress"
    );

    sqlx::query("UPDATE dbt.job_runs SET status = 'running', finished_at = NULL, models_done = 3, models_total = 12 WHERE id = $1")
        .bind(run).execute(&e.fx.db.pool).await.unwrap();
    sqlx::query(
        "UPDATE dbt.job_run_steps SET status = 'running', label = 'build orders' WHERE run_id = $1",
    )
    .bind(run)
    .execute(&e.fx.db.pool)
    .await
    .unwrap();
    let page = e.runs_ok("kind=job&status=running").await;
    assert_eq!(
        page["items"][0]["progress"],
        json!({"step_label": "build orders", "models_done": 3, "models_total": 12})
    );
}

#[tokio::test]
async fn an_asset_triggered_run_names_its_asset() {
    let e = Env::new().await;
    let job = e.job().await;
    let run = e.run(&job, "build").await;
    sqlx::query("UPDATE dbt.job_runs SET triggered_kind = 'asset', triggered_asset = 'raw.orders', triggered_user = NULL WHERE id = $1")
        .bind(run).execute(&e.fx.db.pool).await.unwrap();
    let page = e.runs_ok("kind=job&triggered_by=asset").await;
    assert_eq!(
        page["items"][0]["triggered_by"],
        json!({"kind": "asset", "user": null, "asset": "raw.orders"})
    );
    assert!(Env::ids(&e.runs_ok("kind=job&triggered_by=schedule").await).is_empty());
}

#[tokio::test]
async fn bad_input_and_missing_permission_are_refused_and_pages_chain() {
    let e = Env::new().await;
    let job = e.job().await;
    for _ in 0..3 {
        e.run(&job, "build").await;
    }
    // `waiting` is a status like the others now (nothing waits here).
    let (s, b) = e.runs(&e.admin, "status=waiting").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(Env::ids(&b).is_empty(), "{b}");
    let (s, b) = e.runs(&e.admin, "cursor=zzz").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_cursor");

    let p1 = e.runs_ok("kind=job&limit=2").await;
    assert_eq!(Env::ids(&p1).len(), 2);
    let cur = p1["next_cursor"].as_str().unwrap();
    let p2 = e.runs_ok(&format!("kind=job&limit=2&cursor={cur}")).await;
    assert_eq!(Env::ids(&p2).len(), 1);
    assert!(p2["next_cursor"].is_null());

    let blind = e.fx.member(&noread_role("dbt:run:read")).await;
    assert_eq!(e.runs(&blind, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        e.fx.send_json("GET", "/runs", None, false, "").await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_rejected_backfill_is_told_from_a_failed_one_by_raw_status() {
    let e = Env::new().await;
    let pool = &e.fx.db.pool;
    for (status, reason) in [("rejected", Some("not today")), ("cancelled", None)] {
        sqlx::query(
            "INSERT INTO dbt.backfills (project_id, environment_id, pipeline, release_id, status, \
               from_day, to_day, mode, max_parallel, created_by, rejected_by, rejected_reason, \
               finished_at) \
             VALUES ($1,$2,'daily',$3,$4,'2026-12-01','2026-12-01','all',1,$5,$6,$7,now())",
        )
        .bind(e.project)
        .bind(e.env)
        .bind(e.release)
        .bind(status)
        .bind(e.admin.id)
        .bind(reason.map(|_| e.admin.id))
        .bind(reason)
        .execute(pool)
        .await
        .unwrap();
    }
    let page = e.runs_ok("kind=backfill").await;
    let items = page["items"].as_array().unwrap();
    let by = |raw: &str| {
        items
            .iter()
            .find(|r| r["raw_status"] == raw)
            .unwrap()
            .clone()
    };
    let rejected = by("rejected");
    assert_eq!(rejected["status"], "error");
    assert_eq!(rejected["error_short"], "not today");
    let cancelled = by("cancelled");
    assert_eq!(cancelled["status"], "cancelled");
}

#[tokio::test]
async fn backfills_and_ci_runs_are_rows_and_ci_needs_its_own_permission() {
    let e = Env::new().await;
    let pool = &e.fx.db.pool;
    let b: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.backfills (project_id, environment_id, pipeline, release_id, status, \
           from_day, to_day, mode, max_parallel, created_by, started_at) \
         VALUES ($1,$2,'daily',$3,'active','2026-12-01','2026-12-02','all',1,$4,now()) RETURNING id",
    )
    .bind(e.project).bind(e.env).bind(e.release).bind(e.admin.id)
    .fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO dbt.backfill_partitions (backfill_id, partition_key, status) VALUES ($1,'2026-12-01','queued'),($1,'2026-12-02','queued')")
        .bind(b).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO dbt.change_requests (project_id, number, title, head_branch, base_branch, \
         head_sha, host_url, author_login) VALUES ($1, 7, 't', 'f', 'main', $2, 'u', 'a')",
    )
    .bind(e.project)
    .bind("a".repeat(40))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name) \
         SELECT $1, id, $2, 'manual', 'passed', 'ci_7' FROM dbt.change_requests WHERE project_id = $1",
    )
    .bind(e.project).bind("a".repeat(40)).execute(pool).await.unwrap();

    let page = e.runs_ok("kind=backfill").await;
    let row = &page["items"][0];
    assert_eq!(row["kind"], "backfill");
    assert_eq!(row["status"], "queued");
    assert_eq!(row["raw_status"], "active");
    assert_eq!(
        row["range"],
        json!({"from": "2026-12-01", "to": "2026-12-02"})
    );
    assert_eq!(
        row["children"],
        json!({"done": 0, "total": 2, "failed": 0, "running": 0})
    );
    assert!(Env::ids(&e.runs_ok("kind=backfill&model=orders").await).is_empty());

    let page = e.runs_ok("kind=ci").await;
    assert_eq!(page["items"][0]["name"], "CR #7");
    assert_eq!(page["items"][0]["status"], "success");
    assert_eq!(page["items"][0]["raw_status"], "passed");
    // by default CI is out and counted
    let page = e.runs_ok("").await;
    assert_eq!(page["hidden"]["ci"], 1);
    assert_eq!(Env::ids(&page).len(), 1);

    let reader = e.fx.member(&common::only_role("dbt:run:read")).await;
    let (s, page) = e.runs(&reader, "kind=ci&kind=backfill").await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(page["sources"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["source"] == "ci" && s["status"] == "forbidden"));
}

#[tokio::test]
async fn qa_another_workspace_sees_none_of_these_runs() {
    use axum::body::Body;
    use axum::http::Request;
    use egret_auth::users::UserRepo;
    use egret_workspace::members::MemberRepo;
    use egret_workspace::workspaces::WorkspaceRepo;
    use tower::ServiceExt;
    let e = Env::new().await;
    let pool = &e.fx.db.pool;
    let job = e.job().await;
    let r1 = e.run(&job, "build").await;
    let b: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.backfills (project_id, environment_id, pipeline, release_id, status, \
           from_day, to_day, mode, max_parallel, created_by, started_at) \
         VALUES ($1,$2,'daily',$3,'active','2026-12-01','2026-12-02','all',1,$4,now()) RETURNING id",
    )
    .bind(e.project).bind(e.env).bind(e.release).bind(e.admin.id)
    .fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO dbt.change_requests (project_id, number, title, head_branch, base_branch, head_sha, host_url, author_login) VALUES ($1, 7, 't', 'f', 'main', $2, 'u', 'a')")
        .bind(e.project).bind("a".repeat(40)).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name) SELECT $1, id, $2, 'manual', 'passed', 'ci_7' FROM dbt.change_requests WHERE project_id = $1")
        .bind(e.project).bind("a".repeat(40)).execute(pool).await.unwrap();
    let a = e.runs_ok("kind=job&kind=backfill&kind=ci").await;
    let ids = Env::ids(&a);
    assert!(
        ids.contains(&r1.to_string()) && ids.contains(&b.to_string()),
        "A must see its rows: {a}"
    );

    // workspace B with its own admin and the dbt feature on, but no project
    let owner = UserRepo::new(e.fx.db.clone())
        .insert_local("qa-owner-b@egret.test", "B", "x")
        .await
        .unwrap();
    let slug_b = format!("qab{}", &Uuid::new_v4().simple().to_string()[..10]);
    let ws_b = WorkspaceRepo::new(e.fx.db.clone())
        .create(&slug_b, "b", owner)
        .await
        .unwrap();
    sqlx::query("INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1,'dbt',true) ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = true")
        .bind(ws_b.id.0).execute(pool).await.unwrap();
    let uid = UserRepo::new(e.fx.db.clone())
        .insert_local("qa-admin-b@egret.test", "B", "x")
        .await
        .unwrap();
    let token = common::sessions(&e.fx.db)
        .create(uid, "t", "127.0.0.1")
        .await
        .unwrap()
        .token;
    MemberRepo::new(e.fx.db.clone())
        .add(ws_b.id, "user", uid.0, "ws_admin", owner)
        .await
        .unwrap();

    let get = |slug: String, token: String, q: String| {
        let router = e.fx.router.clone();
        async move {
            let req = Request::builder()
                .method("GET")
                .uri(format!("/api/ws/{slug}/dbt/runs?{q}"))
                .header("Cookie", format!("egret_session={token}; egret_csrf=c1"))
                .header("x-egret-csrf", "c1")
                .body(Body::empty())
                .unwrap();
            let resp = router.oneshot(req).await.unwrap();
            let st = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            (
                st,
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            )
        }
    };
    let p1 = e.runs_ok("kind=job&kind=backfill&kind=ci&limit=1").await;
    let cur = p1["next_cursor"].as_str().unwrap_or("").to_string();
    assert!(!cur.is_empty(), "need a cursor from A: {p1}");
    for q in [
        String::new(),
        "kind=job&kind=backfill&kind=ci".to_string(),
        format!("kind=job&kind=backfill&kind=ci&cursor={cur}"),
        format!("project_id={}", e.project),
        format!("job_id={job}"),
        "model=orders".to_string(),
        "kind=ci".to_string(),
        "kind=backfill&status=queued".to_string(),
    ] {
        let (s, body) = get(slug_b.clone(), token.clone(), q.clone()).await;
        eprintln!(
            "B[{q}] -> {s} {}",
            body.to_string().chars().take(200).collect::<String>()
        );
        assert_eq!(s, StatusCode::OK, "B should get 200 for `{q}`: {body}");
        assert!(
            Env::ids(&body).is_empty(),
            "B sees A's rows for `{q}`: {body}"
        );
        if let Some(h) = body["hidden"]["ci"].as_i64() {
            assert_eq!(h, 0, "hidden.ci leaks A's CI count for `{q}`");
        }
    }
    // an A-only member cannot read through B's slug
    let (s, body) = get(slug_b.clone(), e.admin.token.clone(), String::new()).await;
    eprintln!("A-admin on B slug -> {s} {body}");
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s} {body}"
    );
}
