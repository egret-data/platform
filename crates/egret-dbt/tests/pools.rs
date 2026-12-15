//! Concurrency pools: CRUD, slots granted and handed back, the queue and its order, and the
//! refusals the contract names.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_audit::AuditEvent;
use egret_dbt::{pool_store::Admission, pool_store::PoolRefusal, PoolRepo};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

/// A pod that does nothing: the tests move runs by hand.
struct Exec;

#[async_trait::async_trait]
impl egret_dbt::JobExecutor for Exec {
    async fn start(
        &self,
        run: &egret_dbt::RunPlanRow,
        _git_ref: &str,
    ) -> Result<egret_dbt::Started, String> {
        Ok(egret_dbt::Started {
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
        _logs: mpsc::UnboundedSender<egret_dbt::LogLine>,
    ) -> egret_dbt::StepEnd {
        egret_dbt::StepEnd::Success
    }
    async fn artifact(&self, _pod: &str, _name: &str) -> Option<Vec<u8>> {
        None
    }
    async fn abandon(&self, _run: &egret_dbt::RunPlanRow) {}
    async fn cancel(&self, _pod: &str) {}
    async fn stop(&self, _pod: &str) {}
    async fn pods(&self) -> Vec<String> {
        Vec::new()
    }
}

const ETL: &str = "name: etl\npool: lake\nsteps:\n  - id: a\n    type: dbt.build\n";
const FREE: &str = "name: free\nsteps:\n  - id: a\n    type: dbt.build\n";

struct W {
    fx: Fixture,
    admin: User,
    project: Uuid,
    staging: Uuid,
    production: Uuid,
    release: Uuid,
}

async fn world() -> W {
    let fx = Fixture::with_executor(Arc::new(Exec)).await;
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
    let sha = "a".repeat(40);
    set_pipelines(&sha, &[("etl.yml", ETL), ("free.yml", FREE)]);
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
    let mut w = W {
        fx,
        admin,
        project,
        staging: Uuid::nil(),
        production: Uuid::nil(),
        release,
    };
    w.staging = w.env("staging", "staging").await;
    w.production = w.env("prod", "production").await;
    w
}

impl W {
    async fn env(&self, name: &str, kind: &str) -> Uuid {
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.project),
                Some(&self.admin),
                true,
                &json!({"name": name, "deployment_type": kind,
                        "target_catalog": "analytics", "target_schema": name})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
            .bind(self.release)
            .bind(id)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
        id
    }

    async fn pool(&self, name: &str, prod: i32, stg: i32) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                "/pools",
                Some(&self.admin),
                true,
                &json!({"name": name, "slots": {"production": prod, "staging": stg}}).to_string(),
            )
            .await
    }

    /// A queued run of `pipeline` in `env`.
    async fn queued(&self, env: Uuid, pipeline: &str) -> Uuid {
        self.queued_in(env, pipeline, self.release).await
    }

    /// A queued run whose release is not the one the environment pins.
    async fn queued_in(&self, env: Uuid, pipeline: &str, release: Uuid) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, release_id, \
                 status, triggered_kind) VALUES ($1, $2, $3, $4, 'queued', 'user') RETURNING id",
        )
        .bind(self.project)
        .bind(env)
        .bind(pipeline)
        .bind(release)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap()
    }

    /// What `claim` does once a run is admitted.
    async fn start(&self, run: Uuid) {
        sqlx::query("UPDATE dbt.job_runs SET status = 'running', started_at = now() WHERE id = $1")
            .bind(run)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
    }

    async fn end(&self, run: Uuid, status: &str) {
        sqlx::query("UPDATE dbt.job_runs SET status = $2, finished_at = now() WHERE id = $1")
            .bind(run)
            .bind(status)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM dbt.run_waits WHERE run_id = $1")
            .bind(run)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
    }

    fn repo(&self) -> PoolRepo {
        PoolRepo::new(self.fx.db.clone())
    }

    /// Ask for a slot; a granted run starts, as the job runner does.
    async fn ask(&self, run: Uuid) -> Admission {
        let a = self.repo().acquire(run).await.unwrap();
        if a == Admission::Granted {
            self.start(run).await;
        }
        a
    }

    async fn detail(&self, name: &str) -> Value {
        let (s, d) = self
            .fx
            .send("GET", &format!("/pools/{name}"), Some(&self.admin), false)
            .await;
        assert_eq!(s, StatusCode::OK, "{d}");
        d
    }
}

