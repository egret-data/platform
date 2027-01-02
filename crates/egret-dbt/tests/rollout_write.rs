//! The writes of Airflow DAG checks and tries before the tasks that carry them out: permission,
//! validation and lookup, then `422 airflow_not_ready`.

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

async fn setup_on(fx: Fixture) -> Ctx {
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({
        "name": "Shop",
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (s, p) = fx
        .send_json("POST", "/projects", Some(&admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let env = json!({"name": "staging", "deployment_type": "staging",
                     "target_catalog": "analytics", "target_schema": "staging"});
    let (s, e) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/environments"),
            Some(&admin),
            true,
            &env.to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let staging = e["id"].as_str().unwrap().parse().unwrap();
    Ctx {
        fx,
        admin,
        project,
        staging,
    }
}

async fn setup() -> Ctx {
    setup_on(Fixture::new().await).await
}

impl Ctx {
    async fn post(&self, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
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

    async fn check(&self, who: &User, body: Value) -> (StatusCode, Value) {
        self.post("/dag-checks", who, body).await
    }

    async fn start_try(&self, who: &User) -> (StatusCode, Value) {
        let body =
            json!({"dag_check_id": Uuid::new_v4(), "dag_id": "daily_sales", "branch": "feat/x"});
        self.post(&format!("/environments/{}/tries", self.staging), who, body)
            .await
    }

    async fn rows(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM airflow.dag_checks) + (SELECT count(*) FROM airflow.tries)",
        )
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap()
    }
}

fn not_ready((status, body): (StatusCode, Value), why: &str) {
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "airflow_not_ready", "{body}");
    assert_eq!(body["details"]["why"], why, "{body}");
}

#[tokio::test]
async fn with_airflow_off_every_write_says_so_and_writes_nothing() {
    let c = setup_on(Fixture::new().await.without_airflow()).await;
    // The remote is not asked: a branch that cannot be reached answers the same.
    for body in [
        json!({"branch": "unreachable"}),
        json!({"commit": "a".repeat(40)}),
    ] {
        not_ready(c.check(&c.admin, body).await, "disabled");
    }
    not_ready(c.start_try(&c.admin).await, "disabled");
    assert_eq!(c.rows().await, 0);
}

#[tokio::test]
async fn with_airflow_on_the_writes_are_not_ready_yet() {
    let c = setup().await;
    for body in [
        json!({"branch": "feat/x"}),
        json!({"commit": "a".repeat(40)}),
    ] {
        not_ready(c.check(&c.admin, body).await, "not_mapped");
    }
    not_ready(c.start_try(&c.admin).await, "not_mapped");
    assert_eq!(c.rows().await, 0);
}

#[tokio::test]
async fn a_dag_check_takes_a_branch_or_a_commit_and_not_both() {
    let c = setup().await;
    for body in [
        json!({}),
        json!({"branch": "feat/x", "commit": "a".repeat(40)}),
        json!({"commit": "a41c9e2"}),
        json!({"commit": "g".repeat(40)}),
        json!({"branch": "-x"}),
    ] {
        let (s, b) = c.check(&c.admin, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {b}");
    }
}

#[tokio::test]
async fn a_branch_that_cannot_be_read_is_named() {
    let c = setup().await;
    for (branch, code) in [
        ("no-such-branch", "branch_not_on_remote"),
        ("unreachable", "git_clone_failed"),
    ] {
        let (s, b) = c.check(&c.admin, json!({"branch": branch})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(b["code"], code, "{b}");
    }
}

#[tokio::test]
async fn the_permission_comes_before_the_lookup_and_others_are_not_found() {
    let c = setup().await;
    let nobody = c.fx.member(&noread_role("dbt:deploy")).await;
    let reader = c.fx.member(&only_role("dbt:release:read")).await;
    let none = Uuid::new_v4();
    let body = json!({"commit": "a".repeat(40)});
    let path = format!("/projects/{none}/dag-checks");
    for who in [&nobody, &reader] {
        let (s, _) =
            c.fx.send_json("POST", &path, Some(who), true, &body.to_string())
                .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }
    let (s, _) =
        c.fx.send_json("POST", &path, Some(&c.admin), true, &body.to_string())
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // A try without dbt:deploy is refused with the code of the environment's access. Whether
    // Airflow is ready is asked first, so the environment is mapped.
    let instance: Uuid = sqlx::query_scalar(
        "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
         phase, max_task_pods) VALUES ('w', 'ns-w', $1, 't', 'non_production', 'running', 5) \
         RETURNING id",
    )
    .bind(c.fx.ws.0)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(c.staging)
    .bind(instance)
    .bind(c.project)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, b) = c.start_try(&reader).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "deploy_not_allowed_in_env", "{b}");
    // Reads: nothing of these exists.
    for rest in [
        format!("/dag-checks/{none}"),
        format!("/tries/{none}"),
        format!("/releases/{none}/rollout"),
        format!("/environments/{none}/try-options"),
    ] {
        let path = format!("/projects/{}{rest}", c.project);
        let (s, b) = c.fx.send("GET", &path, Some(&c.admin), true).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}: {b}");
    }
    let (s, _) = c
        .post(&format!("/tries/{none}/stop"), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    c.fx.set_feature(false).await;
    let (s, _) = c.check(&c.admin, body).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}
