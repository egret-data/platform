//! Governance SP2b Task 7: the per-profile OPA snapshot cache, its refresher,
//! and the stored-state checks every build runs (C4, C8).
//!   DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test \
//!   cargo test -p egret-perm-compile --features harness --test opa_cache
//!
//! Every test commits its arrangement (the refresher reads committed state in
//! its own transaction) under its own prefix. The test database is private to
//! the process, but the tests in it share it: a report lists every OPA
//! profile of the database, so each assertion looks at its own profile only.
include!("opa_support/fixtures_host.rs");
#[allow(dead_code)]
#[path = "golden/fixtures.rs"]
mod fixtures;

use std::sync::Arc;
use std::time::Duration;

use egret_engine_mgmt_api::credential::{EngineCredentialVerifier, EngineIdentity};
use egret_metastore::Db;
use egret_perm::{Action, Effect, PermStore, Selector};
use egret_perm_compile::opa::cache::{
    spawn_snapshot_refresher, Lookup, RefreshReport, SnapshotCache,
};
use egret_perm_compile::{opa_surface, recompile_service, OpaState, OPA_SURFACE_PREFIX};
use egret_perm_eval::{Decision, Resource, Snapshot};
use egret_policy::PolicyStore;
use fixtures::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

static SEEDED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
/// One test at a time: every cache refreshes every OPA profile of the shared
/// database, so a concurrent test's refresh would write the `compile_runs`
/// row of another test's profile.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn db() -> Db {
    let dsn = egret_test_db::url().await.expect("a test database");
    let db = Db::connect(&dsn, 5).await.expect("connect");
    SEEDED
        .get_or_init(|| async {
            db.migrate().await.expect("migrate");
            seed_service_defs(&db).await;
        })
        .await;
    db
}

fn table(catalog: &str, table: &str, columns: &[&str]) -> Resource {
    Resource::Table {
        catalog: catalog.to_string(),
        schema: "s".to_string(),
        table: table.to_string(),
        columns: columns.iter().map(|c| c.to_string()).collect(),
    }
}

fn is_allow(d: &Decision) -> bool {
    matches!(d, Decision::Allow { .. })
}

async fn exec(db: &Db, sql: &'static str, id: i64) {
    sqlx::query(sql)
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn set_mechanism(db: &Db, profile: i64, mechanism: &str) {
    sqlx::query("UPDATE policy.authz_services SET mechanism = $2 WHERE id = $1")
        .bind(profile)
        .bind(mechanism)
        .execute(&db.pool)
        .await
        .expect("mechanism");
}

async fn bump(db: &Db, service: i64) {
    exec(
        db,
        "UPDATE policy.authz_services SET policy_version = policy_version + 1 WHERE id = $1",
        service,
    )
    .await;
}

async fn key_of(db: &Db, profile: i64) -> (i64, i64) {
    sqlx::query_as("SELECT policy_version, tag_version FROM policy.authz_services WHERE id = $1")
        .bind(profile)
        .fetch_one(&db.pool)
        .await
        .expect("key")
}

async fn catalog_name(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM registry.catalogs WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .expect("catalog name")
}

async fn compile_error(db: &Db, profile: i64) -> Option<String> {
    sqlx::query_scalar("SELECT error FROM perm.compile_runs WHERE service_id = $1")
        .bind(profile)
        .fetch_optional(&db.pool)
        .await
        .expect("compile run")
        .flatten()
}

/// When the profile's last compile run was written (a recorded failure moves it).
async fn attempted_at(db: &Db, profile: i64) -> String {
    sqlx::query_scalar("SELECT attempted_at::text FROM perm.compile_runs WHERE service_id = $1")
        .bind(profile)
        .fetch_one(&db.pool)
        .await
        .expect("a compile run")
}

async fn recompile(db: &Db, profile: i64) {
    recompile_service(
        &PermStore::new(db.pool.clone()),
        &PolicyStore::new(db.clone()),
        profile,
    )
    .await
    .expect("recompile");
}

async fn refresh(cache: &SnapshotCache, db: &Db) -> RefreshReport {
    cache.refresh_once(&db.pool).await.expect("refresh")
}

fn ready(cache: &SnapshotCache, id: i64) -> Arc<Snapshot> {
    match cache.get(id) {
        Lookup::Ready(s) => s,
        other => panic!("profile {id} is not Ready: {other:?}"),
    }
}

fn not_built_error(cache: &SnapshotCache, id: i64) -> String {
    match cache.get(id) {
        Lookup::NotBuilt { error } => error.expect("a NotBuilt entry names its reason"),
        other => panic!("profile {id} is not NotBuilt: {other:?}"),
    }
}

/// Which of the report's lists name `id` (the report covers every OPA
/// profile of the shared database).
fn listed(report: &RefreshReport, id: i64) -> Vec<&'static str> {
    let mut out = Vec::new();
    for (label, ids) in [
        ("rebuilt", &report.rebuilt),
        ("spliced", &report.spliced),
        ("failed", &report.failed),
        ("dropped", &report.dropped),
    ] {
        if ids.contains(&id) {
            out.push(label);
        }
    }
    out
}

/// A committed Trino profile with a tag service, catalog `lake` on an
/// engine bound to it (`spec`), and `ann` granted Read on the catalog.
struct Store {
    profile: i64,
    tag_service: i64,
    engine: Uuid,
    wh: Uuid,
    catalog: Uuid,
    lake: String,
    ann: String,
}

async fn store(db: &Db, prefix: &str, spec: serde_json::Value, names: &mut Names) -> Store {
    let (profile, tag_service, _) = fixtures::profile(db, prefix, "trino", true, names).await;
    let mut tx = db.pool.begin().await.expect("tx");
    let wh = warehouse(&mut tx, prefix, names).await;
    let engine = engine_bound_spec(
        &mut tx,
        &format!("{prefix}.engine"),
        profile,
        "trino",
        spec,
        names,
    )
    .await;
    let cat = catalog(&mut tx, &format!("{prefix}.lake"), wh, &[engine], names).await;
    let ann = format!("{prefix}_ann");
    user(&mut tx, &format!("{prefix}.ann"), Some(&ann), names).await;
    grant(
        &mut tx,
        &format!("{prefix}.read"),
        Effect::Allow,
        &[Action::Read],
        scope(cat, None, None, None),
        set(&[user_ref(&ann)], &[]),
        names,
    )
    .await;
    tx.commit().await.expect("commit the arranged state");
    Store {
        profile,
        tag_service: tag_service.expect("a tag service"),
        engine,
        wh,
        catalog: cat,
        lake: catalog_name(db, cat).await,
        ann,
    }
}

fn open() -> serde_json::Value {
    json!({"trinoConfig": {"delegationMode": "open"}})
}