#[tokio::test]
async fn pool_crud_is_audited_and_refuses_what_the_contract_names() {
    let w = world().await;
    let (s, b) = w.pool("lake", 2, 1).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["slots"], json!({"production": 2, "staging": 1}));
    let (s, b) = w.pool("lake", 2, 1).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("pool_exists")),
        "{b}"
    );
    for (p, st) in [(0, 1), (1, 257)] {
        let (s, b) = w.pool("x", p, st).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("slots_invalid")),
            "{b}"
        );
    }
    let (s, _) = w.pool("Bad Name", 1, 1).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);

    let (s, l) = w.fx.send("GET", "/pools", Some(&w.admin), false).await;
    assert_eq!(s, StatusCode::OK, "{l}");
    assert_eq!(l["items"].as_array().unwrap().len(), 1);

    let (s, b) =
        w.fx.send_json(
            "PATCH",
            "/pools/lake",
            Some(&w.admin),
            true,
            &json!({"slots": {"production": 4, "staging": 1}}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["slots"]["production"], 4);
    let (s, b) =
        w.fx.send_json(
            "PATCH",
            "/pools/nope",
            Some(&w.admin),
            true,
            &json!({"slots": {"production": 4, "staging": 1}}).to_string(),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("pool_not_found")),
        "{b}"
    );
    let (s, b) = w.fx.send("GET", "/pools/nope", Some(&w.admin), false).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("pool_not_found")),
        "{b}"
    );
    let (s, b) =
        w.fx.send_json(
            "PATCH",
            "/pools/lake",
            Some(&w.admin),
            true,
            &json!({"slots": {"production": 0, "staging": 1}}).to_string(),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("slots_invalid")),
        "{b}"
    );

    let (s, _) =
        w.fx.send("DELETE", "/pools/lake", Some(&w.admin), true)
            .await;
    // The pinned release's `etl` pipeline names `lake`.
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, b) =
        w.fx.send("DELETE", "/pools/other", Some(&w.admin), true)
            .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("pool_not_found")),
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
    for a in ["dbt.pool.create", "dbt.pool.update"] {
        assert!(actions.iter().any(|x| x == a), "{a} in {actions:?}");
    }
}

#[tokio::test]
async fn a_pool_in_use_cannot_be_deleted_and_a_free_one_can() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let (s, b) =
        w.fx.send("DELETE", "/pools/lake", Some(&w.admin), true)
            .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("pool_in_use")),
        "{b}"
    );
    assert!(
        b["details"]["pipelines"]
            .as_array()
            .is_some_and(|p| p.iter().any(|x| x["name"] == "etl")),
        "{b}"
    );
    assert_eq!(w.pool("spare", 1, 1).await.0, StatusCode::CREATED);
    let (s, _) =
        w.fx.send("DELETE", "/pools/spare", Some(&w.admin), true)
            .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) =
        w.fx.send("GET", "/pools/spare", Some(&w.admin), false)
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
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
        actions.iter().any(|a| a == "dbt.pool.delete"),
        "{actions:?}"
    );
}

