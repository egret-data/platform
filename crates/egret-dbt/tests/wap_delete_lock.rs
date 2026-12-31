//! `delete_environment` takes its row locks in the same order as `record_adoption`.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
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
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config) VALUES ('analytics', 'iceberg', '{}'::jsonb) \
         ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    )
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
         SELECT d.engine_id, $2 FROM dbt.projects p JOIN query.databases d \
           ON d.id = p.engine_database_id WHERE p.id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(project)
    .bind(cat)
    .execute(&fx.db.pool)
    .await
    .unwrap();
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

    async fn wap(&self, env: &str, enabled: bool) -> (StatusCode, Value) {
        self.call(
            "PUT",
            &format!("/environments/{env}/wap"),
            &self.admin,
            json!({"enabled": enabled}),
        )
        .await
    }
}

#[tokio::test]
async fn switching_safe_publish_off_and_on_takes_the_deployment_lock_before_the_environment() {
    for to in [true, false] {
        let c = setup().await;
        let env = c.env("staging").await;
        let env_id: Uuid = env.parse().unwrap();
        let rel = c.release('a').await;
        if !to {
            let (s, _) = c.wap(&env, true).await;
            assert_eq!(s, StatusCode::OK);
        }
        let (code, d) = c
            .call(
                "POST",
                &format!("/environments/{env}/deployments"),
                &c.admin,
                json!({"release_id": rel, "kind": "promote", "confirm_adopt": true}),
            )
            .await;
        assert_eq!(code, StatusCode::CREATED, "{d}");
        let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
        let mut tx = c.fx.db.pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM dbt.deployments WHERE id = $1 FOR UPDATE")
            .bind(dep)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let switching = c.wap(&env, to);
        let coordinator = async {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
                     AND wait_event_type = 'Lock' \
                     AND query ILIKE '%SELECT id FROM dbt.deployments WHERE environment_id%'",
                )
                .fetch_one(&c.fx.db.pool)
                .await
                .unwrap();
                if waiting > 0 {
                    break;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "set_wap(enabled={to}) never waited on the deployment lock"
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            sqlx::query("SET LOCAL lock_timeout = '500ms'")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("UPDATE dbt.environments SET updated_at = now() WHERE id = $1")
                .bind(env_id)
                .execute(&mut *tx)
                .await
                .expect("the environment was locked before the deployment");
            tx.commit().await.unwrap();
        };
        let ((status, body), ()) = tokio::join!(switching, coordinator);
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["wap"]["enabled"], json!(to), "{body}");
    }
}

#[tokio::test]
async fn delete_environment_takes_the_deployment_lock_before_the_environment() {
    let c = setup().await;
    let env = c.env("staging").await;
    let env_id: Uuid = env.parse().unwrap();
    let rel = c.release('a').await;
    let (s, _) = c.wap(&env, true).await;
    assert_eq!(s, StatusCode::OK);
    let (code, d) = c
        .call(
            "POST",
            &format!("/environments/{env}/deployments"),
            &c.admin,
            json!({"release_id": rel, "kind": "promote", "confirm_adopt": true}),
        )
        .await;
    assert_eq!(code, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM dbt.deployments WHERE id = $1 FOR UPDATE")
        .bind(dep)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let path = format!("/environments/{env}");
    let deletion = c.call("DELETE", &path, &c.admin, json!({}));
    let coordinator = async {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
                 AND wait_event_type = 'Lock' \
                 AND query ILIKE '%SELECT id FROM dbt.deployments WHERE environment_id%'",
            )
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "delete_environment never waited on the deployment lock"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        sqlx::query("SET LOCAL lock_timeout = '500ms'")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE dbt.environments SET updated_at = now() WHERE id = $1")
            .bind(env_id)
            .execute(&mut *tx)
            .await
            .expect("the environment was locked before the deployment");
        tx.commit().await.unwrap();
    };
    let ((status, body), ()) = tokio::join!(deletion, coordinator);
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let gone: bool =
        sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM dbt.environments WHERE id = $1)")
            .bind(env_id)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert!(gone);
}
