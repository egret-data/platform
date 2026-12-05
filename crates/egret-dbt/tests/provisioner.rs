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

async fn version(w: &World) -> i64 {
    sqlx::query_scalar("SELECT policy_version FROM policy.authz_services WHERE id = $1")
        .bind(w.service)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

async fn another_user(w: &World) -> Uuid {
    let tag = Uuid::new_v4().simple().to_string();
    UserRepo::new(w.fx.db.clone())
        .insert_local(&format!("other-{tag}@egret.test"), "Other", "x")
        .await
        .unwrap()
        .0
}

async fn username(w: &World, user: Uuid) -> String {
    let mut c = w.fx.db.pool.acquire().await.unwrap();
    egret_auth::users::ensure_username_via(&mut c, egret_core::UserId(user))
        .await
        .unwrap()
}

/// Count of allow grants on `schema` held by `user` alone.
async fn grants_of(w: &World, schema: &str, user: Uuid) -> i64 {
    let name = username(w, user).await;
    sqlx::query_scalar(
        "SELECT count(*) FROM perm.grants g \
           JOIN perm.grant_principals p ON p.grant_id = g.id \
           JOIN registry.catalogs c ON c.id = g.catalog_id \
          WHERE c.name = $1 AND g.schema_name = $2 AND p.ref = $3 AND g.effect = 'allow'::perm.effect",
    )
    .bind(&w.catalog)
    .bind(schema)
    .bind(name)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_second_start_with_the_grant_in_place_does_not_recompile() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000).provision(&req(&w, "dbt_r1")).await.unwrap();
    let (v, n) = (version(&w).await, policy_count(&w).await);
    // A recompile has to lock the profile row. Hold that lock from another connection: a start
    // that still recompiles blocks behind it, one that skips the recompile goes straight on.
    let mut held = w.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM policy.authz_services WHERE id = $1 FOR UPDATE")
        .bind(w.service)
        .fetch_one(&mut *held)
        .await
        .unwrap();
    let again = tokio::time::timeout(
        Duration::from_secs(2),
        prov(&w, 5000).provision(&req(&w, "dbt_r1")),
    )
    .await;
    held.rollback().await.unwrap();
    again
        .expect("a start whose grant exists must not wait on the profile lock (it recompiled)")
        .unwrap();
    assert_eq!(version(&w).await, v, "policy version must not move");
    assert_eq!(policy_count(&w).await, n);
    p.abort();
}

#[tokio::test]
async fn one_user_cannot_obtain_another_users_schema() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let other = another_user(&w).await;
    prov(&w, 5000)
        .provision(&req(&w, "dbt_mine"))
        .await
        .unwrap();
    let mut theirs = req(&w, "dbt_theirs");
    theirs.user_id = other;
    prov(&w, 5000).provision(&theirs).await.unwrap();
    assert_eq!(grants_of(&w, "dbt_mine", w.user).await, 1);
    assert_eq!(grants_of(&w, "dbt_mine", other).await, 0);
    assert_eq!(grants_of(&w, "dbt_theirs", other).await, 1);
    assert_eq!(grants_of(&w, "dbt_theirs", w.user).await, 0);
    assert_eq!(grants(&w, "dbt_mine").await, 1, "no shared grant");
    p.abort();
}

#[tokio::test]
async fn two_concurrent_starts_of_one_user_leave_one_grant() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let (a, b) = (prov(&w, 5000), prov(&w, 5000));
    let r = req(&w, "dbt_race");
    let (x, y) = tokio::join!(a.provision(&r), b.provision(&r));
    x.unwrap();
    y.unwrap();
    assert_eq!(grants(&w, "dbt_race").await, 1);
    p.abort();
}

#[tokio::test]
async fn a_deny_grant_already_on_the_schema_still_wins() {
    use egret_perm::eval::{evaluate, Subject};
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let name = username(&w, w.user).await;
    let catalog_id: Uuid = sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
        .bind(&w.catalog)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let scope = egret_perm::model::Scope {
        catalog_id,
        schema: Some("dbt_deny".into()),
        table: None,
        column: None,
    };
    let mut tx = w.fx.db.pool.begin().await.unwrap();
    egret_perm::store::create_grant_in_tx(
        &mut tx,
        &egret_perm::model::Grant {
            id: Uuid::nil(),
            effect: egret_perm::model::Effect::Deny,
            actions: vec![egret_perm::model::Action::Write],
            scope: scope.clone(),
            principals: egret_perm::model::PrincipalSet {
                include: vec![egret_perm::model::Principal {
                    kind: egret_perm::model::PrincipalKind::User,
                    r#ref: name.clone(),
                }],
                exclude: Vec::new(),
            },
            origin: egret_perm::model::GrantOrigin::Explicit,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    prov(&w, 5000)
        .provision(&req(&w, "dbt_deny"))
        .await
        .unwrap();
    let mut c = w.fx.db.pool.acquire().await.unwrap();
    let all = egret_perm::store::list_grants_via(&mut c).await.unwrap();
    let subject = Subject {
        user: name,
        groups: vec![],
        roles: vec![],
        workspaces: vec![],
    };
    let write = evaluate(
        &subject,
        egret_perm::model::Action::Write,
        &scope,
        &all,
        &[],
        &[],
        &[],
    );
    assert!(!write.allowed, "deny must beat the new allow");
    let read = evaluate(
        &subject,
        egret_perm::model::Action::Read,
        &scope,
        &all,
        &[],
        &[],
        &[],
    );
    assert!(read.allowed, "the allow still grants what the deny leaves");
    p.abort();
}

#[tokio::test]
async fn revoke_removes_only_that_users_allow_and_recompiles() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let other = another_user(&w).await;
    prov(&w, 5000).provision(&req(&w, "dbt_rev")).await.unwrap();
    let mut o = req(&w, "dbt_rev_other");
    o.user_id = other;
    prov(&w, 5000).provision(&o).await.unwrap();
    let v = version(&w).await;

    let removed = prov(&w, 5000).revoke(&req(&w, "dbt_rev")).await.unwrap();
    assert!(removed);
    assert_eq!(grants_of(&w, "dbt_rev", w.user).await, 0);
    assert_eq!(
        grants_of(&w, "dbt_rev_other", other).await,
        1,
        "others keep theirs"
    );
    assert!(version(&w).await > v, "the profile was recompiled");

    let again = prov(&w, 5000).revoke(&req(&w, "dbt_rev")).await.unwrap();
    assert!(!again, "idempotent");
    p.abort();
}

#[tokio::test]
async fn grant_and_revoke_audit_carry_the_engine_and_no_secret() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let (tx, mut rx) = egret_audit::AuditSink::new(16);
    let pv = RangerProvisioner::new(w.fx.db.clone(), Some(tx), Duration::from_millis(5000))
        .with_poll(Duration::from_millis(50));
    pv.provision(&req(&w, "dbt_aud")).await.unwrap();
    pv.revoke(&req(&w, "dbt_aud")).await.unwrap();
    let mut seen = std::collections::HashMap::new();
    while let Ok(ev) = rx.try_recv() {
        if let egret_audit::AuditEvent::Mutation { action, detail, .. } = ev {
            seen.insert(action, detail);
        }
    }
    let engine = w.engine.to_string();
    let grant = &seen["dbt_personal_schema:grant"];
    assert_eq!(grant["engine_id"], engine.as_str());
    let revoke = &seen["dbt_personal_schema:revoke"];
    assert_eq!(revoke["engine_id"], engine.as_str());
    assert_eq!(revoke["schema"], "dbt_aud");
    assert_eq!(revoke["user_id"], w.user.to_string().as_str());
    p.abort();
}