#[tokio::test]
async fn pools_need_dbt_read_and_manage() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let reader = w.fx.member("dbt_d_none").await; // dbt:read only
    let blind = w.fx.member("dbt_d_noread").await; // no dbt:read
    let (s, _) = w.fx.send("GET", "/pools", Some(&reader), false).await;
    assert_eq!(s, StatusCode::OK);
    let (s, d) = w.fx.send("GET", "/pools/lake", Some(&reader), false).await;
    assert_eq!(s, StatusCode::OK);
    // `dbt:read` alone gets the counts; who holds and who waits needs `dbt:run:read` too.
    assert_eq!(d["slots"]["production"], 1, "{d}");
    assert!(
        d.get("holders").is_none() && d.get("queue").is_none(),
        "{d}"
    );
    for who in [&blind] {
        assert_eq!(
            w.fx.send("GET", "/pools", Some(who), false).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            w.fx.send("GET", "/pools/lake", Some(who), false).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let body = json!({"name": "z", "slots": {"production": 1, "staging": 1}}).to_string();
    assert_eq!(
        w.fx.send_json("POST", "/pools", Some(&reader), true, &body)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.fx.send_json(
            "PATCH",
            "/pools/lake",
            Some(&reader),
            true,
            &json!({"description": "x"}).to_string()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.fx.send("DELETE", "/pools/lake", Some(&reader), true)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn slots_are_granted_queued_in_order_and_handed_back() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let a = w.queued(w.production, "etl").await;
    let b = w.queued(w.production, "etl").await;
    let c = w.queued(w.production, "etl").await;
    let free = w.queued(w.production, "free").await;
    let stg = w.queued(w.staging, "etl").await;

    assert_eq!(w.ask(a).await, Admission::Granted);
    assert_eq!(w.ask(b).await, Admission::Wait);
    assert_eq!(w.ask(c).await, Admission::Wait);
    // A pipeline with no pool is never held back; staging has its own slot.
    assert_eq!(w.ask(free).await, Admission::Granted);
    assert_eq!(w.ask(stg).await, Admission::Granted);

    let d = w.detail("lake").await;
    assert_eq!(d["used"], json!({"production": 1, "staging": 1}));
    assert_eq!(d["waiting"]["production"], 2);
    let queue = d["queue"].as_array().unwrap();
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0]["run_id"], b.to_string());
    assert_eq!(queue[0]["position"], 1);
    assert_eq!(queue[1]["run_id"], c.to_string());
    assert_eq!(queue[1]["position"], 2);
    let holders = d["holders"].as_array().unwrap();
    assert!(holders.iter().all(|h| h["position"].as_i64().unwrap() >= 1));

    // The runs list says who waits and where.
    let (s, l) =
        w.fx.send("GET", "/runs?status=waiting", Some(&w.admin), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{l}");
    let items = l["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{l}");
    let second = items.iter().find(|i| i["id"] == c.to_string()).unwrap();
    assert_eq!(second["status"], "waiting");
    assert_eq!(second["waiting"]["kind"], "pool");
    assert_eq!(second["waiting"]["position"], 2);
    // `since` is when it began to wait: an RFC 3339 time on the waiting object and on the queue item.
    for since in [&second["waiting"]["since"], &queue[1]["since"]] {
        let t = since
            .as_str()
            .unwrap_or_else(|| panic!("since missing: {l}"));
        chrono::DateTime::parse_from_rfc3339(t).expect("since is RFC 3339");
    }

    // Not the second in line: asking again does not jump the queue, and is idempotent.
    assert_eq!(w.repo().acquire(c).await.unwrap(), Admission::Wait);
    // A finished run gives its slot back, whichever way it ends, and the head goes first.
    w.end(a, "error").await;
    assert_eq!(w.repo().acquire(c).await.unwrap(), Admission::Wait);
    assert_eq!(w.ask(b).await, Admission::Granted);
    w.end(b, "cancelled").await;
    assert_eq!(w.ask(c).await, Admission::Granted);
    w.end(c, "timed_out").await;
    let d = w.detail("lake").await;
    assert_eq!(d["used"]["production"], 0);
    assert_eq!(d["queue"].as_array().unwrap().len(), 0);

    let (s, l) =
        w.fx.send("GET", "/runs?status=waiting", Some(&w.admin), false)
            .await;
    assert_eq!(
        (s, l["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0),
        "{l}"
    );
}

#[tokio::test]
async fn lowering_slots_below_in_use_stops_nothing_and_holds_the_queue() {
    let w = world().await;
    assert_eq!(w.pool("lake", 3, 1).await.0, StatusCode::CREATED);
    let runs: Vec<Uuid> = {
        let mut v = Vec::new();
        for _ in 0..4 {
            v.push(w.queued(w.production, "etl").await);
        }
        v
    };
    for r in &runs[..3] {
        assert_eq!(w.ask(*r).await, Admission::Granted);
    }
    assert_eq!(w.ask(runs[3]).await, Admission::Wait);
    let (s, b) =
        w.fx.send_json(
            "PATCH",
            "/pools/lake",
            Some(&w.admin),
            true,
            &json!({"slots": {"production": 1, "staging": 1}}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // Nothing running was stopped; the pool is over its new limit.
    let d = w.detail("lake").await;
    assert_eq!(d["used"]["production"], 3);
    assert_eq!(d["slots"]["production"], 1);
    // The waiter starts only when fewer than the new limit are in use.
    w.end(runs[0], "success").await;
    assert_eq!(w.repo().acquire(runs[3]).await.unwrap(), Admission::Wait);
    w.end(runs[1], "success").await;
    assert_eq!(w.repo().acquire(runs[3]).await.unwrap(), Admission::Wait);
    w.end(runs[2], "success").await;
    assert_eq!(w.ask(runs[3]).await, Admission::Granted);
}

#[tokio::test]
async fn two_runs_racing_for_one_slot_give_it_to_exactly_one() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    for _ in 0..5 {
        let a = w.queued(w.production, "etl").await;
        let b = w.queued(w.production, "etl").await;
        // As `claim` does it: the slot and `running` are given in one transaction.
        let claim = |run: Uuid| {
            let db = w.fx.db.clone();
            async move {
                let mut tx = db.pool.begin().await.unwrap();
                let a = egret_dbt::pool_store::acquire_in(&mut tx, run)
                    .await
                    .unwrap();
                if a == Admission::Granted {
                    sqlx::query("UPDATE dbt.job_runs SET status = 'running' WHERE id = $1")
                        .bind(run)
                        .execute(&mut *tx)
                        .await
                        .unwrap();
                }
                tx.commit().await.unwrap();
                a
            }
        };
        let (ra, rb) = tokio::join!(claim(a), claim(b));
        let granted = [ra, rb]
            .iter()
            .filter(|x| **x == Admission::Granted)
            .count();
        assert_eq!(granted, 1, "{ra:?} {rb:?}");
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.job_runs WHERE id = ANY($1) AND pool_id IS NOT NULL",
        )
        .bind(vec![a, b])
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
        assert_eq!(held, 1);
        // Clean for the next round.
        for r in [a, b] {
            w.end(r, "success").await;
            sqlx::query("UPDATE dbt.job_runs SET pool_id = NULL WHERE id = $1")
                .bind(r)
                .execute(&w.fx.db.pool)
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn pools_do_not_cross_workspaces() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let other = world().await;
    let (s, l) = other
        .fx
        .send("GET", "/pools", Some(&other.admin), false)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(l["items"].as_array().unwrap().len(), 0, "{l}");
    let (s, _) = other
        .fx
        .send("GET", "/pools/lake", Some(&other.admin), false)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The same name is free there, and a run there is not held by the first workspace's pool.
    assert_eq!(other.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let a = w.queued(w.production, "etl").await;
    assert_eq!(w.ask(a).await, Admission::Granted);
    let b = other.queued(other.production, "etl").await;
    assert_eq!(other.ask(b).await, Admission::Granted);
}

#[tokio::test]
async fn a_run_waiting_for_an_asset_is_waiting_in_the_list() {
    let w = world().await;
    let run = w.queued(w.production, "free").await;
    sqlx::query(
        "INSERT INTO dbt.run_waits (run_id, kind, asset_key) VALUES ($1, 'asset', 'raw.orders')",
    )
    .bind(run)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let (s, l) =
        w.fx.send("GET", "/runs?status=waiting", Some(&w.admin), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{l}");
    let item = &l["items"][0];
    assert_eq!(item["status"], "waiting", "{l}");
    assert_eq!(item["waiting"]["kind"], "asset");
    assert_eq!(item["waiting"]["name"], "raw.orders");
    let (_, q) =
        w.fx.send("GET", "/runs?status=queued", Some(&w.admin), false)
            .await;
    assert_eq!(q["items"].as_array().unwrap().len(), 0, "{q}");
}

/// `RunRepo::claim`, the path the job runner takes, not a hand-made update.
async fn claim(w: &W, run: Uuid, cap: i64) -> bool {
    egret_dbt::RunRepo::new(w.fx.db.clone())
        .claim(run, "owner-1", cap)
        .await
        .unwrap()
}

async fn run_row(w: &W, run: Uuid) -> (String, Option<Uuid>) {
    sqlx::query_as("SELECT status::text, pool_id FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn claim_gives_the_one_slot_to_one_run_and_the_other_stays_queued_and_waiting() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let a = w.queued(w.production, "etl").await;
    let b = w.queued(w.production, "etl").await;
    assert!(claim(&w, a, 10).await, "the first run takes the slot");
    assert!(!claim(&w, b, 10).await, "the second finds the pool full");

    let (sa, pa) = run_row(&w, a).await;
    let (sb, pb) = run_row(&w, b).await;
    assert_eq!(sa, "running");
    assert!(pa.is_some(), "the running run holds the pool");
    assert_eq!((sb.as_str(), pb), ("queued", None));
    let (s, l) =
        w.fx.send("GET", "/runs?status=waiting", Some(&w.admin), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{l}");
    let items = l["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{l}");
    assert_eq!(items[0]["id"], b.to_string());
    assert_eq!(items[0]["waiting"]["position"], 1, "{l}");

    // The slot comes back when the run ends: the same `claim` then starts the waiting one.
    w.end(a, "success").await;
    assert!(claim(&w, b, 10).await);
    assert_eq!(run_row(&w, b).await.0, "running");
}

#[tokio::test]
async fn a_claim_that_does_not_happen_keeps_no_slot() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let a = w.queued(w.production, "etl").await;
    let b = w.queued(w.production, "etl").await;
    // The workspace is at its run cap: the update changes no row, the transaction rolls back.
    assert!(!claim(&w, a, 0).await);
    assert_eq!(run_row(&w, a).await, ("queued".to_string(), None));
    let d = w.detail("lake").await;
    assert_eq!(d["used"]["production"], 0, "{d}");
    // So the slot is free for another run, and `a` was not left in the pool's books.
    assert!(claim(&w, b, 10).await);
    assert_eq!(run_row(&w, b).await.0, "running");
}

#[tokio::test]
async fn only_dbt_run_read_sees_who_holds_and_who_waits() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let a = w.queued(w.production, "etl").await;
    let b = w.queued(w.production, "etl").await;
    assert!(claim(&w, a, 10).await);
    assert!(!claim(&w, b, 10).await);

    let counts_only = w.fx.member("dbt_d_none").await; // dbt:read
    let run_reader = w.fx.member(&common::only_role("dbt:run:read")).await;
    let (s, d) =
        w.fx.send("GET", "/pools/lake", Some(&counts_only), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["used"]["production"], 1, "{d}");
    assert_eq!(d["waiting"]["production"], 1, "{d}");
    let text = d.to_string();
    assert!(
        !text.contains(&a.to_string()) && !text.contains(&b.to_string()),
        "{d}"
    );
    assert!(
        d.get("holders").is_none() && d.get("queue").is_none(),
        "{d}"
    );
    // The list never carries run ids either.
    let (s, l) = w.fx.send("GET", "/pools", Some(&counts_only), false).await;
    assert_eq!(s, StatusCode::OK, "{l}");
    assert!(!l.to_string().contains(&a.to_string()), "{l}");

    let (s, d) =
        w.fx.send("GET", "/pools/lake", Some(&run_reader), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["holders"][0]["run_id"], a.to_string(), "{d}");
    assert_eq!(d["queue"][0]["run_id"], b.to_string(), "{d}");
    assert_eq!(d["queue"][0]["position"], 1, "{d}");
}

/// Many runs ask at once for a pool of `k` slots, each in its own transaction as `claim` does.
/// The pool row is the lock: however they interleave, exactly `k` are admitted and `k` hold.
#[tokio::test]
async fn many_runs_asking_at_once_never_fill_more_slots_than_the_pool_has() {
    let w = world().await;
    assert_eq!(w.pool("lake", 3, 3).await.0, StatusCode::CREATED);
    let pool: Uuid =
        sqlx::query_scalar("SELECT id FROM dbt.pools WHERE workspace_id = $1 AND name = 'lake'")
            .bind(w.fx.ws.0)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    for _round in 0..3 {
        let mut runs = Vec::new();
        for _ in 0..16 {
            runs.push(w.queued(w.production, "etl").await);
        }
        let mut tasks = Vec::new();
        for run in runs.clone() {
            let db = w.fx.db.clone();
            tasks.push(tokio::spawn(async move {
                let mut tx = db.pool.begin().await.unwrap();
                let a = egret_dbt::pool_store::acquire_in(&mut tx, run)
                    .await
                    .unwrap();
                if a == Admission::Granted {
                    sqlx::query("UPDATE dbt.job_runs SET status = 'running' WHERE id = $1")
                        .bind(run)
                        .execute(&mut *tx)
                        .await
                        .unwrap();
                }
                // Hold the transaction open a moment so the others overlap with it.
                tokio::time::sleep(Duration::from_millis(30)).await;
                tx.commit().await.unwrap();
                a
            }));
        }
        let mut granted = 0;
        for t in tasks {
            if t.await.unwrap() == Admission::Granted {
                granted += 1;
            }
        }
        assert_eq!(granted, 3, "a pool of 3 slots admitted {granted}");
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.job_runs WHERE pool_id = $1 AND status = 'running'",
        )
        .bind(pool)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
        assert_eq!(held, 3);
        for r in runs {
            w.end(r, "success").await;
        }
    }
}

/// Two changes at once: the pool row is the lock, so the second waits and its `before` is what
/// the first wrote (the audit never says both replaced the same slots).
#[tokio::test]
async fn two_changes_at_once_each_see_the_other_as_their_before() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let mut prev = 1;
    for round in 0..30 {
        let (a, b) = (10 + round * 2, 11 + round * 2);
        let ch = |n: i32| {
            let repo = w.repo();
            let ws = w.fx.ws.0;
            async move {
                let req = egret_dbt_api::DbtUpdatePoolRequest {
                    description: None,
                    slots: Some(egret_dbt_api::DbtPoolSlots {
                        production: n,
                        staging: n,
                    }),
                };
                repo.update(ws, "lake", &req).await.unwrap().unwrap().0
            }
        };
        let (ba, bb) = tokio::join!(ch(a), ch(b));
        let (ba, bb) = (ba.slots.production, bb.slots.production);
        let ok = (ba == prev && bb == a) || (bb == prev && ba == b);
        assert!(
            ok,
            "round {round}: before {ba} and {bb}, pool was {prev}, wrote {a} and {b}"
        );
        prev = sqlx::query_scalar(
            "SELECT slots_production FROM dbt.pools WHERE workspace_id = $1 AND name = 'lake'",
        )
        .bind(w.fx.ws.0)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    }
}

async fn wait_for_query_blocked(pool: &sqlx::PgPool, needle: &str) {
    let wait = async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                  WHERE datname = current_database() AND pid <> pg_backend_pid() \
                    AND wait_event_type = 'Lock' AND query LIKE $1)",
            )
            .bind(format!("%{needle}%"))
            .fetch_one(pool)
            .await
            .unwrap();
            if blocked {
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("the query never reached the blocked lock");
}

/// Deleting a pool of an unpinned release races an update while holders and a waiter exist. The
/// delete must lock the pool row before reading the pinned pipelines: the update and any slot
/// check behind it must wait, then see the pool gone, and the delete cleans the holder and wait.
/// The audited `slots_before` is what the pool really had before the change.
#[tokio::test]
async fn deleting_a_pool_serializes_with_its_update_and_cleans_slots() {
    let w = world().await;

    // The audited before of an update is the previous slots, not a later value.
    assert_eq!(w.pool("spare", 1, 1).await.0, StatusCode::CREATED);
    let (s, updated) =
        w.fx.send_json(
            "PATCH",
            "/pools/spare",
            Some(&w.admin),
            true,
            &json!({"slots": {"production": 4, "staging": 1}}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{updated}");
    assert_eq!(updated["slots"]["production"], 4);
    let audit = w.fx.drain_audit().await;
    let before = audit
        .iter()
        .find_map(|e| match e {
            AuditEvent::Mutation { action, detail, .. } if action == "dbt.pool.update" => {
                Some(detail.clone())
            }
            _ => None,
        })
        .expect("dbt.pool.update audit event");
    assert_eq!(
        before["slots_before"],
        json!({"production": 1, "staging": 1}),
        "{before}"
    );
    assert_eq!(
        before["slots_after"],
        json!({"production": 4, "staging": 1}),
        "{before}"
    );
    let (s, _) =
        w.fx.send("DELETE", "/pools/spare", Some(&w.admin), true)
            .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // A pool that only a non-pinned release names may be deleted while it still has a holder and
    // a waiter. That makes the delete exercise the slot cleanup too.
    assert_eq!(w.pool("race", 1, 1).await.0, StatusCode::CREATED);
    let pool_id: Uuid =
        sqlx::query_scalar("SELECT id FROM dbt.pools WHERE workspace_id = $1 AND name = 'race'")
            .bind(w.fx.ws.0)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    let unpinned: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
         VALUES ($1, 2, $2, '1.9', 'manual') RETURNING id",
    )
    .bind(w.project)
    .bind("b".repeat(40))
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.release_pipelines \
         (release_id, project_id, name, path, blob_sha, source_yaml, spec) \
         VALUES ($1, $2, 'etl', 'pipelines/etl.yml', 'x', '', $3)",
    )
    .bind(unpinned)
    .bind(w.project)
    .bind(json!({"name": "etl", "pool": "race"}))
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let holder = w.queued_in(w.production, "etl", unpinned).await;
    let waiter = w.queued_in(w.production, "etl", unpinned).await;
    assert_eq!(w.ask(holder).await, Admission::Granted);
    assert_eq!(w.repo().acquire(waiter).await.unwrap(), Admission::Wait);

    // Hold the pinned-pipeline read open while the delete runs. Before it reaches this read it
    // must already hold the pool row lock.
    let mut gate = w.fx.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE dbt.release_pipelines IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let repo = w.repo();
    let ws = w.fx.ws.0;
    let del = tokio::spawn(async move { repo.delete(ws, "race").await });
    wait_for_query_blocked(&w.fx.db.pool, "dbt.release_pipelines").await;
    let probe = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM dbt.pools WHERE workspace_id = $1 AND name = 'race' FOR UPDATE NOWAIT",
    )
    .bind(ws)
    .fetch_optional(&w.fx.db.pool)
    .await;
    match probe {
        Err(sqlx::Error::Database(d)) => assert_eq!(
            d.code().as_deref(),
            Some("55P03"),
            "the delete must hold the pool row lock: {d}"
        ),
        other => {
            panic!("delete did not hold the pool row before reading pinned pipelines: {other:?}")
        }
    }

    let repo = w.repo();
    let req = egret_dbt_api::DbtUpdatePoolRequest {
        description: None,
        slots: Some(egret_dbt_api::DbtPoolSlots {
            production: 7,
            staging: 7,
        }),
    };
    let upd = tokio::spawn(async move { repo.update(ws, "race", &req).await });
    gate.rollback().await.unwrap();

    let deleted = del.await.unwrap();
    assert!(matches!(deleted, Ok(Ok(()))), "{deleted:?}");
    let changed = upd.await.unwrap();
    assert!(
        matches!(changed, Ok(Err(PoolRefusal::NotFound))),
        "the update must wait for the delete and then see no pool: {changed:?}"
    );

    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.pools WHERE workspace_id = $1 AND name = 'race'",
    )
    .bind(ws)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
    let holder_pool: Option<Uuid> =
        sqlx::query_scalar("SELECT pool_id FROM dbt.job_runs WHERE id = $1")
            .bind(holder)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(holder_pool, None, "the holder's slot must be cleared");
    let waiter: (i64, Option<Uuid>) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM dbt.run_waits WHERE run_id = $1), pool_id \
           FROM dbt.job_runs WHERE id = $1",
    )
    .bind(waiter)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(
        waiter,
        (0, None),
        "the waiter's wait and slot must be cleared"
    );
    let orphan_slots: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE pool_id = $1")
            .bind(pool_id)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(orphan_slots, 0, "no run may point at the deleted pool");
}

/// An acquire that fails after it has inserted its wait and taken the slot must leave neither.
/// A test-only aggregate makes the queue-count query return NULL for the `ahead` statement, so
/// `acquire_in` fails after the wait insert while the transaction is still usable.
#[tokio::test]
async fn an_acquire_that_fails_leaves_no_wait_row_and_no_slot() {
    let w = world().await;
    assert_eq!(w.pool("lake", 1, 1).await.0, StatusCode::CREATED);
    let run = w.queued(w.production, "etl").await;

    sqlx::query(
        "CREATE OR REPLACE FUNCTION public.test_fail_ahead_count(state bigint) RETURNS bigint \
         LANGUAGE plpgsql AS $$ BEGIN \
           IF current_query() LIKE '%FROM dbt.run_waits w JOIN%' THEN RETURN NULL; END IF; \
           RETURN state; \
         END $$",
    )
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("DROP AGGREGATE IF EXISTS public.count(*)")
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE AGGREGATE public.count(*) (SFUNC = int8inc, STYPE = bigint, INITCOND = '0', \
         FINALFUNC = public.test_fail_ahead_count)",
    )
    .execute(&w.fx.db.pool)
    .await
    .unwrap();

    // Every pooled connection must see public before pg_catalog for the aggregate to shadow
    // `count(*)` on the acquire path.
    let mut held = Vec::new();
    for _ in 0..5 {
        held.push(w.fx.db.pool.acquire().await.unwrap());
    }
    for conn in &mut held {
        sqlx::query("SET search_path = public, pg_catalog")
            .execute(&mut **conn)
            .await
            .unwrap();
    }
    drop(held);

    let result = w.repo().acquire(run).await;
    assert!(
        result.is_err(),
        "acquire must report the failed queue count: {result:?}"
    );

    let mut held = Vec::new();
    for _ in 0..5 {
        held.push(w.fx.db.pool.acquire().await.unwrap());
    }
    for conn in &mut held {
        sqlx::query("SET search_path TO DEFAULT")
            .execute(&mut **conn)
            .await
            .unwrap();
    }
    drop(held);
    sqlx::query("DROP AGGREGATE public.count(*)")
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION public.test_fail_ahead_count(bigint)")
        .execute(&w.fx.db.pool)
        .await
        .unwrap();

    let waits: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.run_waits WHERE run_id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(waits, 0, "a failed acquire left a run_waits row");
    let slot: Option<Uuid> = sqlx::query_scalar("SELECT pool_id FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(slot, None, "a failed acquire kept the slot");
    assert_eq!(w.detail("lake").await["used"]["production"], 0);
}
