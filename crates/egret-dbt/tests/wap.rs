//! P4.2 write-audit-publish (WAP) switch and the adoption confirmation: who may turn it on, what
//! the environment reports, and the 409 `wap_adoption_required` on the first deployment.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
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
    async fn call(&self, m: &str, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                m,
                &format!("/projects/{}{rest}", self.project),
                Some(who),
                true,
                &body.to_string(),
            )
            .await
    }

    async fn env(&self, name: &str) -> String {
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                &self.admin,
                json!({"name": name, "deployment_type": "staging",
                       "target_catalog": "analytics", "target_schema": name}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().to_string()
    }

    async fn release(&self, c: char) -> String {
        let (s, r) = self
            .call(
                "POST",
                "/releases",
                &self.admin,
                json!({"sha": c.to_string().repeat(40)}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        r["id"].as_str().unwrap().to_string()
    }

    async fn wap(&self, env: &str, who: &User, enabled: bool) -> (StatusCode, Value) {
        self.call(
            "PUT",
            &format!("/environments/{env}/wap"),
            who,
            json!({"enabled": enabled}),
        )
        .await
    }

    async fn deploy(&self, env: &str, rel: &str, extra: Value) -> (StatusCode, Value) {
        let mut body = json!({"release_id": rel, "kind": "promote"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        self.call(
            "POST",
            &format!("/environments/{env}/deployments"),
            &self.admin,
            body,
        )
        .await
    }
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

#[tokio::test]
async fn wap_is_off_until_a_policy_manager_turns_it_on_and_it_is_audited() {
    let c = setup().await;
    let env = c.env("staging").await;
    let (_, e) = c
        .call("GET", &format!("/environments/{env}"), &c.admin, json!({}))
        .await;
    assert_eq!(e["wap"], json!({"enabled": false, "adopted": false}));

    let viewer = c.fx.member("ws_viewer").await;
    let (s, _) = c.wap(&env, &viewer, true).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    actions(&c.fx).await;

    let (s, e) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(e["wap"], json!({"enabled": true, "adopted": false}));
    assert_eq!(actions(&c.fx).await, ["dbt_environment:wap"]);

    // Idempotent: the same value again changes nothing and writes no audit row.
    let (s, e) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert!(actions(&c.fx).await.is_empty());

    let (s, _) = c.wap(&Uuid::new_v4().to_string(), &c.admin, true).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_first_wap_deployment_needs_confirm_adopt() {
    let c = setup().await;
    let env = c.env("staging").await;
    let rel = c.release('a').await;

    // WAP off: no confirmation is asked for.
    let (s, d) = c.deploy(&env, &rel, json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");

    let env = c.env("qa").await;
    let (s, _) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK);
    for extra in [json!({}), json!({"confirm_adopt": false})] {
        let (s, b) = c.deploy(&env, &rel, extra).await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        assert_eq!(b["code"], "wap_adoption_required");
    }
    // Nothing was written by the refusals.
    let (_, page) = c
        .call(
            "GET",
            &format!("/deployments?environment={env}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 0, "{page}");
    let (s, d) = c.deploy(&env, &rel, json!({"confirm_adopt": true})).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
}

#[tokio::test]
async fn recording_an_adoption_marks_the_environment_and_keeps_one_ref_row() {
    let c = setup().await;
    let env = c.env("staging").await;
    let rel = c.release('a').await;
    let (env_id, rel_id): (Uuid, Uuid) = (env.parse().unwrap(), rel.parse().unwrap());
    let pool = c.fx.db.pool.clone();
    let a = egret_dbt::WapAdopted {
        schema: "staging__r1".into(),
        renamed: vec!["orders".into()],
        resumed: vec![],
        views: 1,
    };
    egret_dbt::record_adoption(&pool, env_id, rel_id, &a)
        .await
        .unwrap();
    egret_dbt::record_adoption(
        &pool,
        env_id,
        rel_id,
        &egret_dbt::WapAdopted { views: 3, ..a },
    )
    .await
    .unwrap();
    let (n, views): (i64, i32) = sqlx::query_as(
        "SELECT count(*), max(published_view_count) FROM dbt.release_schema_refs WHERE environment_id = $1",
    )
    .bind(env_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((n, views), (1, 3));
    let (_, e) = c
        .call("GET", &format!("/environments/{env}"), &c.admin, json!({}))
        .await;
    assert_eq!(e["wap"], json!({"enabled": false, "adopted": true}));
    // Adopted: turning WAP on no longer asks for the confirmation on a deployment.
    c.wap(&env, &c.admin, true).await;
    let (s, d) = c.deploy(&env, &rel, json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
}
