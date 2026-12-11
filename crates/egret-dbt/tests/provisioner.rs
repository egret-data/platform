//! The real personal-schema provisioner against a real database: an explicit grant, compiled
//! into the engine's Ranger profile, confirmed only once a plugin reports holding the version.

mod common;
use common::Fixture;
use egret_auth::users::UserRepo;
use egret_dbt::{
    CiSchemaGuard, CiSchemaRequest, PersonalSchemaProvisioner, ProvisionRequest, RangerCiGuard,
    RangerProvisioner,
};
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

/// An explicit allow written by someone else, on the same schema, for `users`.
async fn foreign_allow(
    w: &World,
    schema: &str,
    users: &[Uuid],
    actions: Vec<egret_perm::model::Action>,
) -> Uuid {
    use egret_perm::model::*;
    let catalog_id: Uuid = sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
        .bind(&w.catalog)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let mut include = Vec::new();
    for u in users {
        include.push(Principal {
            kind: PrincipalKind::User,
            r#ref: username(w, *u).await,
        });
    }
    let mut tx = w.fx.db.pool.begin().await.unwrap();
    let id = egret_perm::store::create_grant_in_tx(
        &mut tx,
        &Grant {
            id: Uuid::nil(),
            effect: Effect::Allow,
            actions,
            scope: Scope {
                catalog_id,
                schema: Some(schema.into()),
                table: None,
                column: None,
            },
            principals: PrincipalSet {
                include,
                exclude: Vec::new(),
            },
            origin: GrantOrigin::Explicit,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn grant_exists(w: &World, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM perm.grants WHERE id = $1)")
        .bind(id)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn revoke_never_removes_a_grant_shared_with_another_user() {
    use egret_perm::model::Action::*;
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let b = another_user(&w).await;
    let shared = foreign_allow(
        &w,
        "dbt_sh",
        &[w.user, b],
        vec![Read, Write, Create, Manage],
    )
    .await;
    // Our start must not adopt the shared grant as its own: it makes one for this user alone.
    prov(&w, 5000).provision(&req(&w, "dbt_sh")).await.unwrap();
    assert_eq!(grants(&w, "dbt_sh").await, 2);
    assert!(prov(&w, 5000).revoke(&req(&w, "dbt_sh")).await.unwrap());
    assert!(grant_exists(&w, shared).await, "B keeps the shared grant");
    assert_eq!(grants(&w, "dbt_sh").await, 1);
    // With only the shared grant left, revoke has nothing of dbt's to remove.
    assert!(!prov(&w, 5000).revoke(&req(&w, "dbt_sh")).await.unwrap());
    assert!(grant_exists(&w, shared).await);
    p.abort();
}

#[tokio::test]
async fn revoke_never_removes_a_hand_written_grant_with_more_actions() {
    use egret_perm::model::Action::*;
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let hand = foreign_allow(
        &w,
        "dbt_hw",
        &[w.user],
        vec![Browse, Read, Write, Create, Manage],
    )
    .await;
    prov(&w, 5000).provision(&req(&w, "dbt_hw")).await.unwrap();
    assert!(prov(&w, 5000).revoke(&req(&w, "dbt_hw")).await.unwrap());
    assert!(grant_exists(&w, hand).await, "the operator's grant stays");
    assert!(!prov(&w, 5000).revoke(&req(&w, "dbt_hw")).await.unwrap());
    assert!(grant_exists(&w, hand).await);
    p.abort();
}

/// Waits until some other backend of this database is blocked on a lock, then says whether that
/// backend already holds a row-level lock on `perm.grants`.
async fn blocked_backend_holds_perm_grants(w: &World) -> bool {
    for _ in 0..200 {
        let r: Option<bool> = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks h \
                             WHERE h.pid = b.pid AND h.granted \
                               AND h.mode = 'RowExclusiveLock' \
                               AND h.relation = 'perm.grants'::regclass) \
               FROM pg_locks b JOIN pg_stat_activity a ON a.pid = b.pid \
              WHERE NOT b.granted AND a.datname = current_database() \
                AND b.pid <> pg_backend_pid() AND a.query ILIKE '%authz_services%' \
              LIMIT 1",
        )
        .fetch_optional(&w.fx.db.pool)
        .await
        .unwrap();
        if let Some(held) = r {
            return held;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no backend ever blocked on the profile lock");
}

/// `lock_services_in_tx` order: the profile lock comes BEFORE any `perm.*` row. A transaction
/// holding the profile lock makes `provision` wait; while it waits it must not yet hold the
/// `perm.grants` insert (the opposite order is the deadlock of issue #1107).
#[tokio::test]
async fn provision_takes_the_profile_lock_before_it_writes_the_grant() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let mut holder = w.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM policy.authz_services WHERE id = $1 FOR UPDATE")
        .bind(w.service)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let (prv, rq) = (prov(&w, 5000), req(&w, "dbt_order"));
    let task = tokio::spawn(async move { prv.provision(&rq).await });
    let held = blocked_backend_holds_perm_grants(&w).await;
    holder.commit().await.unwrap();
    task.await.unwrap().unwrap();
    p.abort();
    assert!(
        !held,
        "provision wrote perm.grants before it took the profile lock"
    );
    assert_eq!(grants(&w, "dbt_order").await, 1);
}

/// Same order, `withdraw` (what `revoke` runs): the delete of the grant comes after the profile
/// lock. Without the lock call in `withdraw` the delete is done while the lock is still waited for.
#[tokio::test]
async fn revoke_takes_the_profile_lock_before_it_deletes_the_grant() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000)
        .provision(&req(&w, "dbt_rv_order"))
        .await
        .unwrap();
    let mut holder = w.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM policy.authz_services WHERE id = $1 FOR UPDATE")
        .bind(w.service)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let (prv, rq) = (prov(&w, 5000), req(&w, "dbt_rv_order"));
    let task = tokio::spawn(async move { prv.revoke(&rq).await });
    let held = blocked_backend_holds_perm_grants(&w).await;
    holder.commit().await.unwrap();
    assert!(task.await.unwrap().unwrap(), "the grant was taken back");
    p.abort();
    assert!(
        !held,
        "revoke deleted from perm.grants before it took the profile lock"
    );
    assert_eq!(grants(&w, "dbt_rv_order").await, 0);
}

