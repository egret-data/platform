//! Deployment environments and jobs (P3 BE#1) against a real database, the real Cedar PDP and
//! the real `WsContext`: CRUD, validation, run-as anti-escalation, workspace containment, the
//! guard-removal permission table and audit.

mod common;
use axum::http::StatusCode;
use common::{engine, noread_role, only_role, Fixture, User, DEPLOY_PERMS};
use egret_audit::AuditEvent;
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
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
    let project = p["id"].as_str().unwrap().parse().unwrap();
    Ctx { fx, admin, project }
}

impl Ctx {
    fn p(&self, rest: &str) -> String {
        format!("/projects/{}{rest}", self.project)
    }

    async fn call(&self, m: &str, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(m, &self.p(rest), Some(who), true, &body.to_string())
            .await
    }

    async fn env(&self, name: &str, kind: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            "/environments",
            &self.admin,
            json!({"name": name, "deployment_type": kind,
                   "target_catalog": "analytics", "target_schema": name}),
        )
        .await
    }

    async fn job(&self, env: &str, name: &str, extra: Value) -> (StatusCode, Value) {
        let mut b = json!({"name": name, "environment_id": env, "steps": ["build"]});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            b[k] = v;
        }
        self.call("POST", "/jobs", &self.admin, b).await
    }
}

