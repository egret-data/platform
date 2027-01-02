//! What the reads of Airflow deployments, DAG checks and tries answer from the tables, and why a
//! try is refused.

mod common;

use axum::http::StatusCode;
use common::{engine, noread_role, only_role, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
    staging: Uuid,
}

async fn create_project(fx: &Fixture, admin: &User, name: &str) -> Uuid {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({
        "name": name,
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (s, p) = fx
        .send_json("POST", "/projects", Some(admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

async fn setup_on(fx: Fixture) -> Ctx {
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let project = create_project(&fx, &admin, "Shop").await;
    let mut c = Ctx {
        fx,
        admin,
        project,
        staging: Uuid::nil(),
    };
    c.staging = c.environment("staging", "staging").await;
    c
}

async fn setup() -> Ctx {
    setup_on(Fixture::new().await).await
}

impl Ctx {
    async fn environment(&self, name: &str, kind: &str) -> Uuid {
        let env = json!({"name": name, "deployment_type": kind,
                         "target_catalog": "analytics", "target_schema": name});
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.project),
                Some(&self.admin),
                true,
                &env.to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().parse().unwrap()
    }

    async fn sql(&self, sql: &str, ids: &[Uuid]) {
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
        for id in ids {
            q = q.bind(*id);
        }
        q.execute(&self.fx.db.pool)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    async fn id(&self, sql: &str, ids: &[Uuid]) -> Uuid {
        let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()));
        for id in ids {
            q = q.bind(*id);
        }
        q.fetch_one(&self.fx.db.pool)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    async fn instance(&self, tier: &str) -> Uuid {
        let tag = Uuid::new_v4().simple().to_string()[..12].to_string();
        self.id(
            &format!(
                "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, \
                 tier, phase, max_task_pods) VALUES ('a{tag}', 'ns{tag}', $1, 't', '{tier}', \
                 'running', 5) RETURNING id"
            ),
            &[self.fx.ws.0],
        )
        .await
    }

    async fn map(&self, env: Uuid, tier: &str) -> Uuid {
        let instance = self.instance(tier).await;
        self.sql(
            "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
             VALUES ($1, $2, $3)",
            &[env, instance, self.project],
        )
        .await;
        instance
    }

    async fn release(&self, number: i32) -> Uuid {
        self.id(
            &format!(
                "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
                 VALUES ($1, {number}, '{number:040x}', '1.10', 'manual') RETURNING id"
            ),
            &[self.project],
        )
        .await
    }

    /// A DAG check of `version` (an archive made here when there is none).
    async fn dag_check(&self, version: Uuid, state: &str, dags: &[(&str, &str)]) -> Uuid {
        self.sql(
            "INSERT INTO airflow.archives (version, project_id, commit) \
             VALUES ($1, $2, replace($1::text, '-', '') || '00000000') ON CONFLICT DO NOTHING",
            &[version, self.project],
        )
        .await;
        let dags: Vec<Value> = dags
            .iter()
            .map(|(id, digest)| {
                json!({"dag_id": id, "file": format!("dags/{id}.py"), "schedule": null,
                       "owner": null, "digest": digest, "tasks": []})
            })
            .collect();
        let result = json!({"errors": [], "warnings": [], "dags": dags, "truncated": false});
        self.id(
            &format!(
                "INSERT INTO airflow.dag_checks (project_id, version, commit, image, state, \
                 seconds, result, finished_at) VALUES ($1, $2, '{:040x}', '{}', '{state}', 11, \
                 '{result}', now()) RETURNING id",
                7,
                Uuid::new_v4().simple()
            ),
            &[self.project, version],
        )
        .await
    }

    async fn deployment(&self, env: Uuid, release: Uuid, status: &str, ago_s: i32) -> Uuid {
        self.id(
            &format!(
                "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, \
                 status, requested_at) VALUES ($1, $2, $3, 'promote', '{status}', \
                 now() - make_interval(secs => {ago_s})) RETURNING id"
            ),
            &[self.project, env, release],
        )
        .await
    }

    /// A step of a deployment (`owner` = "deployment_id") or a try (`"try_id"`).
    #[allow(clippy::too_many_arguments)]
    async fn step(
        &self,
        owner: &str,
        id: Uuid,
        step: &str,
        state: &str,
        ago_s: i32,
        done: i32,
        total: i32,
        waiting: &str,
    ) {
        let finished = if state == "running" {
            "NULL".to_string()
        } else {
            format!("now() - make_interval(secs => {})", ago_s - 1)
        };
        self.sql(
            &format!(
                "INSERT INTO airflow.steps ({owner}, step, state, started_at, finished_at, done, \
                 total, waiting_for) VALUES ($1, '{step}', '{state}', \
                 now() - make_interval(secs => {ago_s}), {finished}, {done}, {total}, \
                 '{{{waiting}}}')"
            ),
            &[id],
        )
        .await;
    }

    async fn try_on(&self, env: Uuid, check: Uuid, state: &str, by: Uuid) -> Uuid {
        let version = self
            .id(
                "SELECT version FROM airflow.dag_checks WHERE id = $1",
                &[check],
            )
            .await;
        self.id(
            &format!(
                "INSERT INTO airflow.tries (project_id, environment_id, version, branch, commit, \
                 dag_id, dag_check_id, state, requested_by) VALUES ($1, $2, $3, 'feat/x', \
                 '{:040x}', 'daily_sales', $4, '{state}', $5) RETURNING id",
                7
            ),
            &[self.project, env, version, check, by],
        )
        .await
    }

    async fn get(&self, rest: &str, who: &User) -> (StatusCode, Value) {
        self.fx
            .send(
                "GET",
                &format!("/projects/{}{rest}", self.project),
                Some(who),
                true,
            )
            .await
    }

    async fn ok(&self, rest: &str) -> Value {
        let (s, b) = self.get(rest, &self.admin).await;
        assert_eq!(s, StatusCode::OK, "{rest}: {b}");
        b
    }
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x[key].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_rollout_lists_environments_with_their_own_release_and_deployment() {
    let c = setup().await;
    let qa = c.environment("acceptance", "staging").await;
    let prod = c.environment("aaaprod", "production").await;
    let (r1, r2) = (c.release(1).await, c.release(2).await);
    // Staging runs r1 and deploys r2; acceptance runs r2; production never saw r2.
    c.sql(
        "UPDATE dbt.environments SET release_id = $2 WHERE id = $1",
        &[c.staging, r1],
    )
    .await;
    c.sql(
        "UPDATE dbt.environments SET release_id = $2 WHERE id = $1",
        &[qa, r2],
    )
    .await;
    c.deployment(c.staging, r2, "failed", 100).await;
    let newest = c.deployment(c.staging, r2, "deploying", 10).await;
    c.deployment(qa, r2, "active", 50).await;
    c.map(c.staging, "non_production").await;
    c.step("deployment_id", newest, "pointing", "done", 8, 0, 0, "")
        .await;
    c.step("deployment_id", newest, "checking", "done", 9, 0, 0, "")
        .await;
    c.step(
        "deployment_id",
        newest,
        "confirming",
        "running",
        5,
        3,
        4,
        "daily_sales",
    )
    .await;

    let r = c.ok(&format!("/releases/{r2}/rollout")).await;
    let envs = &r["environments"];
    assert_eq!(
        names(envs, "environment_name"),
        ["acceptance", "staging", "aaaprod"]
    );
    assert_eq!(envs[2]["environment_id"], prod.to_string());
    let (qa, staging, prod) = (&envs[0], &envs[1], &envs[2]);
    assert_eq!(staging["airflow"], true);
    assert_eq!(staging["release_now"]["label"], "r1");
    assert_eq!(staging["confirmed"], false);
    assert_eq!(staging["deployment"]["id"], newest.to_string());
    let steps = &staging["deployment"]["steps"];
    assert_eq!(names(steps, "step"), ["checking", "pointing", "confirming"]);
    assert_eq!(steps[2]["done"], 3);
    assert_eq!(steps[2]["total"], 4);
    assert_eq!(steps[2]["waiting_for"], json!(["daily_sales"]));
    assert_eq!(qa["airflow"], false);
    assert_eq!(qa["confirmed"], Value::Null);
    assert_eq!(qa["release_now"]["label"], "r2");
    assert_eq!(prod["release_now"], Value::Null);
    assert_eq!(prod["deployment"], Value::Null);
    assert_eq!(r["dag_check"], Value::Null);
    assert_eq!(r["previous_release"], Value::Null);
    assert_eq!(r["dags"], json!([]));

    // Confirmed: the pointer is at this release and Airflow answered.
    c.dag_check(r1, "passed", &[]).await;
    c.sql(
        "UPDATE airflow.pointers SET version = $2, moved_at = now(), confirmed_at = now() \
         WHERE environment_id = $1",
        &[c.staging, r1],
    )
    .await;
    let r = c.ok(&format!("/releases/{r2}/rollout")).await;
    assert_eq!(r["environments"][1]["confirmed"], true);
}

#[tokio::test]
async fn with_airflow_off_no_environment_is_shown_as_mapped() {
    let c = setup_on(Fixture::new().await.without_airflow()).await;
    c.map(c.staging, "non_production").await;
    let r1 = c.release(1).await;
    let r = c.ok(&format!("/releases/{r1}/rollout")).await;
    assert_eq!(r["environments"][0]["airflow"], false);
    let (s, p) = c.get("", &c.admin).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(p["try_environment_id"], Value::Null);
}

#[tokio::test]
async fn dags_are_compared_with_the_release_before_that_passed_its_check() {
    let c = setup().await;
    let r1 = c.release(1).await;
    let r2 = c.release(2).await;
    let r3 = c.release(3).await;
    c.dag_check(
        r1,
        "passed",
        &[("same", "a"), ("changed", "a"), ("gone", "a")],
    )
    .await;
    // r2 failed its check: it is not what r3 is compared with.
    c.dag_check(r2, "failed", &[("same", "z")]).await;
    let check = c
        .dag_check(
            r3,
            "passed",
            &[("same", "a"), ("changed", "b"), ("added", "a")],
        )
        .await;

    let r = c.ok(&format!("/releases/{r3}/rollout")).await;
    assert_eq!(r["previous_release"]["label"], "r1");
    assert_eq!(
        r["dag_check"],
        json!({"id": check, "state": "passed", "seconds": 11})
    );
    let changes: Vec<(String, String)> = names(&r["dags"], "dag_id")
        .into_iter()
        .zip(names(&r["dags"], "change"))
        .collect();
    let want = [
        ("added", "new"),
        ("changed", "changed"),
        ("gone", "removed"),
        ("same", "none"),
    ];
    assert_eq!(changes, want.map(|(a, b)| (a.to_string(), b.to_string())));

    let r = c.ok(&format!("/releases/{r1}/rollout")).await;
    assert_eq!(r["previous_release"], Value::Null);
    for d in r["dags"].as_array().unwrap() {
        assert_eq!(d["change"], Value::Null, "{d}");
    }
}

#[tokio::test]
async fn the_state_of_a_dag_follows_the_steps_of_the_deployment() {
    let c = setup().await;
    let r1 = c.release(1).await;
    c.map(c.staging, "non_production").await;
    c.dag_check(r1, "passed", &[("a", "1"), ("b", "1")]).await;
    let states = |r: &Value| -> Vec<String> {
        r["dags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["environments"][0]["state"].as_str().unwrap().into())
            .collect()
    };
    let path = format!("/releases/{r1}/rollout");
    assert_eq!(states(&c.ok(&path).await), ["not_deployed", "not_deployed"]);

    let dep = c.deployment(c.staging, r1, "deploying", 10).await;
    assert_eq!(states(&c.ok(&path).await), ["waiting", "waiting"]);
    c.step("deployment_id", dep, "confirming", "running", 5, 1, 2, "b")
        .await;
    assert_eq!(states(&c.ok(&path).await), ["loaded", "waiting"]);
    c.sql(
        "UPDATE airflow.steps SET state = 'failed', finished_at = now() WHERE deployment_id = $1",
        &[dep],
    )
    .await;
    c.sql(
        "UPDATE dbt.deployments SET status = 'failed' WHERE id = $1",
        &[dep],
    )
    .await;
    // A redeploy of what the environment runs failed: what it had loaded stays.
    c.sql(
        "UPDATE dbt.environments SET release_id = $2 WHERE id = $1",
        &[c.staging, r1],
    )
    .await;
    assert_eq!(states(&c.ok(&path).await), ["loaded", "failed"]);
    // Five names of more than five: nothing is said about the others.
    c.sql(
        "UPDATE airflow.steps SET done = 0, total = 9, waiting_for = '{b,c,d,e,f}' \
         WHERE deployment_id = $1",
        &[dep],
    )
    .await;
    assert_eq!(states(&c.ok(&path).await), ["unknown", "failed"]);
}

/// The states of the DAGs in the first environment, by DAG id.
fn dag_states(r: &Value) -> Vec<String> {
    r["dags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["environments"][0]["state"].as_str().unwrap().into())
        .collect()
}

/// A deployment of release 2 that is confirming while the environment still names release 1.
async fn confirming(c: &Ctx, done: i32, total: i32, waiting: &str) -> (Uuid, String) {
    let (r1, r2) = (c.release(1).await, c.release(2).await);
    c.map(c.staging, "non_production").await;
    c.dag_check(r2, "passed", &[("a", "1"), ("b", "1")]).await;
    c.sql(
        "UPDATE dbt.environments SET release_id = $2 WHERE id = $1",
        &[c.staging, r1],
    )
    .await;
    let dep = c.deployment(c.staging, r2, "deploying", 10).await;
    c.step(
        "deployment_id",
        dep,
        "confirming",
        "running",
        5,
        done,
        total,
        waiting,
    )
    .await;
    (dep, format!("/releases/{r2}/rollout"))
}

/// The confirming step ends as `step`, the deployment fails and the environment goes back.
async fn back(c: &Ctx, dep: Uuid, step: &str) {
    c.sql(
        &format!(
            "UPDATE airflow.steps SET state = '{step}', finished_at = now() \
             WHERE deployment_id = $1"
        ),
        &[dep],
    )
    .await;
    c.sql(
        "UPDATE dbt.deployments SET status = 'failed' WHERE id = $1",
        &[dep],
    )
    .await;
}

#[tokio::test]
async fn once_the_environment_is_back_only_the_dags_that_did_not_load_are_failed() {
    let c = setup().await;
    let (dep, path) = confirming(&c, 1, 2, "b").await;
    assert_eq!(dag_states(&c.ok(&path).await), ["loaded", "waiting"]);
    back(&c, dep, "failed").await;
    assert_eq!(dag_states(&c.ok(&path).await), ["not_deployed", "failed"]);
}

#[tokio::test]
async fn an_unnamed_dag_is_unknown_while_more_than_five_are_waited_for() {
    let c = setup().await;
    let (_, path) = confirming(&c, 0, 9, "b,c,d,e,f").await;
    assert_eq!(dag_states(&c.ok(&path).await), ["unknown", "waiting"]);
}

#[tokio::test]
async fn an_unnamed_dag_is_not_deployed_once_the_environment_is_back() {
    let c = setup().await;
    let (dep, path) = confirming(&c, 0, 9, "b,c,d,e,f").await;
    back(&c, dep, "failed").await;
    assert_eq!(dag_states(&c.ok(&path).await), ["not_deployed", "failed"]);
}

#[tokio::test]
async fn dags_airflow_had_loaded_are_not_deployed_after_a_later_failure() {
    let c = setup().await;
    let (dep, path) = confirming(&c, 2, 2, "").await;
    back(&c, dep, "done").await;
    assert_eq!(
        dag_states(&c.ok(&path).await),
        ["not_deployed", "not_deployed"]
    );
}

#[tokio::test]
async fn the_rollout_names_who_created_the_release() {
    let c = setup().await;
    let r1 = c.release(1).await;
    let path = format!("/releases/{r1}/rollout");
    assert_eq!(c.ok(&path).await["release_created_by"], Value::Null);
    c.sql(
        "UPDATE dbt.releases SET created_by = $2 WHERE id = $1",
        &[r1, c.admin.id],
    )
    .await;
    c.sql(
        "UPDATE users SET name = 'Release Maker' WHERE id = $1",
        &[c.admin.id],
    )
    .await;
    assert_eq!(
        c.ok(&path).await["release_created_by"],
        json!({"id": c.admin.id, "display_name": "Release Maker"})
    );
}

#[tokio::test]
async fn a_deployment_shows_its_failure_and_the_try_it_waits_for() {
    let c = setup().await;
    let r1 = c.release(1).await;
    let check = c.dag_check(r1, "passed", &[]).await;
    let running = c.try_on(c.staging, check, "running", c.admin.id).await;
    let dep = c.deployment(c.staging, r1, "approved", 10).await;
    c.sql(
        "UPDATE dbt.deployments SET waits_for_try = $2 WHERE id = $1",
        &[dep, running],
    )
    .await;
    let d = c.ok(&format!("/deployments/{dep}")).await;
    assert_eq!(d["steps"], json!([]));
    assert_eq!(d["failure"], Value::Null);
    assert_eq!(d["waits_for_try"]["id"], running.to_string());
    assert_eq!(d["waits_for_try"]["dag_id"], "daily_sales");
    assert_eq!(
        d["waits_for_try"]["started_by"]["id"],
        c.admin.id.to_string()
    );

    c.sql(
        "INSERT INTO airflow.rollouts (deployment_id, version, code, confirm_seconds, \
         confirm_until) VALUES ($1, $2, 'dag_id_taken', 90, now())",
        &[dep, r1],
    )
    .await;
    c.sql(
        "UPDATE dbt.deployments SET status = 'failed', waits_for_try = NULL, \
         failed_phase = 'confirming' WHERE id = $1",
        &[dep],
    )
    .await;
    let d = c.ok(&format!("/deployments/{dep}")).await;
    assert_eq!(d["failure"]["code"], "dag_id_taken");
    assert_eq!(
        d["failure"]["message"],
        "Another project of this Airflow instance has a DAG with the same name."
    );
    assert_eq!(d["confirm_seconds"], 90);
    assert!(d["confirm_until"].is_string());
    assert_eq!(d["failed_phase"], Value::Null);
}

#[tokio::test]
async fn a_dag_check_is_read_from_its_rows() {
    let c = setup().await;
    let r1 = c.release(1).await;
    let id = c.dag_check(r1, "passed", &[("daily_sales", "a")]).await;
    let d = c.ok(&format!("/dag-checks/{id}")).await;
    assert_eq!(d["state"], "passed");
    assert_eq!(d["seconds"], 11);
    assert_eq!(d["reason"], Value::Null);
    assert_eq!(d["dags"][0]["dag_id"], "daily_sales");
    assert_eq!(d["truncated"], false);

    // Queued: no result yet. The log of a failed archive comes from the archive.
    c.sql(
        "UPDATE airflow.dag_checks SET state = 'errored', reason = 'archive_failed', \
         result = NULL WHERE id = $1",
        &[id],
    )
    .await;
    c.sql(
        "UPDATE airflow.archives SET state = 'failed', reason = 'archive_failed', \
         log_tail = 'dbt parse failed' WHERE version = $1",
        &[r1],
    )
    .await;
    let d = c.ok(&format!("/dag-checks/{id}")).await;
    assert_eq!(d["reason"], "archive_failed");
    assert_eq!(d["log_tail"], "dbt parse failed");
    assert_eq!(d["dags"], json!([]));
}

#[tokio::test]
async fn tries_are_listed_newest_first_and_filtered() {
    let c = setup().await;
    let r1 = c.release(1).await;
    let check = c.dag_check(r1, "passed", &[]).await;
    let old = c.try_on(c.staging, check, "running", c.admin.id).await;
    c.sql(
        "UPDATE airflow.tries SET state = 'done', outcome = 'passed', finished_at = now(), \
         created_at = now() - interval '1 hour', commit = repeat('b', 40) WHERE id = $1",
        &[old],
    )
    .await;
    let new = c.try_on(c.staging, check, "running", c.admin.id).await;
    let list = c.ok("/tries").await;
    assert_eq!(
        names(&list["items"], "id"),
        [new.to_string(), old.to_string()]
    );
    let list = c.ok("/tries?limit=1").await;
    assert_eq!(names(&list["items"], "id"), [new.to_string()]);
    let list = c.ok(&format!("/tries?commit={}", "b".repeat(40))).await;
    assert_eq!(names(&list["items"], "id"), [old.to_string()]);
    let list = c
        .ok(&format!("/tries?environment={}", Uuid::new_v4()))
        .await;
    assert_eq!(list["items"], json!([]));
    let (s, _) = c.get("/tries?limit=0", &c.admin).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let one = c.ok(&format!("/tries/{new}")).await;
    assert_eq!(one["state"], "running");
    assert_eq!(one["environment_name"], "staging");
    assert_eq!(one["started_by"]["id"], c.admin.id.to_string());
    assert_eq!(one["viewer_can"]["stop"], true);
    assert_eq!(one["release_before"], Value::Null);
    assert_eq!(one["waiting_for_instance"], false);
    let reader = c.fx.member(&only_role("dbt:release:read")).await;
    let (_, one) = c.get(&format!("/tries/{new}"), &reader).await;
    assert_eq!(one["viewer_can"]["stop"], false);
    assert_eq!(
        c.ok(&format!("/tries/{old}")).await["viewer_can"]["stop"],
        false
    );
}

#[tokio::test]
async fn a_try_has_four_lines_in_order() {
    let c = setup().await;
    let r1 = c.release(1).await;
    let check = c.dag_check(r1, "passed", &[]).await;
    let t = c.try_on(c.staging, check, "running", c.admin.id).await;
    c.step("try_id", t, "draining", "done", 30, 0, 0, "").await;
    c.step("try_id", t, "pointing", "done", 25, 0, 0, "").await;
    c.step("try_id", t, "confirming", "done", 20, 4, 4, "")
        .await;
    c.step("try_id", t, "running", "running", 10, 3, 6, "")
        .await;
    let lines = c.ok(&format!("/tries/{t}")).await["lines"].clone();
    assert_eq!(
        names(&lines, "line"),
        ["checking", "loading", "running", "returning"]
    );
    assert_eq!(
        names(&lines, "state"),
        ["done", "done", "running", "pending"]
    );
    assert_eq!(lines[2]["done"], 3);
    assert_eq!(lines[2]["total"], 6);
    assert_eq!(lines[2]["finished_at"], Value::Null);
    assert!(lines[1]["started_at"].as_str() < lines[1]["finished_at"].as_str());

    // Airflow never loaded the branch: nothing was run.
    c.sql(
        "DELETE FROM airflow.steps WHERE try_id = $1 AND step = 'running'",
        &[t],
    )
    .await;
    c.sql(
        "UPDATE airflow.steps SET state = 'failed', code = 'not_confirmed' \
         WHERE try_id = $1 AND step = 'confirming'",
        &[t],
    )
    .await;
    c.sql(
        "UPDATE airflow.tries SET state = 'done', outcome = 'not_loaded', \
         reason = 'not_confirmed', finished_at = now() WHERE id = $1",
        &[t],
    )
    .await;
    c.step("try_id", t, "returning", "done", 5, 0, 0, "").await;
    let one = c.ok(&format!("/tries/{t}")).await;
    assert_eq!(one["reason"], "not_confirmed");
    assert_eq!(
        names(&one["lines"], "state"),
        ["done", "failed", "skipped", "done"]
    );
    assert_eq!(one["lines"][1]["code"], "not_confirmed");
}

async fn refusal(c: &Ctx, env: Uuid) -> Value {
    let o = c.ok(&format!("/environments/{env}/try-options")).await;
    assert_eq!(o["allowed"], o["refusal"].is_null(), "{o}");
    o["refusal"].clone()
}

#[tokio::test]
async fn try_options_name_the_first_refusal_that_applies() {
    let c = setup().await;
    let prod = c.environment("prod", "production").await;
    assert_eq!(refusal(&c, prod).await["code"], "airflow_production_try");
    let r = refusal(&c, c.staging).await;
    assert_eq!(r["code"], "airflow_not_ready");
    assert_eq!(r["details"]["why"], "not_mapped");

    let instance = c.map(c.staging, "non_production").await;
    let o = c
        .ok(&format!("/environments/{}/try-options", c.staging))
        .await;
    assert_eq!(o["allowed"], true, "{o}");
    assert_eq!(o["environment_name"], "staging");
    assert_eq!(o["release_now"], Value::Null);
    assert_eq!(o["scheduled_jobs"], 0);

    c.sql(
        "INSERT INTO dbt.jobs (project_id, environment_id, name, steps, schedule_cron, \
         schedule_timezone, enabled) VALUES ($1, $2, 'a', '{build}', '0 * * * *', 'UTC', true), \
         ($1, $2, 'b', '{build}', '0 * * * *', 'UTC', false), \
         ($1, $2, 'c', '{build}', NULL, NULL, true)",
        &[c.project, c.staging],
    )
    .await;
    let o = c
        .ok(&format!("/environments/{}/try-options", c.staging))
        .await;
    assert_eq!(o["scheduled_jobs"], 1);

    for (set, why) in [
        ("desired = 'stopped'", "stopped"),
        ("phase = 'blocked', reason = 'quota'", "blocked"),
    ] {
        c.sql(
            &format!("UPDATE airflow.instances SET {set} WHERE id = $1"),
            &[instance],
        )
        .await;
        let r = refusal(&c, c.staging).await;
        assert_eq!(r["details"]["why"], why, "{r}");
        c.sql(
            "UPDATE airflow.instances SET desired = 'running', phase = 'running', reason = NULL \
             WHERE id = $1",
            &[instance],
        )
        .await;
    }

    // Each alone, from the last in the order to the first: each new one wins over what is there.
    let r1 = c.release(1).await;
    let dep = c.deployment(c.staging, r1, "deploying", 10).await;
    let r = refusal(&c, c.staging).await;
    assert_eq!(r["code"], "airflow_deploy_open");
    assert_eq!(r["details"]["deployment_id"], dep.to_string());
    assert!(r["details"]["since"].is_string());

    let check = c.dag_check(r1, "passed", &[]).await;
    let running = c.try_on(c.staging, check, "running", c.admin.id).await;
    let r = refusal(&c, c.staging).await;
    assert_eq!(r["code"], "airflow_try_running");
    assert_eq!(r["details"]["try"]["id"], running.to_string());

    c.sql(
        "UPDATE dbt.environments SET promotion_policy = promotion_policy || \
         '{\"freeze_windows\":[{\"cron\":\"* * * * *\",\"tz\":\"UTC\",\"duration_minutes\":5}]}' \
         WHERE id = $1",
        &[c.staging],
    )
    .await;
    assert_eq!(refusal(&c, c.staging).await["code"], "freeze_window");
    c.sql(
        "UPDATE dbt.environments SET promotion_policy = promotion_policy || \
         '{\"required_approvals\":1}' WHERE id = $1",
        &[c.staging],
    )
    .await;
    assert_eq!(
        refusal(&c, c.staging).await["code"],
        "airflow_needs_approval"
    );

    let reader = c.fx.member(&only_role("dbt:release:read")).await;
    let (_, o) = c
        .get(&format!("/environments/{}/try-options", c.staging), &reader)
        .await;
    assert_eq!(o["refusal"]["code"], "deploy_not_allowed_in_env", "{o}");
    assert_eq!(o["refusal"]["message"], "You need deploy access to staging");
}

#[tokio::test]
async fn a_try_is_refused_with_the_same_answer_as_its_options() {
    let c = setup().await;
    c.map(c.staging, "non_production").await;
    let r1 = c.release(1).await;
    let passed = c.dag_check(r1, "passed", &[("daily_sales", "a")]).await;
    let failed = c.dag_check(c.release(2).await, "failed", &[]).await;
    let path = format!("/projects/{}/environments/{}/tries", c.project, c.staging);
    let post = |check: Uuid, dag: &'static str| {
        let body = json!({"dag_check_id": check, "dag_id": dag, "branch": "feat/x"});
        let (c, path) = (&c, &path);
        async move {
            c.fx.send_json("POST", path, Some(&c.admin), true, &body.to_string())
                .await
        }
    };
    for (check, dag, code) in [
        (failed, "daily_sales", "airflow_check_not_passed"),
        (Uuid::new_v4(), "daily_sales", "airflow_check_not_passed"),
        (passed, "other", "airflow_dag_unknown"),
        // Nothing refuses it: nothing carries it out yet either.
        (passed, "daily_sales", "airflow_not_ready"),
    ] {
        let (s, b) = post(check, dag).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(b["code"], code, "{b}");
    }
    let dep = c.deployment(c.staging, r1, "deploying", 10).await;
    let (s, b) = post(passed, "daily_sales").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "airflow_deploy_open", "{b}");
    assert_eq!(b["details"]["deployment_id"], dep.to_string());
}

#[tokio::test]
async fn reads_need_the_permission_and_stay_inside_the_project() {
    let c = setup().await;
    let r1 = c.release(1).await;
    let check = c.dag_check(r1, "passed", &[]).await;
    let t = c.try_on(c.staging, check, "running", c.admin.id).await;
    let mine = [
        format!("/releases/{r1}/rollout"),
        format!("/dag-checks/{check}"),
        format!("/environments/{}/try-options", c.staging),
        format!("/tries/{t}"),
        "/tries".to_string(),
    ];
    let nobody = c.fx.member(&noread_role("dbt:release:read")).await;
    let mut other = setup().await;
    let second = create_project(&c.fx, &c.admin, "Second").await;
    for rest in &mine {
        let (s, _) = c.get(rest, &c.admin).await;
        assert_eq!(s, StatusCode::OK, "{rest}");
        let (s, _) = c.get(rest, &nobody).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{rest}");
        // Another workspace's admin, asking in their own workspace for this project.
        other.project = c.project;
        let (s, b) = other.get(rest, &other.admin).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}: {b}");
        // Another project of this workspace. Its list of tries is its own, and empty.
        let path = format!("/projects/{second}{rest}");
        let (s, b) = c.fx.send("GET", &path, Some(&c.admin), true).await;
        if rest == "/tries" {
            assert_eq!(b["items"], json!([]), "{b}");
        } else {
            assert_eq!(s, StatusCode::NOT_FOUND, "{rest}: {b}");
        }
    }
    // Only the routes that need dbt:release:read refuse dbt:read with dbt:deploy.
    let deployer = c.fx.member(&only_role("dbt:deploy")).await;
    for (i, rest) in mine.iter().enumerate() {
        let (s, _) = c.get(rest, &deployer).await;
        let want = if i == 1 || i == 2 {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(s, want, "{rest}");
    }
    // The permission is asked before anything is looked up: without it, what does not exist
    // is answered like what does.
    let mine_project = other.project;
    other.project = Uuid::new_v4();
    for (i, rest) in mine.iter().enumerate() {
        let mut who = vec![&nobody];
        if i != 1 && i != 2 {
            who.push(&deployer);
        }
        for who in who {
            let path = format!("/projects/{}{rest}", other.project);
            let (s, b) = c.fx.send("GET", &path, Some(who), true).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{rest}: {b}");
        }
    }
    other.project = mine_project;
    c.fx.set_feature(false).await;
    for rest in &mine {
        let (s, _) = c.get(rest, &c.admin).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{rest}");
    }
}

#[tokio::test]
async fn the_dags_folder_is_saved_and_checked() {
    let c = setup().await;
    let path = format!("/projects/{}", c.project);
    assert_eq!(c.ok("").await["dags_folder"], "dags");
    let patch = |body: Value| {
        let (c, path) = (&c, &path);
        async move {
            c.fx.send_json("PATCH", path, Some(&c.admin), true, &body.to_string())
                .await
        }
    };
    let (s, p) = patch(json!({"dags_folder": "/airflow/dags/"})).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["dags_folder"], "airflow/dags");
    assert_eq!(c.ok("").await["dags_folder"], "airflow/dags");
    for bad in ["", ".", "../x", "-x", "a//b"] {
        let (s, p) = patch(json!({"dags_folder": bad})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {p}");
    }
    assert_eq!(c.ok("").await["dags_folder"], "airflow/dags");
}

#[tokio::test]
async fn the_try_environment_is_the_mapped_one_that_is_not_production() {
    let c = setup().await;
    let prod = c.environment("prod", "production").await;
    c.map(prod, "production").await;
    assert_eq!(c.ok("").await["try_environment_id"], Value::Null);
    c.map(c.staging, "non_production").await;
    assert_eq!(c.ok("").await["try_environment_id"], c.staging.to_string());
    let (_, list) = c.fx.send("GET", "/projects", Some(&c.admin), true).await;
    assert_eq!(
        list[0]["try_environment_id"],
        c.staging.to_string(),
        "{list}"
    );
}

#[tokio::test]
async fn safe_publish_is_not_turned_on_for_a_mapped_environment() {
    let c = setup().await;
    c.map(c.staging, "non_production").await;
    // The catalog of the environment is attached to the engine, as safe publish needs.
    let catalog = c
        .id(
            "INSERT INTO registry.catalogs (name, kind, config) \
             VALUES ('analytics', 'iceberg', '{}'::jsonb) \
             ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
            &[],
        )
        .await;
    c.sql(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
         SELECT d.engine_id, $2 FROM dbt.projects p \
           JOIN query.databases d ON d.id = p.engine_database_id WHERE p.id = $1",
        &[c.project, catalog],
    )
    .await;
    let (s, b) =
        c.fx.send_json(
            "PUT",
            &format!("/projects/{}/environments/{}/wap", c.project, c.staging),
            Some(&c.admin),
            true,
            r#"{"enabled":true}"#,
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "airflow_environment_mapped", "{b}");
}

#[tokio::test]
async fn a_confirming_step_that_has_counted_nothing_says_nothing_about_a_dag() {
    let c = setup().await;
    let (dep, path) = confirming(&c, 0, 0, "").await;
    assert_eq!(dag_states(&c.ok(&path).await), ["unknown", "unknown"]);
    // The columns may be empty altogether.
    c.sql(
        "UPDATE airflow.steps SET done = NULL, total = NULL WHERE deployment_id = $1",
        &[dep],
    )
    .await;
    assert_eq!(dag_states(&c.ok(&path).await), ["unknown", "unknown"]);
}

#[tokio::test]
async fn a_removed_dag_is_not_said_to_be_gone_before_airflow_confirmed_the_release() {
    let c = setup().await;
    let (r1, r2) = (c.release(1).await, c.release(2).await);
    c.map(c.staging, "non_production").await;
    c.dag_check(r1, "passed", &[("a", "1"), ("gone", "1")])
        .await;
    c.dag_check(r2, "passed", &[("a", "1")]).await;
    c.sql(
        "UPDATE dbt.environments SET release_id = $2 WHERE id = $1",
        &[c.staging, r1],
    )
    .await;
    let dep = c.deployment(c.staging, r2, "deploying", 10).await;
    let path = format!("/releases/{r2}/rollout");
    c.step("deployment_id", dep, "confirming", "running", 5, 0, 1, "a")
        .await;
    assert_eq!(dag_states(&c.ok(&path).await), ["waiting", "waiting"]);
    // Every DAG of the release is there, and the step has not ended.
    c.sql(
        "UPDATE airflow.steps SET done = 1, waiting_for = '{}' WHERE deployment_id = $1",
        &[dep],
    )
    .await;
    assert_eq!(dag_states(&c.ok(&path).await), ["loaded", "waiting"]);
    // It failed, and the environment is not back yet.
    c.sql(
        "UPDATE airflow.steps SET state = 'failed', finished_at = now() WHERE deployment_id = $1",
        &[dep],
    )
    .await;
    assert_eq!(dag_states(&c.ok(&path).await), ["loaded", "unknown"]);
    c.sql(
        "UPDATE airflow.steps SET state = 'done' WHERE deployment_id = $1",
        &[dep],
    )
    .await;
    assert_eq!(dag_states(&c.ok(&path).await), ["loaded", "not_deployed"]);
    // A redeploy of what the environment already runs: the DAG went with the first one.
    c.sql(
        "UPDATE airflow.steps SET state = 'running', finished_at = NULL WHERE deployment_id = $1",
        &[dep],
    )
    .await;
    c.sql(
        "UPDATE dbt.environments SET release_id = $2 WHERE id = $1",
        &[c.staging, r2],
    )
    .await;
    assert_eq!(dag_states(&c.ok(&path).await), ["loaded", "not_deployed"]);
}