/// Same order for the removed-user path (the other flaky test of #1107).
#[tokio::test]
async fn removed_user_revoke_takes_the_profile_lock_before_it_deletes_the_grant() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000)
        .provision(&req(&w, "dbt_ru_order"))
        .await
        .unwrap();
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let mut holder = w.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM policy.authz_services WHERE id = $1 FOR UPDATE")
        .bind(w.service)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let (prv, user, catalog) = (prov(&w, 5000), w.user, w.catalog.clone());
    let task = tokio::spawn(async move {
        prv.revoke_for_removed_user(user, &catalog, "dbt_ru_order")
            .await
    });
    let held = blocked_backend_holds_perm_grants(&w).await;
    holder.commit().await.unwrap();
    assert_eq!(task.await.unwrap().unwrap(), Some(1));
    p.abort();
    assert!(
        !held,
        "the removed-user revoke deleted from perm.grants before it took the profile lock"
    );
    assert_eq!(grants(&w, "dbt_ru_order").await, 0);
}

#[tokio::test]
async fn revoke_skips_a_user_who_has_a_live_session_on_the_same_engine_and_catalog() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000)
        .provision(&req(&w, "dbt_live"))
        .await
        .unwrap();
    // A session of ANOTHER workspace's project on a database that points at the same engine.
    let ws2 = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
        .bind(ws2)
        .bind(format!("w{}", ws2.simple()))
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let db2: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id, engine_id) \
         VALUES ($1,'trino','127.0.0.1',1,$2,$3) RETURNING id",
    )
    .bind(format!("db2-{}", ws2.simple()))
    .bind(ws2)
    .bind(w.engine)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let project: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         VALUES ($1,'p2','https://example.com/r.git',$2,$3) RETURNING id",
    )
    .bind(ws2)
    .bind(db2)
    .bind(&w.catalog)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO dbt.sessions (project_id, user_id, state) VALUES ($1,$2,'ready')")
        .bind(project)
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    assert!(
        !prov(&w, 5000).revoke(&req(&w, "dbt_live")).await.unwrap(),
        "the grant is in use under the same engine and catalog, whatever the workspace"
    );
    assert_eq!(grants_of(&w, "dbt_live", w.user).await, 1);
    sqlx::query("UPDATE dbt.sessions SET state = 'stopped' WHERE project_id = $1")
        .bind(project)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    assert!(prov(&w, 5000).revoke(&req(&w, "dbt_live")).await.unwrap());
    p.abort();
}