async fn send_as(fx: &Fixture, m: &str, path: &str, u: &User, body: &str) -> (StatusCode, Value) {
    fx.send_json(m, path, Some(u), true, body).await
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

async fn actions(fx: &Fixture) -> Vec<String> {
    fx.drain_audit()
        .await
        .into_iter()
        .filter_map(|e| match e {
            AuditEvent::Mutation { action, .. } => Some(action),
            _ => None,
        })
        .collect()
}

/// The job list says what the newest run did (the UI shows "Never run" only when there is none).
#[tokio::test]
async fn a_job_reports_its_newest_run() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let (s, j) = c.job(&id(&e), "nightly", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    assert_eq!(j["last_run"], Value::Null, "no run yet");
    let (job, env, proj) = (
        id(&j),
        id(&e),
        j["project_id"].as_str().unwrap().to_string(),
    );
    let (job_u, env_u) = (
        job.parse::<uuid::Uuid>().unwrap(),
        env.parse::<uuid::Uuid>().unwrap(),
    );
    for (status, ago) in [("success", 20), ("error", 10)] {
        sqlx::query(
            "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, triggered_kind, \
             queued_at, finished_at) VALUES ($1::uuid, $2, $3, $4, 'user', \
             now() - make_interval(mins => $5), now() - make_interval(mins => $5))",
        )
        .bind(&proj)
        .bind(job_u)
        .bind(env_u)
        .bind(status)
        .bind(ago)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    let (s, list) = c.call("GET", "/jobs", &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let last = &list[0]["last_run"];
    assert_eq!(last["status"], "error", "{list}");
    assert!(
        last["id"].is_string() && last["finished_at"].is_string(),
        "{last}"
    );
    let (s, one) = c
        .call("GET", &format!("/jobs/{job}"), &c.admin, json!({}))
        .await;
    assert_eq!(
        (s, one["last_run"]["status"].as_str()),
        (StatusCode::OK, Some("error")),
        "{one}"
    );
}

/// The run-as principal is a real workspace service account (so it is listed under Service
/// accounts and an admin can grant it catalog rights by the ordinary flow), whose engine username
/// is exactly the principal the runner signs for. Creating the same environment name again
/// reuses it (its grants stay); another workspace's account of the same name is never touched.
#[tokio::test]
async fn an_environment_creates_its_run_as_service_account() {
    let c = setup().await;
    let (s, e) = c.env("prod", "production").await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let principal = e["run_as"]["principal"].as_str().unwrap().to_string();
    let rows: Vec<(String, Option<String>, String, Option<uuid::Uuid>)> = sqlx::query_as(
        "SELECT sa.name, u.username::text, u.status, sa.workspace_id FROM service_accounts sa \
         JOIN users u ON u.id = sa.user_id WHERE sa.name = $1",
    )
    .bind(&principal)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1, "one service account named {principal}");
    assert_eq!(
        rows[0].1.as_deref(),
        Some(principal.as_str()),
        "engine username"
    );
    assert_eq!(rows[0].2, "active");
    assert!(rows[0].3.is_some(), "workspace scoped");
    // Deleting the environment and creating it again must not fail or duplicate the account.
    let eid = id(&e);
    let (s, _) = c
        .call(
            "DELETE",
            &format!("/environments/{eid}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert!(s.is_success(), "{s}");
    let (s, e2) = c.env("prod", "production").await;
    assert_eq!(s, StatusCode::CREATED, "{e2}");
    assert_eq!(e2["run_as"]["principal"], e["run_as"]["principal"]);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM service_accounts WHERE name = $1")
        .bind(&principal)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn environment_crud_applies_defaults_derives_the_principal_and_audits() {
    let c = setup().await;
    let (s, e) = c.env("prod", "production").await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    assert_eq!(e["kind"], "deployment");
    assert_eq!(e["dbt_version"], "1.10", "project default");
    assert_eq!(e["git_ref"], Value::Null);
    assert_eq!(e["job_count"], 0);
    assert_eq!(e["state"], Value::Null);
    assert_eq!(
        e["run_as"]["principal"],
        format!("svc_dbt_{}_prod", c.fx.slug)
    );
    let eid = id(&e);

    let (s, list) = c.call("GET", "/environments", &c.admin, json!({})).await;
    assert_eq!(
        (s, list.as_array().map(Vec::len)),
        (StatusCode::OK, Some(1))
    );
    let (s, up) = c
        .call(
            "PATCH",
            &format!("/environments/{eid}"),
            &c.admin,
            json!({"git_ref": "release/1", "env_vars": {"DBT_FOO": "bar"}, "target_schema": "marts"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(up["git_ref"], "release/1");
    assert_eq!(up["env_vars"]["DBT_FOO"], "bar");
    assert_eq!(up["target_schema"], "marts");
    assert_eq!(
        up["run_as"], e["run_as"],
        "run-as is untouched by an ordinary edit"
    );
    let (s, up) = c
        .call(
            "PATCH",
            &format!("/environments/{eid}"),
            &c.admin,
            json!({"clear_git_ref": true}),
        )
        .await;
    assert_eq!((s, &up["git_ref"]), (StatusCode::OK, &Value::Null));

    let (s, _) = c
        .call(
            "DELETE",
            &format!("/environments/{eid}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = c
        .call("GET", &format!("/environments/{eid}"), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        actions(&c.fx)
            .await
            .into_iter()
            .filter(|a| a.starts_with("dbt_environment:"))
            .collect::<Vec<_>>(),
        [
            "dbt_environment:create",
            "dbt_environment:update",
            "dbt_environment:update",
            "dbt_environment:delete"
        ]
    );
}

#[tokio::test]
async fn at_most_one_production_per_project_and_names_are_unique() {
    let c = setup().await;
    assert_eq!(c.env("prod", "production").await.0, StatusCode::CREATED);
    let (s, b) = c.env("prod2", "production").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "production_environment_exists");
    let (s, stg) = c.env("stg", "staging").await;
    assert_eq!(s, StatusCode::CREATED, "{stg}");
    // Promoting staging to production is the same rule.
    let (s, b) = c
        .call(
            "PATCH",
            &format!("/environments/{}", id(&stg)),
            &c.admin,
            json!({"deployment_type": "production"}),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("production_environment_exists"))
    );
    let (s, _) = c.env("stg", "staging").await;
    assert_eq!(s, StatusCode::CONFLICT, "duplicate name");
}

/// R3 (QA #1021): the environment's variables are an allowlist, refused at the API (not only
/// when a run starts): nothing that changes PATH, the loader, python, git, a proxy or TLS, and no
/// value that would become a second variable.
#[tokio::test]
async fn env_vars_outside_the_allowlist_are_refused_at_the_api() {
    let c = setup().await;
    let cases: Vec<(&str, &str)> = vec![
        ("PATH", "/tmp/evil"),
        ("LD_PRELOAD", "/tmp/x.so"),
        ("PYTHONPATH", "/tmp"),
        ("GIT_SSH_COMMAND", "sh -c x"),
        ("HTTPS_PROXY", "http://x"),
        ("http_proxy", "http://x"),
        ("SSL_CERT_FILE", "/tmp/ca"),
        ("REQUESTS_CA_BUNDLE", "/tmp/ca"),
        ("DBT_PROFILES_DIR", "/tmp"),
        ("DBT_TARGET_PATH", "/tmp"),
        ("DBT_PROJECT_DIR", "/tmp"),
        ("HOME", "/tmp"),
        ("lowercase", "x"),
        ("DBT_OK", "a\nPATH=/tmp/evil"),
        ("DBT_OK", "a\rb"),
        ("DBT_OK", "a\u{0}b"),
    ];
    for (k, v) in &cases {
        let (s, b) = c
            .call(
                "POST",
                "/environments",
                &c.admin,
                json!({"name": "stg", "deployment_type": "staging", "target_catalog": "a",
                       "target_schema": "b", "env_vars": {*k: *v}}),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "create {k}={v:?}: {b}");
    }
    let (s, e) = c
        .call(
            "POST",
            "/environments",
            &c.admin,
            json!({"name": "ok", "deployment_type": "staging", "target_catalog": "a",
                   "target_schema": "b", "env_vars": {"DBT_ENV_REGION": "eu", "MY_FLAG": "1"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let id = e["id"].as_str().unwrap();
    for (k, v) in &cases {
        let (s, b) = c
            .call(
                "PATCH",
                &format!("/environments/{id}"),
                &c.admin,
                json!({"env_vars": {*k: *v}}),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "update {k}={v:?}: {b}");
    }
}

#[tokio::test]
async fn secret_looking_env_var_names_and_bad_identifiers_are_refused() {
    let c = setup().await;
    for bad in ["API_TOKEN", "db_secret", "MY_PASSWORD", "EGRET_X"] {
        let (s, b) = c
            .call(
                "POST",
                "/environments",
                &c.admin,
                json!({"name": "stg", "deployment_type": "staging", "target_catalog": "a",
                       "target_schema": "b", "env_vars": {bad: "x"}}),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {b}");
    }
    for (field, v) in [
        ("name", "Prod!"),
        ("target_catalog", "a; drop"),
        ("target_schema", "x y"),
        ("git_ref", "--upload-pack=x"),
        ("git_ref", "a/../b"),
    ] {
        let mut body = json!({"name": "stg", "deployment_type": "staging",
            "target_catalog": "a", "target_schema": "b"});
        body[field] = json!(v);
        let (s, b) = c.call("POST", "/environments", &c.admin, body).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{field}={v}: {b}");
    }
}

#[tokio::test]
async fn an_environment_with_jobs_cannot_be_deleted() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let (_, e2) = c.env("stg", "staging").await;
    let (s, j) = c.job(&id(&e), "nightly", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let (s, b) = c
        .call(
            "DELETE",
            &format!("/environments/{}", id(&e)),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("environment_has_jobs"))
    );
    // A job that only defers to it counts too.
    let (s, j2) = c
        .job(
            &id(&e2),
            "stg_job",
            json!({"defer_to": {"kind": "environment", "id": id(&e)}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j2}");
    let (_, b) = c
        .call(
            "DELETE",
            &format!("/environments/{}", id(&e)),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(b["code"], "environment_has_jobs");
    // Gone once the jobs are.
    for j in [id(&j), id(&j2)] {
        let (s, _) = c
            .call("DELETE", &format!("/jobs/{j}"), &c.admin, json!({}))
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
    let (s, _) = c
        .call(
            "DELETE",
            &format!("/environments/{}", id(&e)),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn run_as_cannot_be_pointed_at_an_unmanaged_principal() {
    let c = setup().await;
    let (_, prod) = c.env("prod", "production").await;
    let (_, stg) = c.env("stg", "staging").await;
    let managed = prod["run_as"]["principal"].as_str().unwrap().to_string();
    let eid = id(&stg);

    // A person, a lineage principal, a made-up service name: none is managed here.
    for bad in [
        "alice",
        "egret-lineage",
        "svc_dbt_other_ws_prod",
        "svc_dbt_",
    ] {
        let (s, b) = c
            .call(
                "PATCH",
                &format!("/environments/{eid}"),
                &c.admin,
                json!({"run_as": {"principal": bad}}),
            )
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {b}");
        assert_eq!(b["code"], "run_as_not_allowed");
    }
    // Create with an unmanaged principal is refused the same way.
    let (s, b) = c
        .call(
            "POST",
            "/environments",
            &c.admin,
            json!({"name": "qa", "deployment_type": "staging", "target_catalog": "a",
                   "target_schema": "b", "run_as": {"principal": "alice"}}),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("run_as_not_allowed"))
    );

    // An environment manager WITHOUT set_run_as is refused (403) before any lookup.
    let mgr = c.fx.member(&only_role("dbt:environment:manage")).await;
    let (s, _) = c
        .call(
            "PATCH",
            &format!("/environments/{eid}"),
            &mgr,
            json!({"run_as": {"principal": managed}}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // ... but may edit anything else.
    let (s, _) = c
        .call(
            "PATCH",
            &format!("/environments/{eid}"),
            &mgr,
            json!({"target_schema": "z"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    // With the right, a managed principal of this workspace is accepted and audited separately.
    c.fx.drain_audit().await;
    let ra = c.fx.member("dbt_env_manager_and_run_as").await;
    let (s, b) = c
        .call(
            "PATCH",
            &format!("/environments/{eid}"),
            &ra,
            json!({"run_as": {"principal": managed}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["run_as"]["principal"], managed.as_str());
    let a = actions(&c.fx).await;
    assert!(
        a.contains(&"dbt_environment:set_run_as".to_string()),
        "{a:?}"
    );
}

#[tokio::test]
async fn a_principal_of_another_workspace_is_never_accepted() {
    let c = setup().await;
    let other = setup().await;
    let (_, theirs) = other.env("prod", "production").await;
    let foreign = theirs["run_as"]["principal"].as_str().unwrap();
    let ra = c.fx.member("dbt_env_manager_and_run_as").await;
    let (_, stg) = c.env("stg", "staging").await;
    let (s, b) = c
        .call(
            "PATCH",
            &format!("/environments/{}", id(&stg)),
            &ra,
            json!({"run_as": {"principal": foreign}}),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("run_as_not_allowed"))
    );
}

#[tokio::test]
async fn derived_principals_never_collide_across_projects() {
    let c = setup().await;
    let (_, a) = c.env("prod", "production").await;
    // A second project in the same workspace with an environment of the same name.
    let eng = engine(&c.fx, c.fx.ws.0, "trino", Some("ranger"), 2).await;
    let (_, p2) =
        c.fx.send_json(
            "POST",
            "/projects",
            Some(&c.admin),
            true,
            &json!({"name": "Other", "repo_url": "https://git.example.test:1/acme/o.git",
                    "engine_database_id": eng, "dev_catalog": "d"})
            .to_string(),
        )
        .await;
    let (s, b) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{}/environments", id(&p2)),
            Some(&c.admin),
            true,
            &json!({"name": "prod", "deployment_type": "production",
                    "target_catalog": "a", "target_schema": "b"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_ne!(a["run_as"]["principal"], b["run_as"]["principal"]);
}

#[tokio::test]
async fn jobs_crud_defaults_validation_and_audit() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let (s, j) = c
        .job(
            &id(&e),
            "nightly",
            json!({"schedule": {"cron": "0 6 * * *", "timezone": "Asia/Ho_Chi_Minh"},
                   "steps": ["build --select tag:daily", "source freshness"]}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    assert_eq!(j["enabled"], true);
    assert_eq!(j["timeout_s"], 3600);
    assert_eq!(j["on_overlap"], "skip");
    assert_eq!(j["last_run"], Value::Null);
    // 06:00 +07 is 23:00 UTC the evening before (BE#3: `next_run_at` is computed)
    assert!(
        j["next_run_at"].as_str().unwrap().contains("T23:00:00"),
        "{j}"
    );
    let jid = id(&j);

    let (s, up) = c
        .call(
            "PATCH",
            &format!("/jobs/{jid}"),
            &c.admin,
            json!({"enabled": false, "clear_schedule": true, "on_overlap": "queue"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(
        (up["enabled"].clone(), up["schedule"].clone()),
        (json!(false), Value::Null)
    );
    assert_eq!(up["on_overlap"], "queue");
    assert_eq!(up["steps"], j["steps"], "untouched");

    let (_, list) = c
        .call(
            "GET",
            &format!("/jobs?environment={}", id(&e)),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(list.as_array().map(Vec::len), Some(1));
    let (_, list) = c
        .call(
            "GET",
            &format!("/jobs?environment={}", Uuid::new_v4()),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(list.as_array().map(Vec::len), Some(0));
    let (_, e2) = c.env("env2", "staging").await;
    let (s, _) = c
        .call(
            "PATCH",
            &format!("/jobs/{jid}"),
            &c.admin,
            json!({"environment_id": id(&e2)}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = c
        .call("DELETE", &format!("/jobs/{jid}"), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let a: Vec<String> = actions(&c.fx)
        .await
        .into_iter()
        .filter(|a| a.starts_with("dbt_job:"))
        .collect();
    assert_eq!(
        a,
        [
            "dbt_job:create",
            "dbt_job:update",
            "dbt_job:update",
            "dbt_job:delete"
        ]
    );
}

#[tokio::test]
async fn unsafe_steps_schedules_and_timeouts_are_refused() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let eid = id(&e);
    for steps in [
        json!(["run-operation drop_all"]),
        json!(["build --profiles-dir /tmp/x"]),
        json!(["build --vars '{a: 1}'"]),
        json!(["build; rm -rf /"]),
        json!(["build $(id)"]),
        json!(["deps"]),
        json!([]),
    ] {
        let (s, b) = c.job(&eid, "j", json!({"steps": steps})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{steps}: {b}");
    }
    for sched in [
        json!({"cron": "not a cron", "timezone": "UTC"}),
        json!({"cron": "* * * * *", "timezone": "UTC"}),
        json!({"cron": "*/2 * * * *", "timezone": "UTC"}),
        json!({"cron": "0 6 * * *", "timezone": "Mars/Olympus"}),
        json!({"cron": "0 0 6 * * *", "timezone": "UTC"}),
    ] {
        let (s, b) = c.job(&eid, "j", json!({"schedule": sched})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{sched}: {b}");
    }
    for t in [0, 59, 86401] {
        let (s, _) = c.job(&eid, "j", json!({"timeout_s": t})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "timeout {t}");
    }
    let (s, b) = c
        .job(
            &eid,
            "j",
            json!({"notifications": {"on_failure": [{"kind": "webhook", "target": "http://x"}]}}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
}

#[tokio::test]
async fn defer_targets_must_exist_in_this_project_and_not_be_the_job_itself() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let (_, j) = c.job(&id(&e), "a", json!({})).await;
    let jid = id(&j);
    let (s, _) = c
        .call(
            "PATCH",
            &format!("/jobs/{jid}"),
            &c.admin,
            json!({"defer_to": {"kind": "job", "id": jid}}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "self defer");
    let (s, _) = c
        .job(
            &id(&e),
            "b",
            json!({"defer_to": {"kind": "job", "id": Uuid::new_v4()}}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = c.job(&Uuid::new_v4().to_string(), "b", json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "unknown environment");
    let (s, jb) = c
        .job(
            &id(&e),
            "b",
            json!({"defer_to": {"kind": "job", "id": jid}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{jb}");
    let (s, b) = c
        .call("DELETE", &format!("/jobs/{jid}"), &c.admin, json!({}))
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("job_is_deferred_to"))
    );
}

#[tokio::test]
async fn validate_schedule_reports_validity_and_the_next_five_fire_times() {
    let c = setup().await;
    let (s, b) = c
        .call(
            "POST",
            "/jobs/validate-schedule",
            &c.admin,
            json!({"cron": "0 6 * * *", "timezone": "Asia/Ho_Chi_Minh"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["valid"], true);
    assert_eq!(b["error"], Value::Null);
    let t = b["next_fire_times"].as_array().unwrap();
    assert_eq!(t.len(), 5);
    // 06:00 in UTC+7 is 23:00 UTC the day before.
    assert!(
        t.iter().all(|x| x.as_str().unwrap().contains("T23:00:00")),
        "{t:?}"
    );
    for (cron, tz) in [
        ("nope", "UTC"),
        ("* * * * *", "UTC"),
        ("0 6 * * *", "Nowhere/X"),
    ] {
        let (s, b) = c
            .call(
                "POST",
                "/jobs/validate-schedule",
                &c.admin,
                json!({"cron": cron, "timezone": tz}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["valid"], false, "{cron} {tz}");
        assert!(b["error"].is_string());
        assert_eq!(b["next_fire_times"], json!([]));
    }
}

#[tokio::test]
async fn ids_of_another_workspace_are_404_everywhere() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let (_, j) = c.job(&id(&e), "nightly", json!({})).await;

    let other = Fixture::new().await;
    other.set_feature(true).await;
    let intruder = other.member("ws_admin").await;
    let p = c.project;
    for (m, rest) in [
        ("GET", format!("/projects/{p}/environments")),
        ("POST", format!("/projects/{p}/environments")),
        ("GET", format!("/projects/{p}/environments/{}", id(&e))),
        ("PATCH", format!("/projects/{p}/environments/{}", id(&e))),
        ("DELETE", format!("/projects/{p}/environments/{}", id(&e))),
        ("GET", format!("/projects/{p}/jobs")),
        ("GET", format!("/projects/{p}/jobs/{}", id(&j))),
        ("PATCH", format!("/projects/{p}/jobs/{}", id(&j))),
        ("DELETE", format!("/projects/{p}/jobs/{}", id(&j))),
    ] {
        let body = if m == "POST" {
            json!({"name": "x", "deployment_type": "staging", "target_catalog": "a", "target_schema": "b"})
        } else {
            json!({})
        };
        let (s, b) = other
            .send_json(m, &rest, Some(&intruder), true, &body.to_string())
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{m} {rest}: {b}");
    }
    // Same-workspace but wrong project: an environment id under another project is 404 too.
    let eng = engine(&c.fx, c.fx.ws.0, "trino", Some("ranger"), 3).await;
    let (_, p2) =
        c.fx.send_json(
            "POST",
            "/projects",
            Some(&c.admin),
            true,
            &json!({"name": "P2", "repo_url": "https://git.example.test:1/a/b.git",
                    "engine_database_id": eng, "dev_catalog": "d"})
            .to_string(),
        )
        .await;
    let (s, _) =
        c.fx.send(
            "GET",
            &format!("/projects/{}/environments/{}", id(&p2), id(&e)),
            Some(&c.admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The original is intact.
    let (s, _) = c
        .call("GET", &format!("/jobs/{}", id(&j)), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::OK);
}

/// Guard-removal table: for every route, a role with `dbt:read` + the route's permission passes,
/// one with `dbt:read` alone is 403, one with the permission but NOT `dbt:read` is 403. Removing
/// either check from `need` makes a row fail.
#[tokio::test]
async fn every_deploy_route_needs_dbt_read_and_its_own_permission() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let (_, j) = c.job(&id(&e), "nightly", json!({})).await;
    let (eid, jid, run, rid) = (id(&e), id(&j), Uuid::new_v4(), Uuid::new_v4());
    let routes: Vec<(&str, String, &str, Value)> = vec![
        (
            "GET",
            "/environments".into(),
            "dbt:environment:read",
            json!({}),
        ),
        (
            "GET",
            format!("/environments/{eid}"),
            "dbt:environment:read",
            json!({}),
        ),
        (
            "GET",
            format!("/environments/{eid}/state"),
            "dbt:environment:read",
            json!({}),
        ),
        (
            "POST",
            "/environments".into(),
            "dbt:environment:manage",
            json!({}),
        ),
        (
            "PATCH",
            format!("/environments/{eid}"),
            "dbt:environment:manage",
            json!({}),
        ),
        (
            "DELETE",
            format!("/environments/{}", Uuid::new_v4()),
            "dbt:environment:manage",
            json!({}),
        ),
        ("GET", "/jobs".into(), "dbt:job:read", json!({})),
        ("GET", format!("/jobs/{jid}"), "dbt:job:read", json!({})),
        ("POST", "/jobs".into(), "dbt:job:manage", json!({})),
        (
            "POST",
            "/jobs/validate-schedule".into(),
            "dbt:job:manage",
            json!({"cron": "0 6 * * *", "timezone": "UTC"}),
        ),
        ("PATCH", format!("/jobs/{jid}"), "dbt:job:manage", json!({})),
        (
            "DELETE",
            format!("/jobs/{}", Uuid::new_v4()),
            "dbt:job:manage",
            json!({}),
        ),
        ("POST", format!("/jobs/{jid}/run"), "dbt:job:run", json!({})),
        (
            "POST",
            format!("/runs/{run}/cancel"),
            "dbt:job:run",
            json!({}),
        ),
        ("GET", "/runs".into(), "dbt:run:read", json!({})),
        (
            "GET",
            format!("/jobs/{jid}/runs"),
            "dbt:run:read",
            json!({}),
        ),
        ("GET", format!("/runs/{rid}"), "dbt:run:read", json!({})),
        (
            "GET",
            format!("/runs/{rid}/steps/0/logs"),
            "dbt:run:read",
            json!({}),
        ),
        (
            "GET",
            format!("/runs/{rid}/artifacts/manifest.json"),
            "dbt:run:read",
            json!({}),
        ),
        // P4.1 (releases, deployments, promotion policy, inbox).
        ("GET", "/releases".into(), "dbt:release:read", json!({})),
        (
            "GET",
            format!("/releases/{rid}"),
            "dbt:release:read",
            json!({}),
        ),
        (
            "POST",
            "/releases".into(),
            "dbt:release:create",
            json!({"sha": "0123456789abcdef0123456789abcdef01234567"}),
        ),
        ("GET", "/deployments".into(), "dbt:release:read", json!({})),
        (
            "GET",
            format!("/deployments/{rid}"),
            "dbt:release:read",
            json!({}),
        ),
        (
            "POST",
            format!("/environments/{eid}/deployments"),
            "dbt:deploy",
            json!({"release_id": rid, "kind": "promote"}),
        ),
        (
            "POST",
            format!("/deployments/{rid}/approve"),
            "dbt:deploy",
            json!({}),
        ),
        (
            "POST",
            format!("/deployments/{rid}/reject"),
            "dbt:deploy",
            json!({"reason": "no"}),
        ),
        (
            "POST",
            format!("/deployments/{rid}/cancel"),
            "dbt:deploy",
            json!({}),
        ),
        (
            "PATCH",
            format!("/environments/{eid}/promotion-policy"),
            "dbt:policy:manage",
            json!({"mode": "manual", "source_env": null, "required_approvals": 1,
                   "allow_self_approval": false, "wait_minutes": 0, "freeze_windows": []}),
        ),
        // P4.2 (git host, change requests, CI, plan, preview): contract stubs, 501 once allowed.
        // `GET /git-host` needs `dbt:manage`: tests/git_host.rs (not a DEPLOY_PERMS permission).
        ("GET", "/change-requests".into(), "dbt:cr:read", json!({})),
        (
            "POST",
            "/change-requests".into(),
            "dbt:cr:create",
            json!({"branch": "feat/x", "title": "t"}),
        ),
        ("GET", "/change-requests/1".into(), "dbt:cr:read", json!({})),
        (
            "PATCH",
            "/change-requests/1".into(),
            "dbt:cr:create",
            json!({}),
        ),
        (
            "POST",
            "/change-requests/1/close".into(),
            "dbt:cr:create",
            json!({}),
        ),
        (
            "POST",
            "/change-requests/1/reopen".into(),
            "dbt:cr:create",
            json!({}),
        ),
        (
            "POST",
            "/change-requests/1/sync".into(),
            "dbt:cr:read",
            json!({}),
        ),
        (
            "GET",
            "/change-requests/1/timeline".into(),
            "dbt:cr:read",
            json!({}),
        ),
        (
            "GET",
            "/change-requests/1/ci-runs".into(),
            "dbt:cr:read",
            json!({}),
        ),
        (
            "GET",
            format!("/change-requests/1/ci-runs/{rid}"),
            "dbt:cr:read",
            json!({}),
        ),
        (
            "POST",
            "/change-requests/1/ci-runs".into(),
            "dbt:ci:run",
            json!({}),
        ),
        (
            "POST",
            format!("/change-requests/1/ci-runs/{rid}/cancel"),
            "dbt:ci:run",
            json!({}),
        ),
        (
            "GET",
            format!("/change-requests/1/ci-runs/{rid}/checks/parse/log"),
            "dbt:cr:read",
            json!({}),
        ),
        (
            "GET",
            "/change-requests/1/plan".into(),
            "dbt:cr:read",
            json!({}),
        ),
        (
            "POST",
            "/change-requests/1/preview".into(),
            "dbt:ci:preview",
            json!({"model": "m"}),
        ),
        ("GET", "/ci-settings".into(), "dbt:cr:read", json!({})),
        (
            "PUT",
            "/ci-settings".into(),
            "dbt:policy:manage",
            json!({"environment_id": null, "defer_environment_id": null, "no_baseline": "skip",
                   "vars": {}, "max_concurrent": 2, "stale_days": 14}),
        ),
    ];
    let mut users = std::collections::BTreeMap::new();
    for p in DEPLOY_PERMS {
        users.insert((p, true), c.fx.member(&only_role(p)).await);
        users.insert((p, false), c.fx.member(&noread_role(p)).await);
    }
    let viewer = c.fx.member("ws_viewer").await;
    let editor = c.fx.member("ws_editor").await;
    for (m, rest, perm, body) in &routes {
        let path = c.p(rest);
        let body_s = body.to_string();
        let (s, b) = send_as(&c.fx, m, &path, &users[&(*perm, true)], &body_s).await;
        assert!(
            s != StatusCode::FORBIDDEN,
            "{m} {rest} with {perm}: {s} {b}"
        );
        let (s, _) = send_as(&c.fx, m, &path, &users[&(*perm, false)], &body_s).await;
        assert_eq!(
            s,
            StatusCode::FORBIDDEN,
            "{m} {rest}: {perm} without dbt:read"
        );
        for other in DEPLOY_PERMS.iter().filter(|o| *o != perm) {
            let (s, _) = send_as(&c.fx, m, &path, &users[&(*other, true)], &body_s).await;
            if rest.starts_with("/deployments/")
                && rest.ends_with("/cancel")
                && *other == "dbt:policy:manage"
            {
                // Whoever manages the promotion policy may cancel any deployment.
                assert_ne!(s, StatusCode::FORBIDDEN, "{m} {rest}: {other} may cancel");
                continue;
            }
            assert_eq!(
                s,
                StatusCode::FORBIDDEN,
                "{m} {rest}: {other} is not {perm}"
            );
        }
        for (who, u) in [("viewer", &viewer), ("editor", &editor)] {
            let (s, _) = send_as(&c.fx, m, &path, u, &body_s).await;
            // An editor sees environments, jobs and run history (as a developer does in dbt
            // Cloud); changing or running anything stays with the admin.
            let reads = who == "editor"
                && matches!(
                    *perm,
                    "dbt:environment:read"
                        | "dbt:job:read"
                        | "dbt:run:read"
                        | "dbt:cr:read"
                        | "dbt:cr:create"
                        | "dbt:ci:run"
                );
            if reads {
                assert_ne!(s, StatusCode::FORBIDDEN, "editor {m} {rest}");
            } else {
                assert_eq!(s, StatusCode::FORBIDDEN, "{who} {m} {rest}");
            }
        }
        // The admin is seeded every one of them.
        let (s, b) =
            c.fx.send_json(m, &path, Some(&c.admin), true, &body.to_string())
                .await;
        assert_ne!(s, StatusCode::FORBIDDEN, "admin {m} {rest}: {b}");
    }
    // The role is refused before the body is looked at.
    let (s, _) =
        c.fx.send_json("POST", &c.p("/jobs"), Some(&viewer), true, "not json")
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn session_defer_needs_dbt_develop_and_the_state_route_is_real() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let (_, _j) = c.job(&id(&e), "nightly", json!({})).await;
    let editor = c.fx.member("ws_editor").await; // dbt:read + dbt:develop
    let viewer = c.fx.member("ws_viewer").await;
    let body = json!({"environment": id(&e)});
    // The editor holds dbt:develop, so this is never a permission error.
    let (s, b) = c
        .call("POST", "/session/defer", &editor, body.clone())
        .await;
    assert_ne!(s, StatusCode::FORBIDDEN);
    // (with no launcher configured the session itself is 501; the real path is in session_runs)
    let _ = b;
    let (s, _) = c.call("POST", "/session/defer", &viewer, body).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // No run has succeeded yet: the state is 409 no_deferral_state, not 501.
    let (s, b) = c
        .call(
            "GET",
            &format!("/environments/{}/state", id(&e)),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("no_deferral_state"))
    );
}

/// P4.2 contract stage: an allowed caller reaches the handler, which answers 501; the
/// `dbt:manage` routes are refused to an editor, and the public webhook route is not part of
/// this router.
#[tokio::test]
async fn p42_routes_answer_501_after_authorisation() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    for (m, rest, who, want) in [
        // /change-requests is real now (tests/change_requests.rs).
        // /git-host is real now (not connected: 404, 404, 409); see tests/git_host.rs.
        ("GET", "/git-host", &c.admin, StatusCode::NOT_FOUND),
        ("DELETE", "/git-host", &c.admin, StatusCode::NOT_FOUND),
        (
            "POST",
            "/git-host/webhook-secret",
            &c.admin,
            StatusCode::CONFLICT,
        ),
        ("DELETE", "/git-host", &editor, StatusCode::FORBIDDEN),
        (
            "POST",
            "/git-host/webhook-secret",
            &editor,
            StatusCode::FORBIDDEN,
        ),
        (
            "POST",
            "/change-requests/1/preview",
            &editor,
            StatusCode::FORBIDDEN,
        ),
    ] {
        let (s, b) = c.fx.send(m, &c.p(rest), Some(who), true).await;
        assert_eq!(s, want, "{m} {rest}: {b}");
    }
}

/// P4.3-B routes (merge gate, diff views, policy): an allowed caller reaches the real handler (never
/// 501; the change request does not exist here, so 404 or 4xx); a caller without the route's permission gets a
/// 403 that names it, and `ws_viewer` (no `dbt:cr:read`) is refused the reads.
#[tokio::test]
async fn p43_routes_are_authorised_before_the_handler() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    let viewer = c.fx.member("ws_viewer").await;
    let rid = Uuid::new_v4();
    let reads = [
        "/change-requests/1/gate",
        "/change-requests/1/files",
        "/change-requests/1/diff?path=models/a.sql",
        "/change-requests/1/manifest-diff",
        "/policy",
    ];
    let _ = rid; // reviews and host identities are real since P4.3-A (tests/reviews.rs)
    let writes: [(&str, String, &str); 2] = [
        ("POST", "/change-requests/1/merge".into(), "dbt:merge"),
        ("POST", "/policy/reload".into(), "dbt:policy:manage"),
    ];
    for rest in reads {
        let (s, b) = c.fx.send("GET", &c.p(rest), Some(&c.admin), true).await;
        assert_ne!(s, StatusCode::NOT_IMPLEMENTED, "GET {rest}: {b}");
        assert_ne!(s, StatusCode::FORBIDDEN, "GET {rest}: {b}");
        let (s, b) = c.fx.send("GET", &c.p(rest), Some(&viewer), true).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "viewer GET {rest}: {b}");
    }
    for (m, rest, perm) in &writes {
        let body = r#"{"head_sha":"abc"}"#;
        let (s, b) =
            c.fx.send_json(m, &c.p(rest), Some(&c.admin), true, body)
                .await;
        assert_ne!(s, StatusCode::NOT_IMPLEMENTED, "{m} {rest}: {b}");
        assert_ne!(s, StatusCode::FORBIDDEN, "{m} {rest}: {b}");
        let (s, b) =
            c.fx.send_json(m, &c.p(rest), Some(&viewer), true, body)
                .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "viewer {m} {rest}: {b}");
        assert!(
            b["error"].as_str().unwrap_or_default().contains("dbt:"),
            "the 403 names a permission ({perm}): {b}"
        );
    }
    // The editor reviews and merges (never reloads the policy).
    for (m, rest, perm) in &writes {
        let (s, b) =
            c.fx.send_json(m, &c.p(rest), Some(&editor), true, r#"{"head_sha":"abc"}"#)
                .await;
        if *perm == "dbt:policy:manage" {
            assert_eq!(s, StatusCode::FORBIDDEN, "editor {m} {rest}: {b}");
        } else {
            assert!(
                s != StatusCode::FORBIDDEN && s != StatusCode::NOT_IMPLEMENTED,
                "{s} {b}"
            );
        }
    }
    let (s, b) =
        c.fx.send(
            "POST",
            &c.p("/change-requests/1/classification"),
            Some(&editor),
            true,
        )
        .await;
    // Raising a class is `dbt:policy:manage` (QA #1055 D1), so the editor is refused.
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}

/// `dbt.job_executor = none`: Run now says the server is not configured (503
/// `dbt_not_configured`), not "not implemented" (501): the route is built, the deployment is not.
#[tokio::test]
async fn run_now_without_a_job_executor_is_503_dbt_not_configured() {
    let c = setup().await;
    let (s, e) = c.env("dev", "staging").await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let (s, j) = c.job(&id(&e), "nightly", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let (s, b) = c
        .call(
            "POST",
            &format!("/jobs/{}/run", id(&j)),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert_eq!(b["code"], "dbt_not_configured", "{b}");
}

/// An instance of the fixture's workspace that `env` uses.
async fn map_to_airflow(c: &Ctx, env: &str, tier: &str) {
    let env: Uuid = env.parse().unwrap();
    let name = format!("a{}", &Uuid::new_v4().simple().to_string()[..12]);
    let instance: Uuid = sqlx::query_scalar(
        "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
         max_task_pods) VALUES ($1, $1, $2, 'w', $3, 5) RETURNING id",
    )
    .bind(name)
    .bind(c.fx.ws.0)
    .bind(tier)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(env)
    .bind(instance)
    .bind(c.project)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn an_environment_mapped_to_airflow_keeps_its_type_and_is_not_deleted() {
    let c = setup().await;
    let (_, e) = c.env("prod", "production").await;
    let env = id(&e);
    map_to_airflow(&c, &env, "production").await;
    actions(&c.fx).await;
    let path = format!("/environments/{env}");

    let (s, b) = c
        .call(
            "PATCH",
            &path,
            &c.admin,
            json!({"deployment_type": "staging"}),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("airflow_environment_mapped")),
        "{b}"
    );
    let (s, b) = c.call("DELETE", &path, &c.admin, json!({})).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("airflow_environment_mapped")),
        "{b}"
    );
    assert!(actions(&c.fx).await.is_empty(), "nothing changed");
    // Everything else about it may still change, also with the same type sent again.
    let (s, b) = c
        .call(
            "PATCH",
            &path,
            &c.admin,
            json!({"deployment_type": "production", "target_schema": "other"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn a_project_with_a_mapped_environment_is_not_deleted() {
    let c = setup().await;
    let (_, e) = c.env("ci", "staging").await;
    map_to_airflow(&c, &id(&e), "non_production").await;
    actions(&c.fx).await;

    let (s, b) = c.call("DELETE", "", &c.admin, json!({})).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("airflow_environment_mapped")),
        "{b}"
    );
    assert!(actions(&c.fx).await.is_empty(), "nothing changed");
    sqlx::query("DELETE FROM airflow.environment_instances WHERE project_id = $1")
        .bind(c.project)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = c.call("DELETE", "", &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
}
