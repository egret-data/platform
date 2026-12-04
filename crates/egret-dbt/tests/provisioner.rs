//! The real personal-schema provisioner against a real database: an explicit grant, compiled
//! into the engine's Ranger profile, confirmed only once a plugin reports holding the version.

mod common;
use common::Fixture;
use egret_auth::users::UserRepo;
use egret_dbt::{PersonalSchemaProvisioner, ProvisionRequest, RangerProvisioner};
use egret_policy::{DownloadKind, PolicyStore};
use std::time::Duration;
use uuid::Uuid;

struct World {
    fx: Fixture,
    policy: PolicyStore,
    service: i64,
    engine: Uuid,
    database: Uuid,
    catalog: String,
    user: Uuid,
}

async fn world(mechanism: &str, attach: bool) -> World {
    let fx = Fixture::new().await;
    let db = &fx.db;
    let policy = PolicyStore::new(db.clone());
    egret_policy::seed_trino(&policy).await.unwrap();
    egret_policy::seed_tag(&policy).await.unwrap();
    let tag = Uuid::new_v4().simple().to_string();
    let tag_svc = format!("prov_tag_{tag}");
    policy
        .create_service(&tag_svc, "tag", &serde_json::json!({}))
        .await
        .unwrap();
    let profile = policy
        .create_service(
            &format!("prov_trino_{tag}"),
            "trino",
            &serde_json::json!({ "tagService": tag_svc }),
        )
        .await
        .unwrap();
    if mechanism != "ranger" {
        sqlx::query("UPDATE policy.authz_services SET mechanism = $2 WHERE id = $1")
            .bind(profile.id)
            .bind(mechanism)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1,'trino','egret', '{\"trinoConfig\": {\"delegationMode\": \"jwt\"}}'::jsonb,$2) \
         RETURNING id",
    )
    .bind(format!("prov-eng-{tag}"))
    .bind(profile.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let catalog = format!("prov_{}", &tag[..10]);
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1,'us-east-1','b','AKIATEST') RETURNING id",
    )
    .bind(format!("prov-sc-{tag}"))
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let wh: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1,$2,$3) RETURNING id",
    )
    .bind(format!("prov_wh_{tag}"))
    .bind(fx.ws.0)
    .bind(sc)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1,'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type','egret','warehouse_id',$2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(&catalog)
    .bind(wh)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    if attach {
        sqlx::query(
            "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) VALUES ($1,$2)",
        )
        .bind(engine)
        .bind(cat)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    let database: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id, engine_id) \
         VALUES ($1,'trino','127.0.0.1',1,$2,$3) RETURNING id",
    )
    .bind(format!("prov-db-{tag}"))
    .bind(fx.ws.0)
    .bind(engine)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let user = UserRepo::new(db.clone())
        .insert_local(&format!("dev-{tag}@egret.test"), "Dev", "x")
        .await
        .unwrap()
        .0;
    World {
        service: profile.id,
        policy,
        engine,
        database,
        catalog,
        user,
        fx,
    }
}

fn req(w: &World, schema: &str) -> ProvisionRequest {
    ProvisionRequest {
        workspace_id: w.fx.ws.0,
        user_id: w.user,
        engine_database_id: w.database,
        catalog: w.catalog.clone(),
        schema: schema.into(),
    }
}

fn prov(w: &World, wait_ms: u64) -> RangerProvisioner {
    RangerProvisioner::new(w.fx.db.clone(), None, Duration::from_millis(wait_ms))
        .with_poll(Duration::from_millis(50))
}

async fn grants(w: &World, schema: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM perm.grants g JOIN registry.catalogs c ON c.id = g.catalog_id \
          WHERE c.name = $1 AND g.schema_name = $2 \
            AND g.actions @> ARRAY['read','write','create','manage']::text[]",
    )
    .bind(&w.catalog)
    .bind(schema)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

/// A plugin that keeps reporting the profile's current policy version.
fn plugin(w: &World) -> tokio::task::JoinHandle<()> {
    let (pool, policy, service) = (w.fx.db.pool.clone(), w.policy.clone(), w.service);
    tokio::spawn(async move {
        loop {
            let v: i64 =
                sqlx::query_scalar("SELECT policy_version FROM policy.authz_services WHERE id=$1")
                    .bind(service)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            policy
                .record_plugin_download(
                    service,
                    "trino-1",
                    DownloadKind::Policies,
                    Some(v),
                    Some(v),
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
}

#[tokio::test]
async fn grants_compiles_and_confirms_once_the_plugin_holds_the_version() {
    let w = world("ranger", true).await;
    let before = policy_count(&w).await;
    let p = plugin(&w);
    prov(&w, 5000)
        .provision(&req(&w, "dbt_alice"))
        .await
        .unwrap();
    assert_eq!(grants(&w, "dbt_alice").await, 1);
    assert!(
        policy_count(&w).await > before,
        "a Ranger policy was compiled"
    );
    // Again: nothing new is written.
    prov(&w, 5000)
        .provision(&req(&w, "dbt_alice"))
        .await
        .unwrap();
    assert_eq!(grants(&w, "dbt_alice").await, 1);
    p.abort();
}

async fn policy_count(w: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM policy.authz_policies WHERE service_id = $1")
        .bind(w.service)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn fails_clearly_when_no_plugin_loads_the_policy() {
    let w = world("ranger", true).await;
    let e = prov(&w, 300)
        .provision(&req(&w, "dbt_bob"))
        .await
        .unwrap_err();
    assert!(e.contains("not loaded it yet"), "{e}");
    // The grant stays: a retry only has to wait for the plugin.
    assert_eq!(grants(&w, "dbt_bob").await, 1);
}

#[tokio::test]
async fn refuses_an_engine_that_does_not_enforce_with_ranger() {
    let w = world("opa", true).await;
    let e = prov(&w, 300)
        .provision(&req(&w, "dbt_c"))
        .await
        .unwrap_err();
    assert!(e.contains("Ranger"), "{e}");
    assert_eq!(grants(&w, "dbt_c").await, 0);
}

#[tokio::test]
async fn refuses_a_catalog_the_engine_does_not_serve() {
    let w = world("ranger", false).await;
    let e = prov(&w, 300)
        .provision(&req(&w, "dbt_d"))
        .await
        .unwrap_err();
    assert!(e.contains("not attached"), "{e}");
    assert_eq!(grants(&w, "dbt_d").await, 0);
}

#[tokio::test]
async fn refuses_another_workspaces_engine() {
    let w = world("ranger", true).await;
    let mut r = req(&w, "dbt_e");
    r.workspace_id = Uuid::new_v4();
    let e = prov(&w, 300).provision(&r).await.unwrap_err();
    assert!(e.contains("another workspace"), "{e}");
    assert_eq!(grants(&w, "dbt_e").await, 0);
    let _ = w.engine;
}