#[tokio::test]
async fn removed_user_revoke_takes_back_a_deactivated_users_grant_and_recompiles() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000).provision(&req(&w, "dbt_off")).await.unwrap();
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let v = version(&w).await;
    let n = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_off")
        .await
        .unwrap();
    assert_eq!(n, Some(1));
    assert_eq!(grants(&w, "dbt_off").await, 0);
    assert!(version(&w).await > v, "the profile was recompiled");
    let again = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_off")
        .await
        .unwrap();
    assert_eq!(again, Some(0), "idempotent");
    p.abort();
}

#[tokio::test]
async fn removed_user_revoke_works_after_the_user_row_is_gone() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000)
        .provision(&req(&w, "dbt_gone"))
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let n = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_gone")
        .await
        .unwrap();
    assert_eq!(
        n,
        Some(1),
        "no username left to match, the schema is enough"
    );
    assert_eq!(grants(&w, "dbt_gone").await, 0);
    p.abort();
}

#[tokio::test]
async fn removed_user_revoke_never_touches_an_active_user() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000).provision(&req(&w, "dbt_act")).await.unwrap();
    let n = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_act")
        .await
        .unwrap();
    assert_eq!(n, None, "an active user is skipped");
    assert_eq!(grants(&w, "dbt_act").await, 1);
    p.abort();
}

#[tokio::test]
async fn removed_user_revoke_leaves_a_hand_written_grant_alone() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000).provision(&req(&w, "dbt_hw2")).await.unwrap();
    // The operator widened the grant by hand: it is no longer dbt's.
    sqlx::query(
        "UPDATE perm.grants SET actions = actions || ARRAY['browse']::text[] \
          WHERE schema_name = 'dbt_hw2'",
    )
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let n = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_hw2")
        .await
        .unwrap();
    assert_eq!(n, Some(0));
    assert_eq!(grants(&w, "dbt_hw2").await, 1);
    p.abort();
}

#[tokio::test]
async fn removed_user_revoke_keeps_the_grant_of_a_disabled_user_with_a_live_session() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    prov(&w, 5000)
        .provision(&req(&w, "dbt_dlive"))
        .await
        .unwrap();
    let project: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         VALUES ($1,'plive','https://example.com/r.git',$2,$3) RETURNING id",
    )
    .bind(w.fx.ws.0)
    .bind(w.database)
    .bind(&w.catalog)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO dbt.sessions (project_id, user_id, state) VALUES ($1,$2,'ready')")
        .bind(project)
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let n = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_dlive")
        .await
        .unwrap();
    assert_eq!(n, None, "a live session is still using the grant");
    assert_eq!(grants(&w, "dbt_dlive").await, 1);
    sqlx::query("UPDATE dbt.sessions SET state = 'stopped' WHERE project_id = $1")
        .bind(project)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let n = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_dlive")
        .await
        .unwrap();
    assert_eq!(n, Some(1), "taken back once the session is gone");
    p.abort();
}

#[tokio::test]
async fn removed_user_revoke_leaves_another_users_grant_of_the_same_shape_on_the_schema() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let other = another_user(&w).await;
    prov(&w, 5000)
        .provision(&req(&w, "dbt_pair"))
        .await
        .unwrap();
    let mut theirs = req(&w, "dbt_pair");
    theirs.user_id = other;
    prov(&w, 5000).provision(&theirs).await.unwrap();
    assert_eq!(grants(&w, "dbt_pair").await, 2);
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(w.user)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let n = prov(&w, 5000)
        .revoke_for_removed_user(w.user, &w.catalog, "dbt_pair")
        .await
        .unwrap();
    assert_eq!(n, Some(1), "only the disabled user's own grant");
    assert_eq!(grants_of(&w, "dbt_pair", w.user).await, 0);
    assert_eq!(grants_of(&w, "dbt_pair", other).await, 1);
    p.abort();
}

// ---- CI schema fence (spike S2): deny on exactly ci_<p8>_<n> ---------------------------------

const CI: &str = "ci_abcdef12_3";

