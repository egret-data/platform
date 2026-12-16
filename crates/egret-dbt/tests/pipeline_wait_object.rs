//! `wait.object` at the edges of egret-dbt: who may read storage (`may_read_storage`) and
//! what validate says about a location. The probe itself is tested in egret-bin.
//!
//! DB-gated: FAILS without DATABASE_URL.

mod common;
use async_trait::async_trait;
use axum::http::StatusCode;
use common::{engine, Fixture};
use egret_dbt::pipeline_wait::{ObjectProbe, ProbeAnswer, ProbeError, ProbeRequest};
use egret_dbt::step_exec::{PdpStepAccess, StepAccess, StepCtx};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// Knows one location, `known`, and refuses keys by their start.
struct Probe;
#[async_trait]
impl ObjectProbe for Probe {
    async fn check(&self, r: &ProbeRequest<'_>) -> Result<(), ProbeError> {
        if r.location != "known" {
            Err(ProbeError::LocationUnknown)
        } else if r.key.starts_with("apps/") {
            Err(ProbeError::NotPermitted)
        } else if r.key.contains("..") {
            Err(ProbeError::KeyInvalid)
        } else {
            Ok(())
        }
    }
    async fn exists(&self, _: &ProbeRequest<'_>) -> Result<ProbeAnswer, ProbeError> {
        panic!("validate never probes")
    }
}

/// A workspace service account `name` in `ws`; returns its user id.
async fn account(fx: &Fixture, ws: Uuid, name: &str) -> Uuid {
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, 'sa') RETURNING id",
    )
    .bind(format!("sa-{}@egret.test", Uuid::new_v4().simple()))
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO service_accounts (user_id, scope, workspace_id, name) \
         VALUES ($1, 'workspace', $2, $3)",
    )
    .bind(id)
    .bind(ws)
    .bind(name)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    id
}

async fn grant_platform_role(fx: &Fixture, user: Uuid, role: &str) {
    let n = sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles WHERE scope = 'platform' AND name = $2",
    )
    .bind(user)
    .bind(role)
    .execute(&fx.db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(n, 1, "the role {role} exists");
}

fn ctx(ws: Uuid, principal: &str) -> StepCtx {
    StepCtx {
        workspace: ws,
        environment: Uuid::nil(),
        release: None,
        run: Uuid::nil(),
        step_id: "w".into(),
        attempt: 1,
        principal: principal.into(),
        params: json!({}),
        timeout: std::time::Duration::from_secs(1),
    }
}

fn access(fx: &Fixture) -> PdpStepAccess {
    PdpStepAccess {
        pdp: fx.state.pdp.clone(),
        db: fx.db.clone(),
    }
}

#[tokio::test]
async fn the_run_as_account_may_read_storage_only_when_it_holds_storage_read_in_this_workspace() {
    let fx = Fixture::new().await;
    let ws = fx.ws.0;
    let a = access(&fx);
    let name = format!("svc:a-{}", Uuid::new_v4().simple());
    // No such account.
    assert!(!a.may_read_storage(&ctx(ws, &name)).await, "no account");
    let sa = account(&fx, ws, &name).await;
    assert!(
        !a.may_read_storage(&ctx(ws, &name)).await,
        "an account without storage:read"
    );
    // A workspace role does not carry it: storage:read is a platform permission.
    egret_workspace::members::MemberRepo::new(fx.db.clone())
        .add(fx.ws, "user", sa, "ws_admin", fx.owner)
        .await
        .unwrap();
    assert!(
        !a.may_read_storage(&ctx(ws, &name)).await,
        "ws_admin does not hold storage:read"
    );
    // The platform role that does, bound to the account, is read on the workspace.
    grant_platform_role(&fx, sa, "data_steward").await;
    assert!(a.may_read_storage(&ctx(ws, &name)).await, "data_steward");
    // The same name in ANOTHER workspace is not this account.
    let other = Fixture::new().await;
    assert!(
        !access(&other)
            .may_read_storage(&ctx(other.ws.0, &name))
            .await,
        "another workspace has no such account"
    );
    assert!(
        !a.may_read_storage(&ctx(Uuid::new_v4(), &name)).await,
        "a workspace the account does not belong to"
    );
}

async fn validate(fx: &Fixture, who: &common::User, project: Uuid, key: &str, loc: &str) -> Value {
    let yaml = format!(
        "name: nightly\nsteps:\n  - id: w\n    type: wait.object\n    params:\n      \
         location: {loc}\n      key: \"{key}\"\n      interval_s: 30\n      timeout_s: 600\n"
    );
    let (s, v) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/pipelines/validate"),
            Some(who),
            true,
            &json!({"yaml": yaml}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

#[tokio::test]
async fn validate_names_an_unknown_location_a_system_prefix_a_bad_key_and_a_missing_permission() {
    let fx = Fixture::new().await.with_objects(Arc::new(Probe));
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
    let issue = |v: &Value| {
        let e = &v["errors"][0];
        (
            e["code"].as_str().unwrap_or("").to_string(),
            e["path"].as_str().unwrap_or("").to_string(),
        )
    };

    let v = validate(&fx, &admin, project, "in/x", "nope").await;
    assert_eq!(
        issue(&v),
        ("location_unknown".into(), "steps[0].params.location".into()),
        "{v}"
    );
    let v = validate(&fx, &admin, project, "apps/x", "known").await;
    assert_eq!(
        issue(&v),
        (
            "location_not_permitted".into(),
            "steps[0].params.key".into()
        ),
        "{v}"
    );
    // The key rules answer at validate before the probe is asked (Task 1's pure check).
    let v = validate(&fx, &admin, project, "a/../x", "known").await;
    assert_eq!(issue(&v).0, "key_invalid", "{v}");
    // A person who may not read storage: ws_admin does not hold storage:read.
    let v = validate(&fx, &admin, project, "in/ready/_SUCCESS", "known").await;
    assert_eq!(
        issue(&v),
        (
            "location_not_permitted".into(),
            "steps[0].params.location".into()
        ),
        "{v}"
    );
    // The same person with the platform role is accepted.
    grant_platform_role(&fx, admin.id, "data_steward").await;
    let v = validate(&fx, &admin, project, "in/ready/_SUCCESS", "known").await;
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| !e["code"].as_str().unwrap().starts_with("location_")),
        "{v}"
    );
}
