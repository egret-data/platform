//! CI runs of change requests through the API: settings, queueing with supersede, the
//! one-active-run-per-head rule, cancel, listing with checks, logs, and the permission edges.
//! Every effect is counted in the database.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

#[allow(dead_code)]
struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let name = Uuid::new_v4().simple().to_string();
    let repo = format!("acme/{name}");
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "P", "repo_url": format!("https://git.example.test/{repo}.git"),
                "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let tok = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "gh",
            None,
            "kubernetes.io/basic-auth",
            &[("username", "bot"), ("password", "good-token")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap();
    let (s, b) = fx
        .send_json(
            "PUT",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            true,
            &json!({"kind": "github", "token_secret_id": tok}).to_string(),
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    Ctx { fx, pid, repo }
}

impl Ctx {
    async fn open(&self, who: &User, branch: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": format!("t {branch}")}).to_string(),
            )
            .await
    }
    async fn n(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(Uuid::parse_str(&self.pid).unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
}

impl Ctx {
    async fn env(&self, admin: &User) -> String {
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.pid),
                Some(admin),
                true,
                &json!({"name": "ci", "deployment_type": "staging",
                        "target_catalog": "analytics", "target_schema": "ci_base"})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().to_string()
    }
    async fn configure(&self, admin: &User) {
        let env = self.env(admin).await;
        let (s, b) = self
            .fx
            .send_json(
                "PUT",
                &format!("/projects/{}/ci-settings", self.pid),
                Some(admin),
                true,
                &json!({"environment_id": env, "defer_environment_id": null,
                        "no_baseline": "skip", "vars": {}, "max_concurrent": 2, "stale_days": 14})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    fn runs(&self, n: i64) -> String {
        format!("/projects/{}/change-requests/{n}/ci-runs", self.pid)
    }
}

#[tokio::test]
async fn settings_default_validate_and_are_owned_by_the_project() {
    let c = setup().await;
    let admin = c.fx.member("ws_admin").await;
    let ed = c.fx.member("ws_editor").await;
    let url = format!("/projects/{}/ci-settings", c.pid);
    let (s, d) = c.fx.send("GET", &url, Some(&ed), false).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        (d["max_concurrent"].as_i64(), d["stale_days"].as_i64()),
        (Some(2), Some(14))
    );
    assert!(d["environment_id"].is_null());
    // Only a policy manager writes them.
    let body = json!({"environment_id": null, "defer_environment_id": null, "no_baseline": "full",
        "vars": {"limit": "10"}, "max_concurrent": 3, "stale_days": 7})
    .to_string();
    let (s, _) = c.fx.send_json("PUT", &url, Some(&ed), true, &body).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, d) = c.fx.send_json("PUT", &url, Some(&admin), true, &body).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        (d["no_baseline"].as_str(), d["vars"]["limit"].as_str()),
        (Some("full"), Some("10"))
    );
    // Out of range, and an environment of nowhere.
    for bad in [
        json!({"environment_id": null, "defer_environment_id": null, "no_baseline": "skip", "vars": {}, "max_concurrent": 0, "stale_days": 14}),
        json!({"environment_id": null, "defer_environment_id": null, "no_baseline": "skip", "vars": {}, "max_concurrent": 2, "stale_days": 400}),
        json!({"environment_id": Uuid::new_v4(), "defer_environment_id": null, "no_baseline": "skip", "vars": {}, "max_concurrent": 2, "stale_days": 14}),
    ] {
        let (s, _) =
            c.fx.send_json("PUT", &url, Some(&admin), true, &bad.to_string())
                .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn rerun_needs_ci_settings_then_queues_its_checks_and_refuses_a_second_on_the_same_head() {
    let c = setup().await;
    let admin = c.fx.member("ws_admin").await;
    let (s, cr) = c.open(&admin, "feat-ci").await;
    assert_eq!(s, StatusCode::CREATED, "{cr}");
    let (s, e) = c.fx.send("POST", &c.runs(1), Some(&admin), true).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("ci_not_configured")),
        "{e}"
    );
    c.configure(&admin).await;
    let (s, r) = c.fx.send("POST", &c.runs(1), Some(&admin), true).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    assert_eq!(r["status"], "queued");
    assert_eq!(r["trigger"], "manual");
    let names: Vec<_> = r["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "parse",
            "lint",
            "impact",
            "slim-build",
            "tests",
            "data-diff"
        ]
    );
    let schema = r["schema"].as_str().unwrap();
    assert!(
        schema.starts_with("ci_") && schema.ends_with("_1"),
        "{schema}"
    );
    let (s, e) = c.fx.send("POST", &c.runs(1), Some(&admin), true).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("ci_in_progress")),
        "{e}"
    );
    assert_eq!(
        c.n("SELECT count(*) FROM dbt.ci_runs WHERE project_id = $1")
            .await,
        1
    );
    assert_eq!(
        c.n("SELECT count(*) FROM dbt.ci_checks k JOIN dbt.ci_runs r ON r.id = k.run_id WHERE r.project_id = $1").await,
        6
    );
    // Listed with its checks; an unknown change request is 404.
    let (s, l) = c.fx.send("GET", &c.runs(1), Some(&admin), false).await;
    assert_eq!(
        (s, l["items"].as_array().map(Vec::len)),
        (StatusCode::OK, Some(1)),
        "{l}"
    );
    let (s, _) = c.fx.send("GET", &c.runs(99), Some(&admin), false).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cancel_ends_a_queued_run_and_frees_the_head_and_the_log_is_read_only_text() {
    let c = setup().await;
    let admin = c.fx.member("ws_admin").await;
    c.open(&admin, "feat-cancel").await;
    c.configure(&admin).await;
    let (_, r) = c.fx.send("POST", &c.runs(1), Some(&admin), true).await;
    let id = r["id"].as_str().unwrap().to_string();
    let (s, r) =
        c.fx.send(
            "POST",
            &format!("{}/{id}/cancel", c.runs(1)),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(
        (s, r["status"].as_str()),
        (StatusCode::OK, Some("cancelled")),
        "{r}"
    );
    // A new run may now be queued on the same head.
    let (s, _) = c.fx.send("POST", &c.runs(1), Some(&admin), true).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    // No log yet; an unknown check is 404 as well.
    let (s, _) =
        c.fx.send(
            "GET",
            &format!("{}/{id}/checks/parse/log", c.runs(1)),
            Some(&admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE dbt.ci_checks SET log = 'hello' WHERE run_id = $1 AND name = 'parse'")
        .bind(Uuid::parse_str(&id).unwrap())
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, l) =
        c.fx.get_text(&format!("{}/{id}/checks/parse/log", c.runs(1)), &admin)
            .await;
    assert_eq!(s, StatusCode::OK);
    assert!(l.contains("hello"));
    let (s, _) =
        c.fx.send(
            "GET",
            &format!("{}/{id}/checks/bogus/log", c.runs(1)),
            Some(&admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