async fn svc_user(w: &World) -> String {
    let tag = Uuid::new_v4().simple().to_string();
    let id = UserRepo::new(w.fx.db.clone())
        .insert_local(&format!("svc-{tag}@egret.test"), "Svc", "x")
        .await
        .unwrap()
        .0;
    username(w, id).await
}

fn ci_req(w: &World, run_as: &str, schema: &str) -> CiSchemaRequest {
    CiSchemaRequest {
        workspace_id: w.fx.ws.0,
        engine_database_id: w.database,
        catalog: w.catalog.clone(),
        schema: schema.into(),
        run_as: run_as.into(),
    }
}

fn guard(w: &World, wait_ms: u64) -> RangerCiGuard {
    RangerCiGuard::new(w.fx.db.clone(), None, Duration::from_millis(wait_ms))
        .with_poll(Duration::from_millis(50))
}

async fn catalog_id(w: &World) -> Uuid {
    sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
        .bind(&w.catalog)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

async fn grant_catalog_read(w: &World, user: &str) {
    let mut tx = w.fx.db.pool.begin().await.unwrap();
    egret_perm::store::create_grant_in_tx(
        &mut tx,
        &egret_perm::model::Grant {
            id: Uuid::nil(),
            effect: egret_perm::model::Effect::Allow,
            actions: vec![egret_perm::model::Action::Read],
            scope: egret_perm::model::Scope {
                catalog_id: catalog_id(w).await,
                schema: None,
                table: None,
                column: None,
            },
            principals: egret_perm::model::PrincipalSet {
                include: vec![egret_perm::model::Principal {
                    kind: egret_perm::model::PrincipalKind::User,
                    r#ref: user.into(),
                }],
                exclude: Vec::new(),
            },
            origin: egret_perm::model::GrantOrigin::Explicit,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn can(w: &World, user: &str, schema: &str, action: egret_perm::model::Action) -> bool {
    use egret_perm::eval::{evaluate, Subject};
    let mut c = w.fx.db.pool.acquire().await.unwrap();
    let all = egret_perm::store::list_grants_via(&mut c).await.unwrap();
    let scope = egret_perm::model::Scope {
        catalog_id: catalog_id(w).await,
        schema: Some(schema.into()),
        table: None,
        column: None,
    };
    let subject = Subject {
        user: user.into(),
        groups: vec![egret_perm::PUBLIC_GROUP.into()],
        roles: vec![],
        workspaces: vec![],
    };
    evaluate(&subject, action, &scope, &all, &[], &[], &[]).allowed
}

#[tokio::test]
async fn ci_schema_is_denied_to_a_user_with_read_on_the_whole_catalog() {
    use egret_perm::model::Action;
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let svc = svc_user(&w).await;
    let reader = username(&w, w.user).await;
    grant_catalog_read(&w, &reader).await;
    grant_catalog_read(&w, &svc).await; // even a catalog-wide Read does not beat the deny for others
    assert!(can(&w, &reader, CI, Action::Read).await, "before: raw read");
    guard(&w, 5000)
        .protect(&ci_req(&w, &svc, CI))
        .await
        .unwrap();
    // The reader is blocked on the CI schema, but not on a neighbouring public one.
    assert!(!can(&w, &reader, CI, Action::Read).await, "ci_* is denied");
    assert!(can(&w, &reader, "public_data", Action::Read).await);
    // The CI account keeps working.
    assert!(can(&w, &svc, CI, Action::Read).await);
    assert!(can(&w, &svc, CI, Action::Create).await);
    // And the deny reached the compiled Ranger policy.
    let compiled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM policy.authz_policies \
          WHERE service_id = $1 AND policy_jsonb::text LIKE '%' || $2 || '%' \
            AND jsonb_array_length(COALESCE(policy_jsonb->'denyPolicyItems','[]'::jsonb)) > 0",
    )
    .bind(w.service)
    .bind(CI)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert!(compiled >= 1, "a Ranger deny policy names {CI}");
    p.abort();
}

#[tokio::test]
async fn ci_guard_is_idempotent_and_release_removes_it() {
    use egret_perm::model::Action;
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let svc = svc_user(&w).await;
    let reader = username(&w, w.user).await;
    grant_catalog_read(&w, &reader).await;
    let r = ci_req(&w, &svc, "ci_abcdef12_4");
    guard(&w, 5000).protect(&r).await.unwrap();
    let n = grants(&w, "ci_abcdef12_4").await;
    guard(&w, 5000).protect(&r).await.unwrap();
    assert_eq!(grants(&w, "ci_abcdef12_4").await, n, "no duplicates");
    assert!(!can(&w, &reader, "ci_abcdef12_4", Action::Read).await);
    assert!(guard(&w, 5000).release(&r).await.unwrap());
    assert_eq!(grants(&w, "ci_abcdef12_4").await, 0);
    assert!(can(&w, &reader, "ci_abcdef12_4", Action::Read).await);
    assert!(
        !guard(&w, 5000).release(&r).await.unwrap(),
        "second release is a no-op"
    );
    p.abort();
}

#[tokio::test]
async fn ci_guard_only_touches_the_exact_name_and_needs_ranger_and_a_plugin() {
    let w = world("ranger", true).await;
    let svc = svc_user(&w).await;
    for bad in [
        "ci_*",
        "ci_",
        "public",
        "ci_abcdef12",
        "dbt_alice",
        "ci_abcdef12_1_2",
    ] {
        let e = guard(&w, 300)
            .protect(&ci_req(&w, &svc, bad))
            .await
            .unwrap_err();
        assert!(e.contains("not a CI schema name"), "{bad}: {e}");
        assert_eq!(grants(&w, bad).await, 0);
    }
    let e = guard(&w, 300)
        .protect(&ci_req(&w, "nobody_here", "ci_abcdef12_5"))
        .await
        .unwrap_err();
    assert!(e.contains("run-as account"), "{e}");
    let e = guard(&w, 300)
        .protect(&ci_req(&w, &svc, "ci_abcdef12_6"))
        .await
        .unwrap_err();
    assert!(e.contains("not loaded it yet"), "no plugin: {e}");
    let o = world("opa", true).await;
    let s2 = svc_user(&o).await;
    let e = guard(&o, 300)
        .protect(&ci_req(&o, &s2, "ci_abcdef12_7"))
        .await
        .unwrap_err();
    assert!(e.contains("Ranger"), "{e}");
}

/// A platform admin made AFTER the schema was fenced is still excepted: the exception is the
/// role, expanded by the compiler, and a role-membership change recompiles the profile.
#[tokio::test]
async fn an_admin_made_after_the_fence_is_excepted_from_the_deny() {
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let svc = svc_user(&w).await;
    let schema = "ci_abcdef12_9";
    guard(&w, 5000)
        .protect(&ci_req(&w, &svc, schema))
        .await
        .unwrap();
    let late = another_user(&w).await;
    let late_name = username(&w, late).await;
    let denied_for = |w: &World| {
        let (pool, service) = (w.fx.db.pool.clone(), w.service);
        let name = late_name.clone();
        async move {
            // The deny policy names the schema; is `late` in its exceptions?
            let body: Vec<serde_json::Value> = sqlx::query_scalar(
                "SELECT policy_jsonb FROM policy.authz_policies \
                  WHERE service_id = $1 AND policy_jsonb::text LIKE '%' || $2 || '%' \
                    AND jsonb_array_length(COALESCE(policy_jsonb->'denyPolicyItems','[]'::jsonb)) > 0",
            )
            .bind(service)
            .bind(schema)
            .fetch_all(&pool)
            .await
            .unwrap();
            assert!(!body.is_empty(), "a deny policy on {schema}");
            body.iter().any(|b| {
                b["denyExceptions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|x| {
                        x["users"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|u| *u == name)
                    })
            })
        }
    };
    assert!(!denied_for(&w).await, "not an admin yet: not excepted");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         VALUES ('user', $1, (SELECT id FROM roles WHERE name='platform_admin' AND scope='platform'), 'platform')",
    )
    .bind(late)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    // What the role-assignment path does: recompile every profile that names the role.
    let mut tx = w.fx.db.pool.begin().await.unwrap();
    let svcs = egret_perm_compile::trigger::affected_services_for_role_membership(
        &mut tx,
        "platform_admin",
    )
    .await
    .unwrap();
    assert!(
        svcs.contains(&w.service),
        "the profile is recompiled on a role change"
    );
    // Only this test's own profile is recompiled. The role names every test's engine, so the
    // installation-wide fan-out would take the other tests' service locks on the shared database
    // and deadlock them against their own recompiles (the flake this replaces). The assertion
    // above still proves this profile is among the services a role change recompiles.
    egret_perm_compile::trigger::recompile_service_in_tx(&mut tx, w.service)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(
        denied_for(&w).await,
        "the new admin is excepted from the deny"
    );
    p.abort();
}

// ---- one catalog on two engines with different profiles (F2, F3) -------------------------------

/// A second engine with its own Ranger profile over the same catalog.
async fn second_engine(w: &World) -> i64 {
    let tag = Uuid::new_v4().simple().to_string();
    let tag_svc = format!("prov2_tag_{tag}");
    w.policy
        .create_service(&tag_svc, "tag", &serde_json::json!({}))
        .await
        .unwrap();
    let profile = w
        .policy
        .create_service(
            &format!("prov2_trino_{tag}"),
            "trino",
            &serde_json::json!({ "tagService": tag_svc }),
        )
        .await
        .unwrap();
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1,'trino','egret', '{\"trinoConfig\": {\"delegationMode\": \"jwt\"}}'::jsonb,$2) \
         RETURNING id",
    )
    .bind(format!("prov2-eng-{tag}"))
    .bind(profile.id)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) VALUES ($1,$2)",
    )
    .bind(engine)
    .bind(catalog_id(w).await)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    profile.id
}