fn impersonate() -> serde_json::Value {
    json!({"trinoConfig": {"coordinator": {}, "delegationMode": "impersonate",
                           "auth": {"password": {}}}})
}

/// A committed store, switched to OPA and built once.
async fn ready_store(db: &Db, prefix: &str, cache: &SnapshotCache, names: &mut Names) -> Store {
    let st = store(db, prefix, open(), names).await;
    set_mechanism(db, st.profile, "opa").await;
    let report = refresh(cache, db).await;
    assert_eq!(listed(&report, st.profile), vec!["rebuilt"], "{report:?}");
    ready(cache, st.profile);
    st
}

#[tokio::test]
async fn a_ranger_profile_is_not_cached_and_an_opa_profile_is_built_once_per_version() {
    // Arrange
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = store(&db, "oc1", open(), &mut names).await;
    let ranger = store(&db, "oc1r", open(), &mut names).await;
    set_mechanism(&db, st.profile, "opa").await;
    let cache = SnapshotCache::default();

    // Act
    let first = refresh(&cache, &db).await;
    let second = refresh(&cache, &db).await;

    // Assert
    assert_eq!(listed(&first, st.profile), vec!["rebuilt"], "{first:?}");
    assert!(listed(&second, st.profile).is_empty(), "{second:?}");
    let snap = ready(&cache, st.profile);
    assert_eq!(snap.key(), key_of(&db, st.profile).await);
    assert!(matches!(cache.get(ranger.profile), Lookup::NotOpa));
    assert!(listed(&first, ranger.profile).is_empty(), "{first:?}");

    // Arrange: a new grant, compiled (policy_version moves).
    let bob = "oc1_bob".to_string();
    let mut tx = db.pool.begin().await.expect("tx");
    user(&mut tx, "oc1.bob", Some(&bob), &mut names).await;
    grant(
        &mut tx,
        "oc1.read_bob",
        Effect::Allow,
        &[Action::Read],
        scope(st.catalog, None, None, None),
        set(&[user_ref(&bob)], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    let before = key_of(&db, st.profile).await;
    recompile(&db, st.profile).await;
    assert_ne!(key_of(&db, st.profile).await, before, "the key moved");
    let d = snap.decide(&bob, "SelectFromColumns", &table(&st.lake, "t", &["id"]));
    assert!(!is_allow(&d), "the old snapshot does not know bob: {d:?}");

    // Act
    let third = refresh(&cache, &db).await;

    // Assert
    assert_eq!(listed(&third, st.profile), vec!["rebuilt"], "{third:?}");
    let snap = ready(&cache, st.profile);
    let d = snap.decide(&bob, "SelectFromColumns", &table(&st.lake, "t", &["id"]));
    assert!(is_allow(&d), "the rebuilt snapshot lets bob read: {d:?}");
    assert_eq!(snap.key(), key_of(&db, st.profile).await);
}

#[tokio::test]
async fn switching_back_to_ranger_drops_the_entry_once_no_engine_runs_opa() {
    // Arrange
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();
    let st = ready_store(&db, "oc2", &cache, &mut names).await;
    sqlx::query("UPDATE engine_mgmt.engines SET applied_mechanism = 'opa' WHERE id = $1")
        .bind(st.engine)
        .execute(&db.pool)
        .await
        .expect("applied");
    set_mechanism(&db, st.profile, "ranger").await;

    // Act
    let report = refresh(&cache, &db).await;

    // Assert: an engine still runs the OPA plugin.
    assert!(listed(&report, st.profile).is_empty(), "{report:?}");
    ready(&cache, st.profile);
    assert_eq!(cache.binding(st.engine), Some(st.profile));

    // Act: the engine is re-applied with Ranger.
    sqlx::query("UPDATE engine_mgmt.engines SET applied_mechanism = 'ranger' WHERE id = $1")
        .bind(st.engine)
        .execute(&db.pool)
        .await
        .expect("applied");
    let report = refresh(&cache, &db).await;

    // Assert
    assert_eq!(listed(&report, st.profile), vec!["dropped"], "{report:?}");
    assert!(matches!(cache.get(st.profile), Lookup::NotOpa));
    assert_eq!(cache.binding(st.engine), None);
}

#[tokio::test]
async fn bindings_follow_the_engine_rows_every_refresh() {
    // Arrange
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();
    let st = ready_store(&db, "oc3", &cache, &mut names).await;
    assert_eq!(cache.binding(st.engine), Some(st.profile));
    assert_eq!(cache.binding(Uuid::new_v4()), None);

    // Act
    sqlx::query("UPDATE engine_mgmt.engines SET authz_service_id = NULL WHERE id = $1")
        .bind(st.engine)
        .execute(&db.pool)
        .await
        .expect("unbind");
    refresh(&cache, &db).await;

    // Assert
    assert_eq!(cache.binding(st.engine), None);
    ready(&cache, st.profile);
}

#[tokio::test]
async fn a_failed_build_still_drops_a_disabled_admins_all_access() {
    // Arrange: an engine admin, a qualifying impersonate engine; built once.
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();
    let st = store(&db, "oc4", impersonate(), &mut names).await;
    let mut tx = db.pool.begin().await.expect("tx");
    let root = user(&mut tx, "oc4.root", Some("oc4_root"), &mut names).await;
    role_held(&mut tx, root, "platform_admin").await;
    tx.commit().await.expect("commit");
    set_mechanism(&db, st.profile, "opa").await;
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["rebuilt"], "{report:?}");
    let create = table(&st.lake, "new_t", &[]);
    let snap = ready(&cache, st.profile);
    let d = snap.decide("oc4_root", "CreateTable", &create);
    assert!(is_allow(&d), "the engine admin holds all-access: {d:?}");
    let ann_reads = table(&st.lake, "t", &["id"]);
    let d = snap.decide(&st.ann, "SelectFromColumns", &ann_reads);
    assert!(is_allow(&d), "ann reads: {d:?}");

    // Break the data lowering: a grant naming an unusable user ref, written
    // by SQL past the authoring checks.
    let mut tx = db.pool.begin().await.expect("tx");
    grant(
        &mut tx,
        "oc4.bad",
        Effect::Allow,
        &[Action::Read],
        scope(st.catalog, None, None, None),
        set(&[user_ref("bad@ref")], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    // The kill switch converges infrastructure without a compile.
    let before = key_of(&db, st.profile).await;
    egret_perm_compile::set_user_status_and_recompile(&db.pool, root, "disabled")
        .await
        .expect("the kill switch waits on no compile");
    assert_ne!(
        key_of(&db, st.profile).await,
        before,
        "the kill switch must move the version key"
    );

    // Act
    let report = refresh(&cache, &db).await;

    // Assert
    assert_eq!(listed(&report, st.profile), vec!["spliced"], "{report:?}");
    let snap = ready(&cache, st.profile);
    // What a change of the rules waits for: the versions the held data was read at, not those the
    // refresh saw.
    let held = cache.held();
    let of_profile = held.iter().find(|(id, _)| *id == st.profile);
    assert_eq!(of_profile, Some(&(st.profile, Some(snap.key()))));
    assert!(snap.key() < key_of(&db, st.profile).await, "{held:?}");
    let d = snap.decide("oc4_root", "CreateTable", &create);
    assert!(!is_allow(&d), "a disabled admin keeps all-access: {d:?}");
    let d = snap.decide(&st.ann, "SelectFromColumns", &ann_reads);
    assert!(is_allow(&d), "the previous data is kept: {d:?}");
    let error = compile_error(&db, st.profile)
        .await
        .expect("a compile error");
    assert!(error.starts_with("OPA snapshot:"), "{error}");

    // Act: nothing moved.
    let again = refresh(&cache, &db).await;

    // Assert: the failing key is remembered.
    assert!(listed(&again, st.profile).is_empty(), "{again:?}");
}

#[tokio::test]
async fn a_hand_written_tag_policy_added_after_the_switch_makes_the_profile_deny() {
    // Arrange
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();
    let st = ready_store(&db, "oc5", &cache, &mut names).await;
    sqlx::query(
        "INSERT INTO policy.authz_policies (service_id, name, policy_jsonb, managed_by) \
         VALUES ($1, 'oc5 hand', $2, 'operator')",
    )
    .bind(st.tag_service)
    .bind(
        json!({"name": "oc5 hand", "policyType": 0, "isEnabled": true,
                 "resources": {"tag": {"values": ["oc5_tag"]}},
                 "policyItems": [], "denyPolicyItems": []}),
    )
    .execute(&db.pool)
    .await
    .expect("a hand-written tag policy");
    // Migration 0182's trigger carries the tag service's bump to the profile.
    bump(&db, st.tag_service).await;

    // Act
    let report = refresh(&cache, &db).await;

    // Assert
    assert_eq!(listed(&report, st.profile), vec!["failed"], "{report:?}");
    let error = not_built_error(&cache, st.profile);
    assert!(error.contains("hand-written"), "{error}");
    assert!(error.contains("gold_oc5_trino_tag holds 1"), "{error}");
    let recorded = compile_error(&db, st.profile).await.expect("recorded");
    assert_eq!(recorded, format!("OPA snapshot: {error}"));
    let attempted = attempted_at(&db, st.profile).await;

    // Act: nothing moved.
    let again = refresh(&cache, &db).await;

    // Assert: the refused key is remembered; nothing is rebuilt or recorded again.
    assert!(listed(&again, st.profile).is_empty(), "{again:?}");
    assert_eq!(attempted_at(&db, st.profile).await, attempted);
    not_built_error(&cache, st.profile);
}

#[tokio::test]
async fn a_hand_written_profile_policy_makes_the_profile_deny() {
    // Arrange
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();
    let st = ready_store(&db, "oc7", &cache, &mut names).await;
    sqlx::query(
        "INSERT INTO policy.authz_policies (service_id, name, policy_jsonb, managed_by) \
         VALUES ($1, 'oc7 hand', $2, 'operator')",
    )
    .bind(st.profile)
    .bind(
        json!({"name": "oc7 hand", "policyType": 0, "isEnabled": true,
                 "resources": {"catalog": {"values": ["x"]}},
                 "policyItems": [], "denyPolicyItems": []}),
    )
    .execute(&db.pool)
    .await
    .expect("a hand-written policy");
    bump(&db, st.profile).await;

    // Act
    let report = refresh(&cache, &db).await;

    // Assert
    assert_eq!(listed(&report, st.profile), vec!["failed"], "{report:?}");
    let error = not_built_error(&cache, st.profile);
    assert_eq!(
        error,
        "gold_oc7_trino holds 1 hand-written policies, which OPA would ignore; delete them first"
    );
}

#[tokio::test]
async fn an_all_defaults_row_or_a_stored_overlap_makes_the_profile_deny() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();

    // Case 1: an `all - …` default row.
    let st = ready_store(&db, "oc6a", &cache, &mut names).await;
    sqlx::query(
        "INSERT INTO policy.authz_policies (service_id, name, policy_jsonb, managed_by) \
         VALUES ($1, 'all - catalog', $2, 'infra')",
    )
    .bind(st.profile)
    .bind(
        json!({"name": "all - catalog", "policyType": 0, "isEnabled": true,
                 "resources": {"catalog": {"values": ["*"]}},
                 "policyItems": [], "denyPolicyItems": []}),
    )
    .execute(&db.pool)
    .await
    .expect("an all-defaults row");
    bump(&db, st.profile).await;
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["failed"], "{report:?}");
    assert_eq!(
        not_built_error(&cache, st.profile),
        "the profile holds the `all - …` default policies (1); delete them first"
    );

    // Case 2: a stored pair of differing masks on one column.
    let st = store(&db, "oc6b", open(), &mut names).await;
    let mut tx = db.pool.begin().await.expect("tx");
    rule(
        &mut tx,
        "oc6b.mask_a",
        mask("MASK", None),
        Selector::Path(scope(st.catalog, Some("s"), Some("t"), Some("email"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    let b = rule(
        &mut tx,
        "oc6b.mask_b",
        mask("MASK_NULL", None),
        Selector::Path(scope(st.catalog, Some("s"), Some("t"), Some("phone"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    recompile(&db, st.profile).await;
    set_mechanism(&db, st.profile, "opa").await;
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["rebuilt"], "{report:?}");
    // Move B onto `email`, model row and compiled body together: the state
    // an older compile, or a `psql` write, leaves behind.
    sqlx::query("UPDATE perm.rules SET column_name = 'email' WHERE id = $1")
        .bind(b)
        .execute(&db.pool)
        .await
        .expect("move the rule");
    let moved = sqlx::query(
        "UPDATE policy.authz_policies \
            SET policy_jsonb = jsonb_set(policy_jsonb, '{resources,column,values}', \
                                         to_jsonb(ARRAY['email'::text])) \
          WHERE name LIKE $1",
    )
    .bind(format!("perm-rule-{b}%"))
    .execute(&db.pool)
    .await
    .expect("move the compiled body")
    .rows_affected();
    assert!(moved >= 1, "the rule's compiled policy was moved");
    bump(&db, st.profile).await;

    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["failed"], "{report:?}");
    let error = not_built_error(&cache, st.profile);
    assert_eq!(
        error,
        "the profile serves 1 mask/row-filter pairs whose winner the artifact does not express \
         (see GET /perm/overlaps)"
    );
}

/// The switch to OPA (`egret_policy::opa_switch_check`, over the production
/// `PermRecompiler`) of `profile`, its one provisioned engine on Trino 483.
async fn switch_refusals(db: &Db, profile: i64, engine: Uuid) -> Vec<egret_policy::SwitchRefusal> {
    let svc = PolicyStore::new(db.clone())
        .get_service_by_id(profile)
        .await
        .expect("the profile");
    let bindings = [egret_policy::EngineBinding {
        id: engine,
        name: "engine".into(),
        status: "running".into(),
        origin: "provisioned".into(),
        r#type: "trino".into(),
        authz_service_id: Some(profile),
        warehouse_ids: Vec::new(),
        image: Some("trinodb/trino:483".into()),
    }];
    let mut tx = db.pool.begin().await.expect("tx");
    let check = egret_policy::opa_switch_check(
        &mut tx,
        true,
        &svc,
        &bindings,
        &egret_perm_compile::PermRecompiler,
    )
    .await
    .expect("the switch check reads");
    tx.rollback().await.expect("rollback");
    check.refusals
}

/// Task 11, carry 2: the switch and the refresher judge stored state with
/// the same predicates. A state the switch allows builds Ready; a state it
/// refuses (a hand-written row, a stored overlap pair) is NotBuilt with the
/// same text, and undoing it clears both.
#[tokio::test]
async fn the_switch_and_the_refresher_agree() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();

    // Allowed: a generated Trino profile with nothing stored outside the model.
    let st = store(&db, "oc11", open(), &mut names).await;
    recompile(&db, st.profile).await;
    assert_eq!(switch_refusals(&db, st.profile, st.engine).await, vec![]);
    set_mechanism(&db, st.profile, "opa").await;
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["rebuilt"], "{report:?}");
    ready(&cache, st.profile);

    // Refused: a hand-written row in the profile.
    let hand: i64 = sqlx::query_scalar(
        "INSERT INTO policy.authz_policies (service_id, name, policy_jsonb, managed_by) \
         VALUES ($1, 'oc11 hand', $2, 'operator') RETURNING id",
    )
    .bind(st.profile)
    .bind(
        json!({"name": "oc11 hand", "policyType": 0, "isEnabled": true,
                 "resources": {"catalog": {"values": ["x"]}},
                 "policyItems": [], "denyPolicyItems": []}),
    )
    .fetch_one(&db.pool)
    .await
    .expect("a hand-written policy");
    bump(&db, st.profile).await;
    let refused = switch_refusals(&db, st.profile, st.engine).await;
    assert!(
        matches!(
            refused.as_slice(),
            [egret_policy::SwitchRefusal::Stored(
                egret_policy::opa_guard::StoredStateRefusal::HandWritten { count: 1, .. }
            )]
        ),
        "{refused:?}"
    );
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["failed"], "{report:?}");
    assert_eq!(not_built_error(&cache, st.profile), refused[0].message());

    // Undone: both allow again.
    exec(&db, "DELETE FROM policy.authz_policies WHERE id = $1", hand).await;
    bump(&db, st.profile).await;
    assert_eq!(switch_refusals(&db, st.profile, st.engine).await, vec![]);
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["rebuilt"], "{report:?}");
    ready(&cache, st.profile);

    // Refused: a stored pair of differing masks on one column (the state an
    // older compile, or a `psql` write, leaves behind).
    let mut tx = db.pool.begin().await.expect("tx");
    rule(
        &mut tx,
        "oc11.mask_a",
        mask("MASK", None),
        Selector::Path(scope(st.catalog, Some("s"), Some("t"), Some("email"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    let b = rule(
        &mut tx,
        "oc11.mask_b",
        mask("MASK_NULL", None),
        Selector::Path(scope(st.catalog, Some("s"), Some("t"), Some("phone"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    recompile(&db, st.profile).await;
    assert_eq!(switch_refusals(&db, st.profile, st.engine).await, vec![]);
    sqlx::query("UPDATE perm.rules SET column_name = 'email' WHERE id = $1")
        .bind(b)
        .execute(&db.pool)
        .await
        .expect("move the rule");
    let moved = sqlx::query(
        "UPDATE policy.authz_policies \
            SET policy_jsonb = jsonb_set(policy_jsonb, '{resources,column,values}', \
                                         to_jsonb(ARRAY['email'::text])) \
          WHERE name LIKE $1",
    )
    .bind(format!("perm-rule-{b}%"))
    .execute(&db.pool)
    .await
    .expect("move the compiled body")
    .rows_affected();
    assert!(moved >= 1, "the rule's compiled policy was moved");
    bump(&db, st.profile).await;

    let refused = switch_refusals(&db, st.profile, st.engine).await;
    let [egret_policy::SwitchRefusal::StoredOverlaps { pairs }] = refused.as_slice() else {
        panic!("one StoredOverlaps refusal: {refused:?}");
    };
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    // `{kind} on {coordinate}: {rule names}`, the coordinate and names as
    // `GET /perm/overlaps` shows them; the pair's order is the policy names'.
    let prefix = format!(
        "mask on catalog=[{}] column=[email] schema=[s] table=[t]: ",
        st.lake
    );
    let rules = pairs[0]
        .strip_prefix(&prefix)
        .unwrap_or_else(|| panic!("{pairs:?}"));
    let mut rules: Vec<&str> = rules.split(", ").collect();
    rules.sort();
    assert_eq!(rules, vec!["oc11.mask_a", "oc11.mask_b"], "{pairs:?}");
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, st.profile), vec!["failed"], "{report:?}");
    assert_eq!(
        not_built_error(&cache, st.profile),
        "the profile serves 1 mask/row-filter pairs whose winner the artifact does not express \
         (see GET /perm/overlaps)"
    );
}

/// `profile`'s stored pairs as the refresher counts them
/// (`stored_overlaps_of_via`), one line each.
async fn stored_pairs_of(db: &Db, profile: i64) -> Vec<String> {
    let mut conn = db.pool.acquire().await.expect("conn");
    egret_perm_compile::overlap::stored_overlaps_of_via(&mut conn, profile)
        .await
        .expect("the stored pairs read")
        .into_iter()
        .map(|o| format!("{} {} {}", o.service_name, o.kind, o.coordinate))
        .collect()
}

/// Point `profile`'s `tagService` at the service named `tag_service`.
async fn set_tag_service(db: &Db, profile: i64, tag_service: &str) {
    sqlx::query(
        "UPDATE policy.authz_services \
            SET config_jsonb = jsonb_set(config_jsonb, '{tagService}', to_jsonb($2::text)) \
          WHERE id = $1",
    )
    .bind(profile)
    .bind(tag_service)
    .execute(&db.pool)
    .await
    .expect("tagService");
}

async fn service_name(db: &Db, id: i64) -> String {
    sqlx::query_scalar("SELECT name FROM policy.authz_services WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .expect("service name")
}

/// Task 22F: the C8 re-check reads only the units the profile's download
/// serves. A pair stored in another profile, even one in the same scope (it
/// shares the tag service), leaves this profile Ready; a pair in this
/// profile's own tag service makes it NotBuilt, also when another profile
/// names this one as its tag service, so that its own unit is reached only
/// through its tag service.
#[tokio::test]
async fn a_stored_overlap_counts_only_in_the_profile_whose_download_serves_it() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let cache = SnapshotCache::default();

    // Arrange: A with two tag masks on distinct columns, on OPA and Ready.
    let a = store(&db, "oc12a", open(), &mut names).await;
    let mut tx = db.pool.begin().await.expect("tx");
    let t1 = tag(&mut tx, "oc12.t1", &mut names).await;
    let t2 = tag(&mut tx, "oc12.t2", &mut names).await;
    tag_column(&mut tx, t1, a.wh, "s", "t", "email").await;
    tag_column(&mut tx, t2, a.wh, "s", "t", "phone").await;
    for (name, mask_type, key) in [
        ("oc12a.mask_1", "MASK", "oc12.t1"),
        ("oc12a.mask_2", "MASK_NULL", "oc12.t2"),
    ] {
        rule(
            &mut tx,
            name,
            mask(mask_type, None),
            by_tag(key),
            set(&[], &[]),
            &mut names,
        )
        .await;
    }
    tx.commit().await.expect("commit");
    recompile(&db, a.profile).await;
    set_mechanism(&db, a.profile, "opa").await;
    let report = refresh(&cache, &db).await;
    assert_eq!(listed(&report, a.profile), vec!["rebuilt"], "{report:?}");
    assert_eq!(stored_pairs_of(&db, a.profile).await, Vec::<String>::new());

    // Arrange: B stores a pair of differing path masks on one column, and
    // shares A's tag service, so B's unit is one A's scan reads.
    let b = store(&db, "oc12b", open(), &mut names).await;
    let mut tx = db.pool.begin().await.expect("tx");
    rule(
        &mut tx,
        "oc12b.mask_a",
        mask("MASK", None),
        Selector::Path(scope(b.catalog, Some("s"), Some("t"), Some("email"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    let moved_rule = rule(
        &mut tx,
        "oc12b.mask_b",
        mask("MASK_NULL", None),
        Selector::Path(scope(b.catalog, Some("s"), Some("t"), Some("phone"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    recompile(&db, b.profile).await;
    let moved = sqlx::query(
        "UPDATE policy.authz_policies \
            SET policy_jsonb = jsonb_set(policy_jsonb, '{resources,column,values}', \
                                         to_jsonb(ARRAY['email'::text])) \
          WHERE name LIKE $1",
    )
    .bind(format!("perm-rule-{moved_rule}%"))
    .execute(&db.pool)
    .await
    .expect("move the compiled body")
    .rows_affected();
    assert!(moved >= 1, "the rule's compiled policy was moved");
    let a_tag = service_name(&db, a.tag_service).await;
    set_tag_service(&db, b.profile, &a_tag).await;
    bump(&db, b.profile).await;
    bump(&db, a.profile).await;

    // Act
    let report = refresh(&cache, &db).await;

    // Assert: B's pair is B's; A rebuilds.
    assert_eq!(stored_pairs_of(&db, b.profile).await.len(), 1);
    assert_eq!(stored_pairs_of(&db, a.profile).await, Vec::<String>::new());
    assert_eq!(listed(&report, a.profile), vec!["rebuilt"], "{report:?}");
    ready(&cache, a.profile);

    // Arrange: t2 also on `email`, so A's tag service serves MASK and
    // MASK_NULL on one column.
    let mut tx = db.pool.begin().await.expect("tx");
    tag_column(&mut tx, t2, a.wh, "s", "t", "email").await;
    tx.commit().await.expect("commit");
    bump(&db, a.profile).await;

    // Act
    let report = refresh(&cache, &db).await;

    // Assert
    assert_eq!(stored_pairs_of(&db, a.profile).await.len(), 1);
    assert_eq!(listed(&report, a.profile), vec!["failed"], "{report:?}");
    assert_eq!(
        not_built_error(&cache, a.profile),
        "the profile serves 1 mask/row-filter pairs whose winner the artifact does not express \
         (see GET /perm/overlaps)"
    );

    // Arrange: B now names A itself as its tag service. A's own unit (A with
    // its tag service) is then listed only from A's tag service.
    let a_name = service_name(&db, a.profile).await;
    set_tag_service(&db, b.profile, &a_name).await;
    bump(&db, a.profile).await;

    // Act
    let report = refresh(&cache, &db).await;

    // Assert: still A's pair, still NotBuilt.
    assert_eq!(stored_pairs_of(&db, a.profile).await.len(), 1);
    assert_eq!(listed(&report, a.profile), vec!["failed"], "{report:?}");
    not_built_error(&cache, a.profile);
}

/// The units `profile`'s C8 re-check loads (`units_served_by_via`).
async fn served(db: &Db, profile: i64) -> Vec<egret_policy::UnitIds> {
    let mut conn = db.pool.acquire().await.expect("conn");
    egret_perm_compile::overlap::units_served_by_via(&mut conn, profile)
        .await
        .expect("units")
}

/// Task 26 (Task 3): the C8 re-check of a profile whose tag service other
/// profiles share loads only the profile's own unit, `{profile, its tag
/// service}`, not one unit per profile sharing it (the O(N²) of a tag-version
/// bump). Also when another profile names this one as its tag service. The
/// pairs it reports are the all-services scan's pairs for that profile.
#[tokio::test]
async fn the_recheck_loads_only_the_profiles_own_unit_of_a_shared_tag_service() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();

    // Arrange: B and C share A's tag service.
    let a = store(&db, "oc13a", open(), &mut names).await;
    let b = store(&db, "oc13b", open(), &mut names).await;
    let c = store(&db, "oc13c", open(), &mut names).await;
    let a_tag = service_name(&db, a.tag_service).await;
    set_tag_service(&db, b.profile, &a_tag).await;
    set_tag_service(&db, c.profile, &a_tag).await;

    // Arrange: one stored pair in A's unit (two tag masks of the shared tag
    // service meeting on A's `email`), and one in B's (two path masks on one
    // column), each written past the compile's refusal as stored state.
    let mut tx = db.pool.begin().await.expect("tx");
    let t1 = tag(&mut tx, "oc13.t1", &mut names).await;
    let t2 = tag(&mut tx, "oc13.t2", &mut names).await;
    tag_column(&mut tx, t1, a.wh, "s", "t", "email").await;
    tag_column(&mut tx, t2, a.wh, "s", "t", "phone").await;
    for (name, mask_type, key) in [
        ("oc13a.mask_1", "MASK", "oc13.t1"),
        ("oc13a.mask_2", "MASK_NULL", "oc13.t2"),
    ] {
        rule(
            &mut tx,
            name,
            mask(mask_type, None),
            by_tag(key),
            set(&[], &[]),
            &mut names,
        )
        .await;
    }
    rule(
        &mut tx,
        "oc13b.mask_a",
        mask("MASK", None),
        Selector::Path(scope(b.catalog, Some("s"), Some("t"), Some("email"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    let moved_rule = rule(
        &mut tx,
        "oc13b.mask_b",
        mask("MASK_NULL", None),
        Selector::Path(scope(b.catalog, Some("s"), Some("t"), Some("phone"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    recompile(&db, a.profile).await;
    recompile(&db, b.profile).await;
    let mut tx = db.pool.begin().await.expect("tx");
    tag_column(&mut tx, t2, a.wh, "s", "t", "email").await;
    tx.commit().await.expect("commit");
    let moved = sqlx::query(
        "UPDATE policy.authz_policies \
            SET policy_jsonb = jsonb_set(policy_jsonb, '{resources,column,values}', \
                                         to_jsonb(ARRAY['email'::text])) \
          WHERE name LIKE $1",
    )
    .bind(format!("perm-rule-{moved_rule}%"))
    .execute(&db.pool)
    .await
    .expect("move the compiled body")
    .rows_affected();
    assert!(moved >= 1, "the rule's compiled policy was moved");

    // Act / Assert: the scoped pairs are the all-services scan's, profile by
    // profile, and A and B each have one.
    let mut conn = db.pool.acquire().await.expect("conn");
    let all = egret_perm_compile::overlap::stored_overlaps_via(&mut conn)
        .await
        .expect("all pairs");
    for id in [a.profile, b.profile, c.profile] {
        let scoped = egret_perm_compile::overlap::stored_overlaps_of_via(&mut conn, id)
            .await
            .expect("scoped pairs");
        let expected: Vec<_> = all.iter().filter(|o| o.service_id == id).cloned().collect();
        if id != c.profile {
            assert!(!expected.is_empty(), "profile {id} stores a pair");
        }
        assert_eq!(scoped, expected, "profile {id}");
    }
    drop(conn);

    let unit = |resource: i64, tag: i64| egret_policy::UnitIds {
        resource: Some(resource),
        tag_service: Some(tag),
    };
    // Act / Assert: one unit each, not three.
    assert_eq!(
        served(&db, a.profile).await,
        vec![unit(a.profile, a.tag_service)]
    );
    assert_eq!(
        served(&db, b.profile).await,
        vec![unit(b.profile, a.tag_service)]
    );
    assert_eq!(
        served(&db, c.profile).await,
        vec![unit(c.profile, a.tag_service)]
    );

    // Arrange: C names A itself as its tag service; A is then tag-like, and
    // its own unit is reached only through A's tag service.
    let a_name = service_name(&db, a.profile).await;
    set_tag_service(&db, c.profile, &a_name).await;

    // Act / Assert
    assert_eq!(
        served(&db, a.profile).await,
        vec![unit(a.profile, a.tag_service)]
    );
    assert_eq!(
        served(&db, c.profile).await,
        vec![unit(c.profile, a.profile)]
    );
}

/// Task 18 fix round 1 (I1): the snapshot the refresher serves (built by
/// `cache.rs`'s `outcome_from_parts`, not `build_snapshot_via`) names the
/// reserved lineage principal, so a `public` write grant does not let
/// egret-lineage write, while it lets everyone else.
#[tokio::test]
async fn the_served_snapshot_refuses_the_lineage_principal_a_public_write() {
    // Arrange
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = store(&db, "oc12", open(), &mut names).await;
    let mut tx = db.pool.begin().await.expect("tx");
    grant(
        &mut tx,
        "oc12.public_write",
        Effect::Allow,
        &[Action::Write],
        scope(st.catalog, None, None, None),
        set(&[group_ref("public")], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    recompile(&db, st.profile).await;
    set_mechanism(&db, st.profile, "opa").await;
    let cache = SnapshotCache::default();

    // Act
    let report = refresh(&cache, &db).await;

    // Assert
    assert_eq!(listed(&report, st.profile), vec!["rebuilt"], "{report:?}");
    let snap = ready(&cache, st.profile);
    let lineage = egret_core::engine_principals::LINEAGE_PRINCIPAL;
    assert_eq!(snap.lineage_principal(), lineage);
    let t = table(&st.lake, "t", &[]);
    for op in ["TruncateTable", "InsertIntoTable"] {
        let d = snap.decide(lineage, op, &t);
        assert!(
            matches!(&d, Decision::Deny { explicit: true, reason } if reason.contains("lineage principal")),
            "{op}: {d:?}"
        );
        let d = snap.decide(&st.ann, op, &t);
        assert!(is_allow(&d), "{op} by ann through the public grant: {d:?}");
    }
}

// ---- a process whose report runs out, through the HTTP surface ----

const SECRET: &str = "engine-secret";

/// Knows every engine by [`SECRET`], without the database.
struct AnyEngine;

#[async_trait::async_trait]
impl EngineCredentialVerifier for AnyEngine {
    async fn verify(&self, id: Uuid, pw: &str) -> Result<Option<EngineIdentity>, String> {
        Ok((pw == SECRET).then_some(EngineIdentity {
            engine_id: id,
            authz_service_id: None,
        }))
    }
}

/// A process: the real refresher over `cache`, and the routes Trino calls.
struct Process {
    cache: Arc<SnapshotCache>,
    router: axum::Router,
    stop: tokio::sync::oneshot::Sender<()>,
    refresher: tokio::task::JoinHandle<()>,
}

const TICK: Duration = Duration::from_millis(100);
const EVERY: Duration = Duration::from_millis(500);

fn process(db: &Db, period: Duration, answers_for: Duration) -> Process {
    let cache = Arc::new(SnapshotCache::with_report_times(EVERY, answers_for));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let refresher = spawn_snapshot_refresher(Arc::clone(&cache), db.pool.clone(), period, async {
        let _ = stopped.await;
    });
    let router = opa_surface(OpaState::new(Arc::clone(&cache), Arc::new(AnyEngine)));
    Process {
        cache,
        router,
        stop,
        refresher,
    }
}

impl Process {
    async fn end(self) {
        let _ = self.stop.send(());
        self.refresher.await.expect("the refresher stops");
    }

    async fn post(&self, st: &Store, user: &str, route: &str, action: Value) -> (u16, Value) {
        let body = json!({"input": {"context": {
            "identity": {"user": user, "groups": []},
            "softwareStack": {"trinoVersion": "483"},
            "properties": {"egret.engine": st.engine.to_string(), "egret.secret": SECRET}},
            "action": action}});
        let res = self
            .router
            .clone()
            .oneshot(
                axum::http::Request::post(format!("{OPA_SURFACE_PREFIX}{route}"))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = res.status().as_u16();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (status, serde_json::from_slice(&bytes).expect("json"))
    }

    /// Whether `user` may read `lake.s.t`, asked of `/allow`.
    async fn allows(&self, st: &Store, user: &str) -> bool {
        let action = json!({"operation": "SelectFromColumns", "resource": {"table":
            {"catalogName": st.lake, "schemaName": "s", "tableName": "t", "columns": ["id"]}}});
        let (status, v) = self.post(st, user, "/allow", action).await;
        assert_eq!(status, 200, "{v}");
        v["result"].as_bool().expect("a boolean")
    }

    async fn row_filters(&self, st: &Store) -> (u16, Value) {
        let action = json!({"operation": "GetRowFilters", "resource": {"table":
            {"catalogName": st.lake, "schemaName": "s", "tableName": "t"}}});
        self.post(st, &st.ann, "/row_filters", action).await
    }

    async fn column_mask(&self, st: &Store, column: &str) -> (u16, Value) {
        let action = json!({"operation": "GetColumnMask", "resource": {"column":
            {"catalogName": st.lake, "schemaName": "s", "tableName": "t",
             "columnName": column, "columnType": "varchar"}}});
        self.post(st, &st.ann, "/column_mask", action).await
    }

    /// Wait until `ann` is allowed, or refused.
    async fn until(&self, st: &Store, allowed: bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while self.allows(st, &st.ann).await != allowed {
            assert!(
                tokio::time::Instant::now() < deadline,
                "ann never became allowed={allowed}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// A committed store on OPA; no cache holds it yet.
async fn opa_store(db: &Db, prefix: &str, names: &mut Names) -> Store {
    let st = store(db, prefix, open(), names).await;
    set_mechanism(db, st.profile, "opa").await;
    st
}

async fn raw(db: &Db, sql: &'static str) {
    sqlx::query(sql)
        .execute(&db.pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// Hold `sql`'s lock until the returned transaction ends.
async fn locked(db: &Db, sql: &'static str) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = db.pool.begin().await.expect("tx");
    sqlx::query(sql).execute(&mut *tx).await.expect("lock");
    tx
}

const LOCK_ENGINES: &str = "LOCK TABLE engine_mgmt.engines IN ACCESS EXCLUSIVE MODE";
const LOCK_POLICIES: &str = "LOCK TABLE policy.authz_policies IN ACCESS EXCLUSIVE MODE";
const HIDE_ENGINES: &str = "ALTER TABLE engine_mgmt.engines RENAME TO engines_hidden";
const SHOW_ENGINES: &str = "ALTER TABLE engine_mgmt.engines_hidden RENAME TO engines";
const REFUSE_REPORTS: &str =
    "ALTER TABLE policy.opa_replicas ADD CONSTRAINT no_reports CHECK (false) NOT VALID";
const ACCEPT_REPORTS: &str = "ALTER TABLE policy.opa_replicas DROP CONSTRAINT no_reports";

/// The versions reported for `profile`, one per process.
async fn reports(db: &Db, profile: i64) -> Vec<Option<i64>> {
    sqlx::query_scalar("SELECT policy_version FROM policy.opa_replicas WHERE service_id = $1")
        .bind(profile)
        .fetch_all(&db.pool)
        .await
        .expect("reports")
}

#[tokio::test]
async fn a_hung_refresh_stops_the_process_answering_and_it_recovers() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra1", &mut names).await;
    let p = process(&db, TICK, Duration::from_secs(3));
    p.until(&st, true).await;

    let lock = locked(&db, LOCK_ENGINES).await;
    let hung = tokio::time::Instant::now();
    p.until(&st, false).await;

    assert!(
        hung.elapsed() > Duration::from_secs(2),
        "refused while its report still counted: {:?}",
        hung.elapsed()
    );
    assert_eq!(
        p.row_filters(&st).await,
        (403, json!({"error": "no snapshot: not current"}))
    );
    lock.commit().await.expect("unlock");
    p.until(&st, true).await;
    assert_eq!(p.row_filters(&st).await, (200, json!({"result": []})));
    p.end().await;
}

#[tokio::test]
async fn a_process_that_cannot_list_its_profiles_stops_answering() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra2", &mut names).await;
    let p = process(&db, TICK, Duration::from_secs(3));
    p.until(&st, true).await;

    raw(&db, HIDE_ENGINES).await;
    p.until(&st, false).await;

    raw(&db, SHOW_ENGINES).await;
    p.until(&st, true).await;
    p.end().await;
}

#[tokio::test]
async fn a_process_whose_reports_fail_stops_answering() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra3", &mut names).await;
    let p = process(&db, TICK, Duration::from_secs(3));
    p.until(&st, true).await;

    raw(&db, REFUSE_REPORTS).await;
    p.until(&st, false).await;
    // Refreshing alone does not bring it back.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!p.allows(&st, &st.ann).await);

    raw(&db, ACCEPT_REPORTS).await;
    p.until(&st, true).await;
    p.end().await;
}

#[tokio::test]
async fn a_database_slow_for_a_moment_refuses_nothing() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra4", &mut names).await;
    let p = process(&db, TICK, Duration::from_secs(6));
    p.until(&st, true).await;

    for lock_sql in [
        LOCK_ENGINES,
        "LOCK TABLE policy.opa_replicas IN ACCESS EXCLUSIVE MODE",
    ] {
        let lock = locked(&db, lock_sql).await;
        for _ in 0..50 {
            assert!(p.allows(&st, &st.ann).await, "{lock_sql}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        lock.commit().await.expect("unlock");
        for _ in 0..20 {
            assert!(p.allows(&st, &st.ann).await, "after {lock_sql}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    p.end().await;
}

/// A rename that commits after a process has built a profile must find that
/// process's row, so the row comes before the build.
#[tokio::test]
async fn a_process_reports_a_profile_before_it_builds_it() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra5", &mut names).await;
    // The build reads the policies; the listing and the report do not.
    let lock = locked(&db, LOCK_POLICIES).await;

    let p = process(&db, TICK, Duration::from_secs(30));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while reports(&db, st.profile).await.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no row before the build"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(reports(&db, st.profile).await, vec![None]);
    assert!(!p.allows(&st, &st.ann).await);
    lock.commit().await.expect("unlock");
    p.until(&st, true).await;
    p.end().await;
}

#[tokio::test]
async fn a_profile_is_not_served_before_its_first_report() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra6", &mut names).await;
    raw(&db, REFUSE_REPORTS).await;

    let p = process(&db, TICK, Duration::from_secs(30));
    tokio::time::sleep(Duration::from_secs(2)).await;

    assert!(!matches!(p.cache.get(st.profile), Lookup::Ready(_)));
    assert!(!p.allows(&st, &st.ann).await);
    raw(&db, ACCEPT_REPORTS).await;
    p.until(&st, true).await;
    p.end().await;
}

/// A process that stopped answering may have been renamed past. It reports,
/// THEN reads again, and only then answers: what it answers first is current.
#[tokio::test]
async fn a_process_reads_again_after_its_new_report_before_it_answers() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra7", &mut names).await;
    let p = process(&db, Duration::from_secs(1), Duration::from_secs(5));
    p.until(&st, true).await;
    raw(&db, HIDE_ENGINES).await;
    p.until(&st, false).await;
    // The listing works again; the report that follows waits.
    let lock = locked(
        &db,
        "LOCK TABLE policy.opa_replicas IN ACCESS EXCLUSIVE MODE",
    )
    .await;
    raw(&db, SHOW_ENGINES).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    // A rule change commits meanwhile.
    let bob = "ra7_bob".to_string();
    let mut tx = db.pool.begin().await.expect("tx");
    user(&mut tx, "ra7.bob", Some(&bob), &mut names).await;
    grant(
        &mut tx,
        "ra7.read_bob",
        Effect::Allow,
        &[Action::Read],
        scope(st.catalog, None, None, None),
        set(&[user_ref(&bob)], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    recompile(&db, st.profile).await;

    // The rebuild that change needs cannot finish yet.
    let build = locked(&db, LOCK_POLICIES).await;
    lock.commit().await.expect("unlock");
    for _ in 0..50 {
        assert!(
            !p.allows(&st, &st.ann).await,
            "answered from rules read before its new report"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    build.commit().await.expect("unlock");
    p.until(&st, true).await;
    assert!(p.allows(&st, &bob).await);
    p.end().await;
}

/// The first refresh can hang with some profiles already built and served, so
/// the clock starts with the first row, not with the first whole refresh.
#[tokio::test]
async fn a_first_refresh_that_hangs_still_runs_the_clock() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra8", &mut names).await;
    let lock = locked(&db, LOCK_POLICIES).await;

    let p = process(&db, TICK, Duration::from_secs(2));
    tokio::time::sleep(Duration::from_secs(4)).await;

    assert!(!reports(&db, st.profile).await.is_empty());
    assert!(p.cache.unreported_for().is_some());
    lock.commit().await.expect("unlock");
    p.until(&st, true).await;
    p.end().await;
}

/// A column that was renamed while a process did not report: its new data
/// cannot be built, so the data it keeps still masks the old name only. The
/// process must refuse rather than answer the new name from it.
#[tokio::test]
async fn a_lapse_drops_rules_older_than_what_the_process_was_renamed_past() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra9", &mut names).await;
    let mut tx = db.pool.begin().await.expect("tx");
    let masked = rule(
        &mut tx,
        "ra9.mask",
        mask("MASK_NULL", None),
        Selector::Path(scope(st.catalog, Some("s"), Some("t"), Some("salary"))),
        set(&[], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    let p = process(&db, TICK, Duration::from_secs(3));
    p.until(&st, true).await;
    let (status, v) = p.column_mask(&st, "salary").await;
    assert_eq!(
        (status, &v["result"]["expression"]),
        (200, &json!("NULL")),
        "{v}"
    );

    raw(&db, REFUSE_REPORTS).await;
    p.until(&st, false).await;
    // The column is renamed: its rule follows. The same change leaves data
    // that cannot be lowered.
    let mut tx = db.pool.begin().await.expect("tx");
    sqlx::query("UPDATE perm.rules SET column_name = 'pay' WHERE id = $1")
        .bind(masked)
        .execute(&mut *tx)
        .await
        .expect("rename");
    grant(
        &mut tx,
        "ra9.bad",
        Effect::Allow,
        &[Action::Read],
        scope(st.catalog, None, None, None),
        set(&[user_ref("bad@ref")], &[]),
        &mut names,
    )
    .await;
    tx.commit().await.expect("commit");
    bump(&db, st.profile).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while compile_error(&db, st.profile).await.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "never spliced");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    raw(&db, ACCEPT_REPORTS).await;
    while p.cache.unreported_for().is_some() {
        assert!(tokio::time::Instant::now() < deadline, "never reported");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (status, v) = p.column_mask(&st, "pay").await;
    assert_eq!(status, 403, "answered the new name from the old rules: {v}");
    assert!(!p.allows(&st, &st.ann).await);
    // It says it holds nothing, so a later change does not wait for it.
    assert_eq!(
        p.cache.held().iter().find(|(id, _)| *id == st.profile),
        Some(&(st.profile, None))
    );
    p.end().await;
}

const SLOW_RECORDS: [&str; 2] = [
    "CREATE OR REPLACE FUNCTION perm.slow_record() RETURNS trigger LANGUAGE plpgsql \
     AS $$ BEGIN PERFORM pg_sleep(1); RETURN NEW; END $$",
    "CREATE TRIGGER slow_record BEFORE INSERT OR UPDATE ON perm.compile_runs \
     FOR EACH ROW EXECUTE FUNCTION perm.slow_record()",
];

/// Each build here is well inside the time a report counts for, and all of
/// them together are not: the report is renewed between builds.
#[tokio::test]
async fn a_long_refresh_of_healthy_builds_refuses_nothing() {
    let _serial = SERIAL.lock().await;
    let db = db().await;
    let mut names = Names::default();
    let st = opa_store(&db, "ra10", &mut names).await;
    let p = process(&db, TICK, Duration::from_secs(3));
    p.until(&st, true).await;

    // Five more profiles whose build records a failure, a second each.
    for sql in SLOW_RECORDS {
        raw(&db, sql).await;
    }
    let mut slow = Vec::new();
    for prefix in ["ra10a", "ra10b", "ra10c", "ra10d", "ra10e"] {
        let other = store(&db, prefix, open(), &mut names).await;
        let mut tx = db.pool.begin().await.expect("tx");
        grant(
            &mut tx,
            &format!("{prefix}.bad"),
            Effect::Allow,
            &[Action::Read],
            scope(other.catalog, None, None, None),
            set(&[user_ref("bad@ref")], &[]),
            &mut names,
        )
        .await;
        tx.commit().await.expect("commit");
        slow.push(other.profile);
    }
    let mut tx = db.pool.begin().await.expect("tx");
    for profile in &slow {
        sqlx::query("UPDATE policy.authz_services SET mechanism = 'opa' WHERE id = $1")
            .bind(profile)
            .execute(&mut *tx)
            .await
            .expect("mechanism");
    }
    tx.commit().await.expect("commit");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut refused = 0;
    loop {
        refused += u32::from(!p.allows(&st, &st.ann).await);
        if compile_error(&db, slow[4]).await.is_some() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "never built");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    raw(&db, "DROP TRIGGER slow_record ON perm.compile_runs").await;

    assert_eq!(refused, 0, "a healthy server refused during a long refresh");
    p.end().await;
}