/// What a plugin polling `service` reports: it holds whatever version is compiled.
fn plugin_of(w: &World, service: i64) -> tokio::task::JoinHandle<()> {
    let (pool, policy) = (w.fx.db.pool.clone(), w.policy.clone());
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
                    "plugin-2",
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

async fn deny_compiled(w: &World, service: i64, schema: &str) -> bool {
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM policy.authz_policies \
          WHERE service_id = $1 AND policy_jsonb::text LIKE '%' || $2 || '%' \
            AND jsonb_array_length(COALESCE(policy_jsonb->'denyPolicyItems','[]'::jsonb)) > 0",
    )
    .bind(service)
    .bind(schema)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    n > 0
}

#[tokio::test]
async fn a_catalog_on_two_engines_is_denied_on_both_and_released_from_both() {
    let w = world("ranger", true).await;
    let other = second_engine(&w).await;
    let (a, b) = (plugin(&w), plugin_of(&w, other));
    let svc = svc_user(&w).await;
    let schema = "ci_abcdef12_11";
    guard(&w, 5000)
        .protect(&ci_req(&w, &svc, schema))
        .await
        .unwrap();
    assert!(deny_compiled(&w, w.service, schema).await, "first engine");
    assert!(deny_compiled(&w, other, schema).await, "second engine");
    assert!(guard(&w, 5000)
        .release(&ci_req(&w, &svc, schema))
        .await
        .unwrap());
    assert!(!deny_compiled(&w, w.service, schema).await);
    assert!(
        !deny_compiled(&w, other, schema).await,
        "no deny left hanging"
    );
    a.abort();
    b.abort();
}

#[tokio::test]
async fn protect_fails_closed_while_any_engine_has_not_loaded_the_policy() {
    let w = world("ranger", true).await;
    let other = second_engine(&w).await;
    let a = plugin(&w); // nothing polls the second engine's profile
    let svc = svc_user(&w).await;
    let e = guard(&w, 400)
        .protect(&ci_req(&w, &svc, "ci_abcdef12_12"))
        .await
        .unwrap_err();
    assert!(e.contains("not loaded it yet"), "{e}");
    assert!(
        e.contains(&format!("service {other}")),
        "names the engine: {e}"
    );
    a.abort();
}

#[tokio::test]
async fn existing_grants_do_not_let_protect_skip_an_engine_that_has_not_compiled_them() {
    let w = world("ranger", true).await;
    let a = plugin(&w);
    let svc = svc_user(&w).await;
    let r = ci_req(&w, &svc, "ci_abcdef12_13");
    guard(&w, 5000).protect(&r).await.unwrap(); // the grants exist now
    let late = second_engine(&w).await; // a second engine over the catalog, never compiled
    assert!(!deny_compiled(&w, late, "ci_abcdef12_13").await);
    let e = guard(&w, 400).protect(&r).await.unwrap_err();
    assert!(e.contains(&format!("service {late}")), "{e}");
    assert!(
        deny_compiled(&w, late, "ci_abcdef12_13").await,
        "protect compiled it, grants or not"
    );
    let b = plugin_of(&w, late);
    guard(&w, 5000).protect(&r).await.unwrap();
    a.abort();
    b.abort();
}

/// F5: a plugin that polled a moment ago but reports an older version has not loaded the policy.
#[tokio::test]
async fn a_plugin_that_polled_but_holds_an_older_version_does_not_confirm() {
    let w = world("ranger", true).await;
    let svc = svc_user(&w).await;
    w.policy
        .record_plugin_download(
            w.service,
            "trino-1",
            DownloadKind::Policies,
            Some(-1),
            Some(-1),
        )
        .await
        .unwrap();
    let e = guard(&w, 400)
        .protect(&ci_req(&w, &svc, "ci_abcdef12_14"))
        .await
        .unwrap_err();
    assert!(e.contains("trino-1"), "{e}");
}

// ---- WAP schema fence (spec 17.3): deny on exactly <schema>__r<n> ----------------------------

#[tokio::test]
async fn wap_schema_is_denied_except_for_run_as_and_only_on_the_exact_name() {
    use egret_perm::model::Action;
    let w = world("ranger", true).await;
    let p = plugin(&w);
    let svc = svc_user(&w).await;
    let reader = username(&w, w.user).await;
    grant_catalog_read(&w, &reader).await;
    grant_catalog_read(&w, &svc).await;
    let wap = "analytics__r7";
    assert!(
        can(&w, &reader, wap, Action::Read).await,
        "before: raw read"
    );
    guard(&w, 5000)
        .protect(&ci_req(&w, &svc, wap))
        .await
        .unwrap();
    assert!(!can(&w, &reader, wap, Action::Read).await, "__r* is denied");
    assert!(
        can(&w, &reader, "analytics", Action::Read).await,
        "published schema stays open"
    );
    assert!(
        can(&w, &reader, "analytics__r8", Action::Read).await,
        "exact name only, no wildcard"
    );
    assert!(can(&w, &svc, wap, Action::Create).await);
    assert!(guard(&w, 5000)
        .release(&ci_req(&w, &svc, wap))
        .await
        .unwrap());
    assert!(can(&w, &reader, wap, Action::Read).await);
    for bad in [
        "analytics__r0",
        "analytics__r07",
        "analytics__r",
        "__r1",
        "analytics__rx",
        "analytics_r1",
    ] {
        let e = guard(&w, 300)
            .protect(&ci_req(&w, &svc, bad))
            .await
            .unwrap_err();
        assert!(e.contains("WAP schema name"), "{bad}: {e}");
    }
    p.abort();
}

#[tokio::test]
async fn a_release_schema_grant_the_engine_never_loads_is_grant_not_effective() {
    // No plugin confirms the policy version: the wait times out, and the deployment's error is
    // the contract's `grant_not_effective`, not a free-text message.
    let w = world("ranger", true).await;
    let svc = svc_user(&w).await;
    let e = guard(&w, 200)
        .protect(&ci_req(&w, &svc, "mart__r9"))
        .await
        .unwrap_err();
    assert!(
        e.starts_with(egret_dbt::wap_deploy::GRANT_NOT_EFFECTIVE),
        "{e}"
    );
    // The grant stays: the next attempt only has to wait for the plugin.
    assert!(grants(&w, "mart__r9").await > 0);
}

/// P4.2 known limit (F1): a database made through the API on an external engine has no engine row
/// of ours, so the guard cannot protect it. It fails closed with a message that says why, not the
/// generic "no access-control profile".
#[tokio::test]
async fn a_database_on_an_external_engine_gets_a_clear_refusal() {
    let w = world("ranger", true).await;
    let svc = svc_user(&w).await;
    sqlx::query("UPDATE query.databases SET engine_id = NULL WHERE id = $1")
        .bind(w.database)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let e = guard(&w, 200)
        .protect(&ci_req(&w, &svc, "ci_abcdef12_20"))
        .await
        .unwrap_err();
    assert!(
        e.contains("external engine") && e.contains("not supported"),
        "{e}"
    );
}
