//! D2 (StarRocks whole-table classification, spec §5.2 and §5.5): the column
//! source read against the REAL embedded Lakekeeper (the drift guard C3), and
//! the table-commit hook.
//!
//! Each test drives Lakekeeper (on its in-memory storage) through
//! [`front_catalog_router`].
//!
//! DB-gated; self-skips only under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS:
//!   DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test \
//!     cargo test -p egret-catalog-engine --test table_hook_db

#[path = "../../egret-perm-compile/tests/support/engine_eval.rs"]
mod engine_eval;
#[path = "common/plugins.rs"]
mod plugins;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use egret_catalog_engine::{
    build_state, catalog_engine_router, create_memory_warehouse, ensure_bootstrapped,
    front_catalog_router, load_table_detail, run_lakekeeper_migrations, set_delete_profile,
    table_hook, ApiContext, EngineState, TableHook, LAKEKEEPER_SCHEMA,
};
use egret_metastore::Db;
use egret_policy::PolicyStore;
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use tower::ServiceExt as _;
use uuid::Uuid;

const SYSTEM_USER: &str = "egret-system";

/// The hook's move deadline in these tests.
const LIMIT: Duration = Duration::from_secs(5);
/// How often the fake plugins poll.
const POLL: Duration = Duration::from_millis(200);

fn unique(prefix: &str) -> String {
    format!("{prefix}_{}", &Uuid::new_v4().simple().to_string()[..12])
}

static LAKEKEEPER: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

/// lakekeeper's schema and default project, once per test process.
async fn lakekeeper_ready(dsn: &str) {
    LAKEKEEPER
        .get_or_init(|| async {
            run_lakekeeper_migrations(dsn)
                .await
                .expect("lakekeeper migrations");
            let (state, _registry) = build_state(dsn, SYSTEM_USER).await.expect("state");
            ensure_bootstrapped(state, SYSTEM_USER)
                .await
                .expect("bootstrap");
        })
        .await;
}

struct Env {
    db: Db,
    state: ApiContext<EngineState>,
    /// Lakekeeper with no hook in front.
    raw: axum::Router,
    /// Lakekeeper behind the table hook, with [`observe`] between them, behind
    /// a [`StubGuard`] that names [`Env::caller`] as the request's caller.
    app: axum::Router,
    /// The same, with no guard at all.
    unguarded: axum::Router,
    /// The token subject the stub guard reports.
    caller: Arc<Mutex<String>>,
    prefix: String,
    warehouse_id: Uuid,
    /// The registry catalog over the warehouse.
    catalog: String,
    /// The StarRocks profile bound to the catalog.
    profile_id: i64,
    profile_name: String,
    /// The Trino profile bound to the catalog (with its tag service).
    trino_id: i64,
    trino_name: String,
    /// The Trino engine bound through it.
    trino_engine: Uuid,
    /// The StarRocks engine bound through the StarRocks profile.
    starrocks_engine: Uuid,
    policy: PolicyStore,
    on_commit: OnCommit,
    on_reach: OnReach,
    rows_at_reach: RowsAtReach,
    stall: Stall,
    fail_after_commit: FailAfterCommit,
    hook: Arc<TableHook>,
}

/// What the catalog held when a request reached lakekeeper: armed with
/// `(METHOD /path, warehouse, None)`, [`observe`] fills in the moment, the
/// tables the warehouse's classification rows name, the Trino profile's tag
/// version and the StarRocks profile's policy version.
type RowsAtReach = Arc<Mutex<Option<(String, Uuid, (i64, i64), Option<AtReach>)>>>;

#[derive(Debug, Clone)]
struct AtReach {
    at: Instant,
    tables: Vec<String>,
    tag_version: i64,
    policy_version: i64,
    /// The Trino profile's policy version (grants-follow D6).
    trino_policy_version: i64,
    /// `(kind, effect or rule kind, table, column)` of every grant and path
    /// rule of the warehouse's catalog, sorted.
    perm: Vec<(String, String, String, String)>,
}

/// Armed with `(METHOD /path, signal)`: [`observe`] signals when that request
/// reaches lakekeeper, then holds it for [`STALL`] before forwarding it.
type Stall = Arc<Mutex<Option<(String, Arc<tokio::sync::Notify>)>>>;
const STALL: std::time::Duration = std::time::Duration::from_secs(2);

/// What the profile looked like when a request reached lakekeeper: armed with
/// `(METHOD /path, profile id, None)`, [`observe`] fills in its policies and
/// its last compile.
type Reached = (Value, Option<(String, chrono::DateTime<chrono::Utc>)>);
type OnReach = Arc<Mutex<Option<(String, i64, Option<Reached>)>>>;

/// A database write [`observe`] runs once lakekeeper has answered a matching
/// request 2xx, before the hook sees the answer: `(METHOD /path, SQL, tag)`.
type OnCommit = Arc<Mutex<Option<(String, &'static str, Uuid)>>>;

/// Armed with `METHOD /path`: [`observe`] answers that request 500 once
/// lakekeeper has committed it (an error after the commit, review finding 4).
type FailAfterCommit = Arc<Mutex<Option<String>>>;

/// Runs the armed [`OnCommit`] write after lakekeeper commits — a change the
/// hook's pre-commit work cannot have seen.
async fn observe(
    State((on_commit, on_reach, rows_at_reach, stall, fail_after, db)): State<(
        OnCommit,
        OnReach,
        RowsAtReach,
        Stall,
        FailAfterCommit,
        Db,
    )>,
    req: Request,
    next: Next,
) -> Response {
    let what = format!("{} {}", req.method(), req.uri().path());
    let at = Instant::now();
    let armed = rows_at_reach
        .lock()
        .unwrap()
        .as_ref()
        .filter(|(w, _, _, seen)| *w == what && seen.is_none())
        .map(|(_, warehouse, profiles, _)| (*warehouse, *profiles));
    if let Some((warehouse, (trino, starrocks))) = armed {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT table_name FROM catalog_tag_assignments WHERE warehouse_id = $1 \
             ORDER BY 1",
        )
        .bind(warehouse)
        .fetch_all(&db.pool)
        .await
        .expect("rows at reach");
        let tag_version: i64 =
            sqlx::query_scalar("SELECT tag_version FROM policy.authz_services WHERE id = $1")
                .bind(trino)
                .fetch_one(&db.pool)
                .await
                .expect("tag version at reach");
        let policy_version: i64 =
            sqlx::query_scalar("SELECT policy_version FROM policy.authz_services WHERE id = $1")
                .bind(starrocks)
                .fetch_one(&db.pool)
                .await
                .expect("policy version at reach");
        let trino_policy_version: i64 =
            sqlx::query_scalar("SELECT policy_version FROM policy.authz_services WHERE id = $1")
                .bind(trino)
                .fetch_one(&db.pool)
                .await
                .expect("trino policy version at reach");
        let perm = perm_rows(&db, warehouse).await;
        if let Some(slot) = rows_at_reach.lock().unwrap().as_mut() {
            slot.3 = Some(AtReach {
                at,
                tables,
                tag_version,
                policy_version,
                trino_policy_version,
                perm,
            });
        }
    }
    let stalled = {
        let mut slot = stall.lock().unwrap();
        match slot.as_ref() {
            Some((w, _)) if *w == what => slot.take().map(|(_, signal)| signal),
            _ => None,
        }
    };
    if let Some(signal) = stalled {
        signal.notify_one();
        tokio::time::sleep(STALL).await;
    }
    let probe = on_reach
        .lock()
        .unwrap()
        .as_ref()
        .filter(|(w, _, seen)| *w == what && seen.is_none())
        .map(|(_, profile, _)| *profile);
    if let Some(profile) = probe {
        let policies: Value = sqlx::query_scalar(
            "SELECT coalesce(jsonb_agg(jsonb_build_array(name, policy_jsonb) ORDER BY name), \
                    '[]'::jsonb) \
               FROM policy.authz_policies WHERE service_id = $1",
        )
        .bind(profile)
        .fetch_one(&db.pool)
        .await
        .expect("policies at reach");
        let run: Option<(String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
            "SELECT outcome, attempted_at FROM perm.compile_runs WHERE service_id = $1",
        )
        .bind(profile)
        .fetch_optional(&db.pool)
        .await
        .expect("compile run at reach");
        if let Some(slot) = on_reach.lock().unwrap().as_mut() {
            slot.2 = Some((policies, run));
        }
    }
    let response = next.run(req).await;
    let fail = response.status().is_success()
        && fail_after.lock().unwrap().take_if(|w| *w == what).is_some();
    if fail {
        // Lakekeeper committed; the client is told it failed.
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if response.status().is_success() {
        let armed = {
            let mut slot = on_commit.lock().unwrap();
            match slot.as_ref() {
                Some((w, _, _)) if *w == what => slot.take(),
                _ => None,
            }
        };
        if let Some((_, sql, tag)) = armed {
            sqlx::query(sql)
                .bind(tag)
                .execute(&db.pool)
                .await
                .expect("on-commit write");
        }
    }
    response
}

/// `(kind, effect or rule kind, table, column)` of every grant and path rule
/// of `warehouse`'s registry catalog, sorted (`""` for no column).
async fn perm_rows(db: &Db, warehouse: Uuid) -> Vec<(String, String, String, String)> {
    sqlx::query_as(
        "SELECT 'grant', g.effect::text, coalesce(g.table_name, ''), coalesce(g.column_name, '') \
           FROM perm.grants g JOIN registry.catalogs c ON c.id = g.catalog_id \
          WHERE c.warehouse_id = $1 \
         UNION ALL \
         SELECT 'rule', r.kind::text, coalesce(r.table_name, ''), coalesce(r.column_name, '') \
           FROM perm.rules r JOIN registry.catalogs c ON c.id = r.catalog_id \
          WHERE c.warehouse_id = $1 \
         ORDER BY 1, 2, 3, 4",
    )
    .bind(warehouse)
    .fetch_all(&db.pool)
    .await
    .expect("perm rows")
}

/// A lakekeeper warehouse with namespace `sales`, and the egret warehouse over
/// it; the hook holds a move at most [`LIMIT`].
async fn env() -> Option<Env> {
    env_with_limit(LIMIT).await
}

async fn env_with_limit(limit: Duration) -> Option<Env> {
    let dsn = egret_test_db::url().await?;
    let db = Db::connect(&dsn, 10).await.expect("connect");
    db.migrate().await.expect("migrate");
    lakekeeper_ready(&dsn).await;
    let (state, _registry) = build_state(&dsn, SYSTEM_USER).await.expect("state");
    let prefix = create_memory_warehouse(state.clone(), SYSTEM_USER, &unique("thwh"))
        .await
        .expect("lakekeeper warehouse");
    let pool = &db.pool;
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ($1,'TH') RETURNING id")
            .bind(unique("th-ws"))
            .fetch_one(pool)
            .await
            .expect("workspace");
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1,'us-east-1','egret-th-test','AKIATEST') RETURNING id",
    )
    .bind(unique("th-sc"))
    .fetch_one(pool)
    .await
    .expect("storage connection");
    let warehouse_id: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id, \
         lakekeeper_warehouse_id) VALUES ($1,$2,$3,$4) RETURNING id",
    )
    .bind(unique("th_wh"))
    .bind(ws)
    .bind(sc)
    .bind(&prefix)
    .fetch_one(pool)
    .await
    .expect("warehouse");
    let policy = PolicyStore::new(db.clone());
    egret_policy::seed_starrocks(&policy)
        .await
        .expect("seed starrocks");
    egret_policy::seed_trino(&policy).await.expect("seed trino");
    egret_policy::seed_tag(&policy).await.expect("seed tag");
    let trino_name = unique("trino_th");
    let tag_service = format!("{trino_name}_tag");
    policy
        .create_service(&tag_service, "tag", &json!({}))
        .await
        .expect("tag service");
    let trino = policy
        .create_service(&trino_name, "trino", &json!({"tagService": tag_service}))
        .await
        .expect("trino profile");
    let trino_engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1,'trino','egret','{}'::jsonb,$2) RETURNING id",
    )
    .bind(unique("th-trino"))
    .bind(trino.id)
    .fetch_one(pool)
    .await
    .expect("trino engine");
    let profile = policy
        .create_service(&unique("sr_th"), "starrocks", &json!({}))
        .await
        .expect("profile");
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1,'starrocks','egret', \
                 '{\"starrocksConfig\":{\"feImage\":\"ghcr.io/egret-data/egret-starrocks-fe:4.2.0-egret.2\"}}'::jsonb,$2) \
         RETURNING id",
    )
    .bind(unique("th-eng"))
    .bind(profile.id)
    .fetch_one(pool)
    .await
    .expect("engine");
    let catalog = unique("th_cat");
    let catalog_id: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1, 'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type', 'egret', 'warehouse_id', $2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(&catalog)
    .bind(warehouse_id)
    .fetch_one(pool)
    .await
    .expect("catalog");
    for engine in [engine, trino_engine] {
        sqlx::query(
            "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
             VALUES ($1,$2)",
        )
        .bind(engine)
        .bind(catalog_id)
        .execute(pool)
        .await
        .expect("attach");
    }

    let raw = front_catalog_router(catalog_engine_router(state.clone()), None, None);
    let on_commit: OnCommit = Arc::default();
    let on_reach: OnReach = Arc::default();
    let rows_at_reach: RowsAtReach = Arc::default();
    let stall: Stall = Arc::default();
    let fail_after_commit: FailAfterCommit = Arc::default();
    let inner = catalog_engine_router(state.clone()).layer(axum::middleware::from_fn_with_state(
        (
            on_commit.clone(),
            on_reach.clone(),
            rows_at_reach.clone(),
            stall.clone(),
            fail_after_commit.clone(),
            db.clone(),
        ),
        observe,
    ));
    let hook = Arc::new(TableHook::new(db.clone()).with_limit(limit));
    let hooked = table_hook::layer(inner, hook.clone());
    let caller: Arc<Mutex<String>> = Arc::new(Mutex::new(unique("no-such-client")));
    let guard: Arc<dyn egret_catalog_engine::CatalogGuard> = Arc::new(StubGuard(caller.clone()));
    let app = front_catalog_router(hooked.clone(), Some(guard), None);
    let unguarded = front_catalog_router(hooked, None, None);
    let env = Env {
        db,
        state,
        raw,
        app,
        unguarded,
        caller,
        prefix,
        warehouse_id,
        catalog,
        profile_id: profile.id,
        profile_name: profile.name,
        trino_id: trino.id,
        trino_name,
        trino_engine,
        starrocks_engine: engine,
        policy,
        on_commit,
        on_reach,
        rows_at_reach,
        stall,
        fail_after_commit,
        hook,
    };
    let (status, body) = env
        .call_raw("POST", "namespaces", Some(json!({"namespace": ["sales"]})))
        .await;
    assert_eq!(status, StatusCode::OK, "create namespace: {body}");
    Some(env)
}

/// A guard that lets every request through, by the subject in its slot, as
/// the production guard does with a verified catalog token. It reads a
/// rename's or a multi-table commit's body, as the production guard does.
struct StubGuard(Arc<Mutex<String>>);

#[async_trait::async_trait]
impl egret_catalog_engine::CatalogGuard for StubGuard {
    async fn authenticate(&self, _bearer: Option<&str>) -> Result<(), (StatusCode, String)> {
        Ok(())
    }

    async fn check(
        &self,
        method: &str,
        path: &str,
        _query: Option<&str>,
        _bearer: Option<&str>,
        body: Option<&[u8]>,
    ) -> Result<egret_catalog_engine::CatalogCaller, (StatusCode, String)> {
        // The mount hands the guard the body of exactly the requests
        // `GuardedBody` names and puts it back, so the hook behind it acts on
        // the same bytes.
        assert_eq!(
            body.is_some(),
            egret_catalog_engine::GuardedBody::of(method, path).is_some(),
            "the guard reads the body of a guarded request only: {method} {path}"
        );
        Ok(egret_catalog_engine::CatalogCaller {
            subject: self.0.lock().unwrap().clone(),
            audience: "catalog".into(),
            warehouse: String::new(),
            role: String::new(),
        })
    }

    /// Every listing as lakekeeper answers it.
    async fn filter_listing(
        &self,
        _caller: &egret_catalog_engine::CatalogCaller,
        _listing: egret_catalog_engine::Listing,
        _body: &[u8],
    ) -> Result<Option<Vec<u8>>, (StatusCode, String)> {
        Ok(None)
    }
}

impl Env {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        send(&self.app, &self.prefix, method, path, body).await
    }

    async fn call_raw(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        send(&self.raw, &self.prefix, method, path, body).await
    }

    /// What the column source answers for `sales.{table}`.
    async fn source(&self, table: &str) -> Option<Vec<String>> {
        let mut conn = self.db.pool.acquire().await.expect("acquire");
        egret_perm_compile::table_columns::current_columns_via(
            &mut conn,
            self.warehouse_id,
            "sales",
            table,
        )
        .await
        .expect("column source")
        .map(|c| c.columns)
    }

    /// What the field source answers for `sales.{table}`: `(id, name)`.
    async fn source_fields(&self, table: &str) -> Option<Vec<(i64, String)>> {
        let mut conn = self.db.pool.acquire().await.expect("acquire");
        egret_perm_compile::table_columns::current_fields_via(
            &mut conn,
            self.warehouse_id,
            "sales",
            table,
        )
        .await
        .expect("field source")
        .map(|f| f.fields)
    }

    /// The current schema's top-level `(id, name)` pairs of `sales.{table}`,
    /// as Lakekeeper's Iceberg REST load returns them.
    async fn loaded_fields(&self, table: &str) -> Vec<(i64, String)> {
        let (status, body) = self
            .call_raw("GET", &format!("namespaces/sales/tables/{table}"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "load {table}: {body}");
        let metadata = &body["metadata"];
        let current = &metadata["current-schema-id"];
        let schema = metadata["schemas"]
            .as_array()
            .expect("schemas")
            .iter()
            .find(|s| &s["schema-id"] == current)
            .expect("the current schema");
        egret_perm_compile::table_columns::top_level_fields(schema)
    }

    /// The top-level column names Lakekeeper itself loads for `sales.{table}`.
    async fn loaded(&self, table: &str) -> Vec<String> {
        load_table_detail(
            self.state.clone(),
            SYSTEM_USER,
            &self.prefix,
            &["sales".to_string()],
            table,
        )
        .await
        .expect("load table")
        .columns
        .into_iter()
        .map(|c| c.name)
        .collect()
    }
}

async fn send(
    app: &axum::Router,
    prefix: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req = axum::http::Request::builder()
        .method(method)
        .uri(format!("/{prefix}/{path}"))
        .header("content-type", "application/json")
        .body(match body {
            Some(b) => Body::from(b.to_string()),
            None => Body::empty(),
        })
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// An Iceberg schema whose fields are `(id, name)`.
fn schema(id: i64, fields: &[(i64, &str)]) -> Value {
    let fields: Vec<Value> = fields
        .iter()
        .map(|(i, c)| json!({"id": i, "name": c, "type": "string", "required": false}))
        .collect();
    json!({"type": "struct", "schema-id": id, "fields": fields})
}

/// The commit that adds `schema` and makes it current.
fn schema_commit(schema: Value) -> Value {
    json!({
        "requirements": [],
        "updates": [
            {"action": "add-schema", "schema": schema},
            {"action": "set-current-schema", "schema-id": -1}
        ]
    })
}

/// C3, the drift guard: after every kind of schema change Lakekeeper accepts,
/// the column source answers exactly the top-level names Lakekeeper itself
/// loads (order included); a renamed or dropped table answers `None` under its
/// old name, and a view or a staged create is no table.
#[tokio::test]
async fn the_column_source_reads_what_lakekeeper_loads() {
    let Some(env) = env().await else { return };
    assert_eq!(
        egret_perm_compile::table_columns::LAKEKEEPER_SCHEMA,
        LAKEKEEPER_SCHEMA,
        "the column source's SQL names Lakekeeper's schema"
    );

    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/tables",
            Some(json!({
                "name": "orders",
                "schema": schema(0, &[(1, "id"), (2, "email"), (3, "region")]),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create: {body}");
    assert_eq!(env.source("orders").await, Some(env.loaded("orders").await));
    assert_eq!(
        env.source_fields("orders").await,
        Some(env.loaded_fields("orders").await)
    );
    assert_eq!(
        env.source("orders").await,
        Some(vec!["id".into(), "email".into(), "region".into()])
    );

    // A write while the first schema is the table's.
    let snapshot = json!({ "updates": [
        { "action": "add-snapshot", "snapshot": {
            "snapshot-id": 77, "sequence-number": 1, "schema-id": 0,
            "timestamp-ms": chrono::Utc::now().timestamp_millis(),
            "manifest-list": "s3://stub/snap-77.avro", "summary": { "operation": "append" } } },
        { "action": "set-snapshot-ref", "ref-name": "main", "type": "branch", "snapshot-id": 77 }
    ], "requirements": [] });
    let (status, body) = env
        .call_raw("POST", "namespaces/sales/tables/orders", Some(snapshot))
        .await;
    assert_eq!(status, StatusCode::OK, "write: {body}");
    let first = env.source_fields("orders").await.expect("orders");

    let steps: [(&str, Vec<(i64, &str)>); 3] = [
        (
            "add phone",
            vec![(1, "id"), (2, "email"), (3, "region"), (4, "phone")],
        ),
        (
            "rename region to area",
            vec![(1, "id"), (2, "email"), (3, "area"), (4, "phone")],
        ),
        ("drop phone", vec![(1, "id"), (2, "email"), (3, "area")]),
    ];
    for (i, (what, fields)) in steps.iter().enumerate() {
        let (status, body) = env
            .call_raw(
                "POST",
                "namespaces/sales/tables/orders",
                Some(schema_commit(schema(i as i64 + 1, fields))),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        let want: Vec<String> = fields.iter().map(|(_, n)| n.to_string()).collect();
        assert_eq!(env.loaded("orders").await, want, "{what}: lakekeeper");
        assert_eq!(
            env.source("orders").await,
            Some(want),
            "{what}: column source"
        );
        let want: Vec<(i64, String)> = fields.iter().map(|(i, n)| (*i, n.to_string())).collect();
        assert_eq!(
            env.loaded_fields("orders").await,
            want,
            "{what}: lakekeeper"
        );
        assert_eq!(
            env.source_fields("orders").await,
            Some(want),
            "{what}: field source"
        );
    }
    // The snapshot keeps the names it was written with, beside those of now.
    let mut conn = env.db.pool.acquire().await.expect("conn");
    for (id, want) in [(77, true), (78, false)] {
        let found = egret_perm_compile::table_columns::snapshot_fields_via(
            &mut conn,
            env.warehouse_id,
            "sales",
            "Orders",
            id,
        )
        .await
        .expect("snapshot fields");
        assert_eq!(found.is_some(), want, "{id}");
        if let Some(f) = found {
            assert_eq!(f.at_snapshot, first);
            assert_eq!(Some(f.now), env.source_fields("orders").await);
        }
    }
    drop(conn);
    // The rename kept field 3's id under its new name.
    assert!(env
        .source_fields("orders")
        .await
        .expect("orders")
        .contains(&(3, "area".to_string())));
    // The lookup folds case; the answer is the catalog's spelling.
    assert_eq!(env.source("ORDERS").await, env.source("orders").await);

    let (status, body) = env
        .call_raw(
            "POST",
            "tables/rename",
            Some(json!({
                "source": {"namespace": ["sales"], "name": "orders"},
                "destination": {"namespace": ["sales"], "name": "orders_v2"},
            })),
        )
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.source("orders").await,
        None,
        "the old name after a rename"
    );
    assert_eq!(env.source_fields("orders").await, None);
    assert_eq!(
        env.source_fields("orders_v2").await,
        Some(env.loaded_fields("orders_v2").await)
    );
    assert_eq!(
        env.source("orders_v2").await,
        Some(env.loaded("orders_v2").await)
    );

    // A SOFT drop keeps the row with `deleted_at` set: the predicate that
    // matters is exercised only then.
    set_delete_profile(env.state.clone(), SYSTEM_USER, &env.prefix, Some(3600))
        .await
        .expect("soft delete profile");
    let (status, body) = env
        .call_raw("DELETE", "namespaces/sales/tables/orders_v2", None)
        .await;
    assert!(status.is_success(), "drop: {status} {body}");
    let soft: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM lakekeeper.tabular \
          WHERE warehouse_id::text = $1 AND name = 'orders_v2' AND deleted_at IS NOT NULL",
    )
    .bind(&env.prefix)
    .fetch_one(&env.db.pool)
    .await
    .expect("soft-deleted row");
    assert_eq!(
        soft, 1,
        "the drop must be soft for this step to test anything"
    );
    assert_eq!(env.source("orders_v2").await, None, "a dropped table");
    assert_eq!(
        env.source_fields("orders_v2").await,
        None,
        "a dropped table"
    );

    // A view of a table's name is no table.
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/views",
            Some(json!({
                "name": "v_orders",
                "schema": schema(0, &[(1, "id")]),
                "view-version": {
                    "version-id": 1, "schema-id": 0,
                    "timestamp-ms": 1_700_000_000_000_i64,
                    "summary": {"engine-name": "trino"},
                    "default-namespace": ["sales"],
                    "representations": [{"type": "sql", "sql": "SELECT 1 AS id", "dialect": "trino"}]
                },
                "properties": {}
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create view: {body}");
    assert_eq!(env.source("v_orders").await, None, "a view");
    assert_eq!(env.source_fields("v_orders").await, None, "a view");

    // A staged create has no metadata location until its committing update.
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/tables",
            Some(json!({
                "name": "staged",
                "schema": schema(0, &[(1, "id")]),
                "stage-create": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "stage create: {body}");
    assert_eq!(env.source("staged").await, None, "a staged create");
}

// ── D2 Task 7: the table-commit hook, after-commit recompile (U2, C10, C12) ──

impl Env {
    /// A classification with a role-bearing clearance on the whole table
    /// `sales.{table}`, compiled into the profile.
    async fn classify_table(&self, table: &str) -> Uuid {
        let tag: Uuid =
            sqlx::query_scalar("INSERT INTO tags (key, name) VALUES ($1, $2) RETURNING id")
                .bind(unique("th-tag"))
                .bind(unique("ThTag"))
                .fetch_one(&self.db.pool)
                .await
                .expect("tag");
        sqlx::query(
            "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
             column_name) VALUES ($1,$2,'sales',$3,'')",
        )
        .bind(tag)
        .bind(self.warehouse_id)
        .bind(table)
        .execute(&self.db.pool)
        .await
        .expect("assign");
        sqlx::query(
            "INSERT INTO classification_policies (tag_id, required_roles, required_groups) \
             VALUES ($1, $2, '{}')",
        )
        .bind(tag)
        .bind(vec![unique("th-role")])
        .execute(&self.db.pool)
        .await
        .expect("gate");
        self.recompile().await;
        tag
    }

    async fn recompile(&self) {
        let mut tx = self.db.pool.begin().await.expect("begin");
        egret_perm_compile::recompile_service_in_tx(&mut tx, self.profile_id)
            .await
            .expect("recompile");
        tx.commit().await.expect("commit");
    }

    /// The columns of `sales.{table}` the profile serves a clearance mask for
    /// under `tag`.
    async fn masked_columns(&self, tag: Uuid, table: &str) -> Vec<String> {
        let prefix = format!(
            "{}{tag}-mask-{}.sales.{table}.",
            egret_policy::COMPILER_CLEARANCE_PREFIX,
            self.catalog
        );
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM policy.authz_policies WHERE service_id = $1 AND name LIKE $2 || '%' \
             ORDER BY name",
        )
        .bind(self.profile_id)
        .bind(&prefix)
        .fetch_all(&self.db.pool)
        .await
        .expect("masks");
        names
            .into_iter()
            .map(|n| n[prefix.len()..].to_string())
            .collect()
    }

    async fn has_table_deny(&self, tag: Uuid, table: &str) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM policy.authz_policies \
              WHERE service_id = $1 AND name = $2)",
        )
        .bind(self.profile_id)
        .bind(format!(
            "{}{tag}-{}.sales.{table}.*",
            egret_policy::COMPILER_CLEARANCE_PREFIX,
            self.catalog
        ))
        .fetch_one(&self.db.pool)
        .await
        .expect("deny")
    }

    /// When the profile last compiled, and how (`perm.compile_runs`).
    async fn last_compile(&self) -> Option<(String, chrono::DateTime<chrono::Utc>)> {
        sqlx::query_as("SELECT outcome, attempted_at FROM perm.compile_runs WHERE service_id = $1")
            .bind(self.profile_id)
            .fetch_optional(&self.db.pool)
            .await
            .expect("compile run")
    }

    async fn create_table(&self, table: &str, fields: &[(i64, &str)]) {
        let (status, body) = self
            .call(
                "POST",
                "namespaces/sales/tables",
                Some(json!({"name": table, "schema": schema(0, fields)})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "create {table}: {body}");
    }
}

/// U2: a column added to a table classified as a whole gets its NULL mask
/// before the Iceberg commit's response returns, with no other write.
#[tokio::test]
async fn adding_a_column_to_a_classified_table_masks_it_before_the_commit_returns() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let tag = env.classify_table("orders").await;
    assert_eq!(env.masked_columns(tag, "orders").await, vec!["email", "id"]);

    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/orders",
            Some(schema_commit(schema(
                1,
                &[(1, "id"), (2, "email"), (3, "phone")],
            ))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "add phone: {body}");
    assert_eq!(
        env.masked_columns(tag, "orders").await,
        vec!["email", "id", "phone"]
    );
}

/// A dropped table has no current columns: the recompile reaps its masks and
/// keeps the `*` deny (U4), so a table recreated under the name stays denied.
#[tokio::test]
async fn a_drop_reaps_the_masks_and_keeps_the_deny() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let tag = env.classify_table("orders").await;
    assert_eq!(env.masked_columns(tag, "orders").await.len(), 2);

    let (status, body) = env
        .call("DELETE", "namespaces/sales/tables/orders", None)
        .await;
    assert!(status.is_success(), "drop: {status} {body}");
    assert!(env.masked_columns(tag, "orders").await.is_empty());
    assert!(env.has_table_deny(tag, "orders").await);
}

/// C12: a schema change on a table no whole-table classification is on runs
/// no compile (the profile's last compile is untouched); neither does an
/// append on the classified one.
#[tokio::test]
async fn a_commit_on_an_unclassified_table_runs_no_compile() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.create_table("events", &[(1, "id")]).await;
    env.classify_table("orders").await;
    let before = env.last_compile().await.expect("compiled once");

    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/events",
            Some(schema_commit(schema(1, &[(1, "id"), (2, "kind")]))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "events: {body}");
    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/orders",
            Some(json!({"requirements": [], "updates": [
                {"action": "set-properties", "updates": {"owner": "x"}}
            ]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "orders properties: {body}");
    assert_eq!(env.last_compile().await, Some(before));
}

/// C10: the commit has happened, so a recompile that fails afterwards does not
/// undo it: the 2xx passes, and the failure is recorded for the Governance
/// Overview. The failure is caused after lakekeeper commits ([`observe`]): 501
/// per-column attachments of the tag push its clearance over the ceiling.
#[tokio::test]
async fn a_failed_recompile_still_returns_the_commit_and_is_recorded() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let tag = env.classify_table("orders").await;
    *env.on_commit.lock().unwrap() = Some((
        format!("POST /{}/namespaces/sales/tables/orders", env.prefix),
        "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
         column_name) SELECT $1, a.warehouse_id, 'sales', 'wide', 'c' || gs::text \
         FROM catalog_tag_assignments a, generate_series(1, 501) gs \
         WHERE a.tag_id = $1 AND a.column_name = ''",
        tag,
    ));

    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/orders",
            Some(schema_commit(schema(1, &[(1, "id"), (2, "phone")]))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "the commit stands: {body}");
    assert!(env.on_commit.lock().unwrap().is_none(), "the observer ran");
    assert_eq!(
        env.loaded("orders").await,
        vec!["id".to_string(), "phone".to_string()]
    );
    let (outcome, _) = env.last_compile().await.expect("a compile run");
    assert_eq!(outcome, "error");
    let error: String =
        sqlx::query_scalar("SELECT error FROM perm.compile_runs WHERE service_id = $1")
            .bind(env.profile_id)
            .fetch_one(&env.db.pool)
            .await
            .expect("error");
    assert!(error.contains("ceiling"), "{error}");
}

// ── D2 Task 8: the pre-commit dry run (C11, U5) ──

/// `n` fields `(1, "c1") .. (n, "cn")`.
fn fields(n: i64) -> Vec<(i64, String)> {
    (1..=n).map(|i| (i, format!("c{i}"))).collect()
}

fn refs(f: &[(i64, String)]) -> Vec<(i64, &str)> {
    f.iter().map(|(i, n)| (*i, n.as_str())).collect()
}

/// U5: a column add that would push a whole-table clearance over its ceiling
/// is refused BEFORE the commit with a 409 naming the table and the counts,
/// and the table keeps its schema; the profile is not wedged.
#[tokio::test]
async fn a_column_add_that_would_cross_the_ceiling_is_refused_before_commit() {
    let Some(env) = env().await else { return };
    // 1 deny + 498 masks = 499, one under the per-clearance ceiling of 500.
    let f = fields(498);
    env.create_table("wide", &refs(&f)).await;
    let tag = env.classify_table("wide").await;
    assert_eq!(env.masked_columns(tag, "wide").await.len(), 498);

    let grown = fields(500);
    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/wide",
            Some(schema_commit(schema(1, &refs(&grown)))),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.starts_with("egret refused the table change: "),
        "{message}"
    );
    assert!(
        message.contains(&format!("{}.sales.wide", env.catalog)),
        "{message}"
    );
    assert!(message.contains("501"), "{message}");
    assert_eq!(env.loaded("wide").await.len(), 498, "nothing committed");
    assert_eq!(env.masked_columns(tag, "wide").await.len(), 498);
}

impl Env {
    /// Every policy the profile holds, as `[name, body]` pairs by name.
    async fn policies(&self) -> Value {
        sqlx::query_scalar(
            "SELECT coalesce(jsonb_agg(jsonb_build_array(name, policy_jsonb) ORDER BY name), \
                    '[]'::jsonb) \
               FROM policy.authz_policies WHERE service_id = $1",
        )
        .bind(self.profile_id)
        .fetch_one(&self.db.pool)
        .await
        .expect("policies")
    }
}

/// A column add within the ceiling commits, and the dry run before it wrote
/// nothing: when the request reaches lakekeeper ([`observe`] records the
/// profile's state then), the profile's policies and its last compile are as
/// they were; after the response the new column is masked.
#[tokio::test]
async fn a_column_add_within_the_ceiling_commits() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let tag = env.classify_table("orders").await;
    let before = (env.policies().await, env.last_compile().await);
    *env.on_reach.lock().unwrap() = Some((
        format!("POST /{}/namespaces/sales/tables/orders", env.prefix),
        env.profile_id,
        None,
    ));

    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/orders",
            Some(schema_commit(schema(
                1,
                &[(1, "id"), (2, "email"), (3, "phone")],
            ))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let at_reach = env
        .on_reach
        .lock()
        .unwrap()
        .take()
        .and_then(|(_, _, seen)| seen)
        .expect("the observer saw the request reach lakekeeper");
    assert_eq!(at_reach, before, "the dry run left nothing behind");
    assert_eq!(
        env.masked_columns(tag, "orders").await,
        vec!["email", "id", "phone"]
    );
}

/// A rename onto a name that carries a whole-table classification, from a
/// source that carries none, takes #755's path: it is dry-run with the
/// source's columns under the destination name, and a destination whose
/// classification the moved columns would push over the ceiling is refused
/// before the commit (review finding 7).
#[tokio::test]
async fn a_rename_onto_a_classified_name_still_dry_runs() {
    let Some(env) = env().await else { return };
    // `big` (1 + 497) and the not-yet-existing `target` (1 + 0) carry tag B:
    // 499. Renaming `small` (5 columns) onto `target` would make it 504.
    let big = fields(497);
    env.create_table("big", &refs(&big)).await;
    let small = fields(5);
    env.create_table("small", &refs(&small)).await;
    let tag_b = env.classify_table("big").await;
    sqlx::query(
        "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
         column_name) VALUES ($1,$2,'sales','target','')",
    )
    .bind(tag_b)
    .bind(env.warehouse_id)
    .execute(&env.db.pool)
    .await
    .expect("assign target");
    env.recompile().await;
    let (status, body) = env.rename("small", "target").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("ceiling"),
        "{body}"
    );
    assert_eq!(
        env.source("small").await.map(|c| c.len()),
        Some(5),
        "not renamed"
    );
    env.recompile().await;
}

// ── D2 review fix 1: an undrop goes through the hook ──

impl Env {
    /// Drop `sales.{table}` softly (so it can be undropped), returning its
    /// tabular id.
    async fn soft_drop(&self, table: &str) -> Uuid {
        set_delete_profile(self.state.clone(), SYSTEM_USER, &self.prefix, Some(3600))
            .await
            .expect("soft delete profile");
        let (status, body) = self
            .call("DELETE", &format!("namespaces/sales/tables/{table}"), None)
            .await;
        assert!(status.is_success(), "drop {table}: {status} {body}");
        sqlx::query_scalar(
            "SELECT tabular_id FROM lakekeeper.tabular \
              WHERE warehouse_id::text = $1 AND name = $2 AND deleted_at IS NOT NULL",
        )
        .bind(&self.prefix)
        .bind(table)
        .fetch_one(&self.db.pool)
        .await
        .expect("soft-deleted table")
    }

    /// The recovery page's undrop, as `egret-bin` wires it.
    async fn undrop(&self, id: Uuid) -> Result<(), egret_catalog_engine::CatalogEngineError> {
        self.hook
            .undrop(
                self.state.clone(),
                SYSTEM_USER,
                &self.prefix,
                egret_catalog_engine::TabularKindName::Table,
                id,
            )
            .await
    }
}

/// Review finding 1: the recovery page undrops a table in process, past the
/// Iceberg mount. A table classified as a whole must get its NULL masks back
/// at once: with the deny alone a view over it reads real values (live spike).
#[tokio::test]
async fn an_undropped_classified_table_gets_its_masks_back() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let tag = env.classify_table("orders").await;
    let id = env.soft_drop("orders").await;
    assert!(
        env.masked_columns(tag, "orders").await.is_empty(),
        "the drop reaps them"
    );

    env.undrop(id).await.expect("undrop");
    assert_eq!(env.masked_columns(tag, "orders").await, vec!["email", "id"]);
}

/// U5 for an undrop: a table whose columns would push its classification
/// over the ceiling is not undropped, and the profile is not wedged.
#[tokio::test]
async fn an_undrop_that_would_cross_the_ceiling_is_refused() {
    let Some(env) = env().await else { return };
    let f = fields(490);
    env.create_table("wide", &refs(&f)).await;
    let small = fields(10);
    env.create_table("small", &refs(&small)).await;
    let tag = env.classify_table("wide").await;
    let id = env.soft_drop("wide").await;
    // While `wide` is dropped, the tag also goes on `small`: 1 + 0 + 1 + 10.
    sqlx::query(
        "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
         column_name) VALUES ($1,$2,'sales','small','')",
    )
    .bind(tag)
    .bind(env.warehouse_id)
    .execute(&env.db.pool)
    .await
    .expect("assign small");
    env.recompile().await;

    let err = env
        .undrop(id)
        .await
        .expect_err("1 + 490 + 1 + 10 is over 500");
    let message = err.to_string();
    assert!(message.contains("ceiling"), "{message}");
    let still_dropped: bool = sqlx::query_scalar(
        "SELECT deleted_at IS NOT NULL FROM lakekeeper.tabular WHERE tabular_id = $1",
    )
    .bind(id)
    .fetch_one(&env.db.pool)
    .await
    .expect("tabular");
    assert!(still_dropped, "nothing was undropped");
    // Not wedged: the profile still compiles.
    env.recompile().await;
}

// ── D2 review fix 2: a register is checked like a create ──

/// U5 for a register: its schema is in the metadata file it points to, so a
/// register that would push a whole-table classification over its ceiling is
/// answered 409 with the compile's refusal, the table is not left registered,
/// and the profile still compiles.
#[tokio::test]
async fn a_register_that_would_cross_the_ceiling_is_refused_and_does_not_wedge() {
    let Some(env) = env().await else { return };
    // A metadata file with 520 columns: a table created and dropped (not
    // purged) past the hook.
    let f = fields(520);
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/tables",
            Some(json!({"name": "wide", "schema": schema(0, &refs(&f))})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create: {body}");
    let location = body["metadata-location"]
        .as_str()
        .expect("location")
        .to_string();
    let (status, body) = env
        .call_raw(
            "DELETE",
            "namespaces/sales/tables/wide?purgeRequested=false",
            None,
        )
        .await;
    assert!(status.is_success(), "drop: {status} {body}");
    // The classification is on `wide` before it exists (U4: deny only).
    let tag = env.classify_table("wide").await;

    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/register",
            Some(json!({"name": "wide", "metadata-location": location})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(message.contains("ceiling"), "{message}");
    assert_eq!(
        env.source("wide").await,
        None,
        "the table is not left registered"
    );
    // Not wedged: the profile compiles, and its last compile is not a failure.
    env.recompile().await;
    assert_eq!(
        env.last_compile().await.map(|(o, _)| o).as_deref(),
        Some("ok")
    );
    assert!(env.has_table_deny(tag, "wide").await);
}

// ── D2 review fix 3: the dry run locks every profile first ──

impl Env {
    /// A second StarRocks profile with an engine attached to the same catalog.
    async fn second_profile(&self) -> i64 {
        let policy = PolicyStore::new(self.db.clone());
        let profile = policy
            .create_service(&unique("sr_th2"), "starrocks", &json!({}))
            .await
            .expect("profile");
        let engine: Uuid = sqlx::query_scalar(
            "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
             VALUES ($1,'starrocks','egret', \
                     '{\"starrocksConfig\":{\"feImage\":\"ghcr.io/egret-data/egret-starrocks-fe:4.2.0-egret.2\"}}'::jsonb,$2) \
             RETURNING id",
        )
        .bind(unique("th-eng2"))
        .bind(profile.id)
        .fetch_one(&self.db.pool)
        .await
        .expect("engine");
        sqlx::query(
            "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
             SELECT $1, id FROM registry.catalogs WHERE name = $2",
        )
        .bind(engine)
        .bind(&self.catalog)
        .execute(&self.db.pool)
        .await
        .expect("attach");
        profile.id
    }
}

/// Review finding 4: with two bound StarRocks profiles, the dry run takes
/// both profile locks before any `users` row (one `recompile_services_in_tx`),
/// and the change reaches both profiles.
#[tokio::test]
async fn a_column_add_reaches_every_bound_starrocks_profile() {
    let Some(env) = env().await else { return };
    let second = env.second_profile().await;
    env.create_table("orders", &[(1, "id")]).await;
    let tag = env.classify_table("orders").await;

    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/orders",
            Some(schema_commit(schema(1, &[(1, "id"), (2, "phone")]))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for profile in [env.profile_id, second] {
        let masks: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM policy.authz_policies WHERE service_id = $1 AND name LIKE $2",
        )
        .bind(profile)
        .bind(format!(
            "{}{tag}-mask-{}.sales.orders.%",
            egret_policy::COMPILER_CLEARANCE_PREFIX,
            env.catalog
        ))
        .fetch_one(&env.db.pool)
        .await
        .expect("masks");
        assert_eq!(masks, 2, "profile {profile}");
    }
}

// ── D2 review fix 5: the other table requests through the hook ──

/// A multi-table commit (`POST /transactions/commit`) that adds a column to a
/// table classified as a whole masks it before the response returns.
#[tokio::test]
async fn a_multi_table_commit_adding_a_column_masks_it() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.create_table("events", &[(1, "id")]).await;
    let tag = env.classify_table("orders").await;
    let (status, body) = env
        .call(
            "POST",
            "transactions/commit",
            Some(json!({"table-changes": [
                {
                    "identifier": {"namespace": ["sales"], "name": "orders"},
                    "requirements": [],
                    "updates": [
                        {"action": "add-schema", "schema": schema(1, &[(1, "id"), (2, "phone")])},
                        {"action": "set-current-schema", "schema-id": -1}
                    ]
                },
                {
                    "identifier": {"namespace": ["sales"], "name": "events"},
                    "requirements": [],
                    "updates": [{"action": "set-properties", "updates": {"k": "v"}}]
                }
            ]})),
        )
        .await;
    assert!(status.is_success(), "commit: {status} {body}");
    assert_eq!(env.masked_columns(tag, "orders").await, vec!["id", "phone"]);
}

/// A staged create commits nothing until its committing update, which is the
/// change the hook judges and recompiles for.
#[tokio::test]
async fn a_staged_create_is_masked_at_its_committing_update() {
    let Some(env) = env().await else { return };
    let tag = env.classify_table("orders").await;
    let (status, staged) = env
        .call(
            "POST",
            "namespaces/sales/tables",
            Some(json!({
                "name": "orders",
                "schema": schema(0, &[(1, "id"), (2, "email")]),
                "stage-create": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "stage: {staged}");
    assert!(
        env.masked_columns(tag, "orders").await.is_empty(),
        "nothing committed yet"
    );
    let metadata = &staged["metadata"];
    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/orders",
            Some(json!({
                "requirements": [{"type": "assert-create"}],
                "updates": [
                    {"action": "assign-uuid", "uuid": metadata["table-uuid"]},
                    {"action": "upgrade-format-version", "format-version": 2},
                    {"action": "add-schema", "schema": schema(0, &[(1, "id"), (2, "email")]),
                     "last-column-id": 2},
                    {"action": "set-current-schema", "schema-id": -1},
                    {"action": "add-spec", "spec": {"spec-id": 0, "fields": []}},
                    {"action": "set-default-spec", "spec-id": -1},
                    {"action": "add-sort-order", "sort-order": {"order-id": 0, "fields": []}},
                    {"action": "set-default-sort-order", "sort-order-id": -1},
                    {"action": "set-location", "location": metadata["location"]}
                ]
            })),
        )
        .await;
    assert!(
        status.is_success(),
        "commit the staged create: {status} {body}"
    );
    assert_eq!(env.masked_columns(tag, "orders").await, vec!["email", "id"]);
}

/// A recursive namespace drop takes every table in it: their masks are
/// reaped, and (rename spec C13) so is the `*` deny, because the drop, which
/// cannot be undropped, removes the classification rows under it.
#[tokio::test]
async fn a_namespace_drop_reaps_the_masks_of_its_tables() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let tag = env.classify_table("orders").await;
    assert_eq!(env.masked_columns(tag, "orders").await.len(), 2);
    let (status, body) = env
        .call("DELETE", "namespaces/sales?recursive=true", None)
        .await;
    assert!(status.is_success(), "drop namespace: {status} {body}");
    assert!(env.masked_columns(tag, "orders").await.is_empty());
    assert!(!env.has_table_deny(tag, "orders").await);
}

// ── D2 review fix 6: concurrent schema changes are serialized per profile ──

/// Review finding 3: two column adds on two tables of one classification,
/// each within the ceiling alone and over it together. Without serialization
/// both dry runs pass against the stored schema, both commit, and the profile
/// is wedged. The hook holds a per-profile lock from the dry run to the
/// recompile, so the second waits, dry-runs against the first's columns, and
/// is refused.
#[tokio::test]
async fn concurrent_column_adds_that_cross_the_ceiling_together_do_not_wedge() {
    let Some(env) = env().await else { return };
    let env = Arc::new(env);
    // Tag on `a` and `b`, 1 + 240 each: 482. Each add of 10 alone: 492.
    let a = fields(240);
    env.create_table("a", &refs(&a)).await;
    env.create_table("b", &refs(&a)).await;
    let tag = env.classify_table("a").await;
    sqlx::query(
        "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
         column_name) VALUES ($1,$2,'sales','b','')",
    )
    .bind(tag)
    .bind(env.warehouse_id)
    .execute(&env.db.pool)
    .await
    .expect("assign b");
    env.recompile().await;
    let grown = fields(250);

    // A reaches lakekeeper (after its dry run) and is held there while B runs.
    let reached = Arc::new(tokio::sync::Notify::new());
    *env.stall.lock().unwrap() = Some((
        format!("POST /{}/namespaces/sales/tables/a", env.prefix),
        reached.clone(),
    ));
    let first = {
        let env = env.clone();
        let body = schema_commit(schema(1, &refs(&grown)));
        tokio::spawn(async move {
            env.call("POST", "namespaces/sales/tables/a", Some(body))
                .await
        })
    };
    reached.notified().await;
    let (status_b, body_b) = env
        .call(
            "POST",
            "namespaces/sales/tables/b",
            Some(schema_commit(schema(1, &refs(&grown)))),
        )
        .await;
    let (status_a, body_a) = first.await.expect("A");

    assert_eq!(status_a, StatusCode::OK, "A: {body_a}");
    assert_eq!(status_b, StatusCode::CONFLICT, "B: {body_b}");
    assert_eq!(env.loaded("b").await.len(), 240, "B did not commit");
    assert_eq!(
        env.last_compile().await.map(|(o, _)| o).as_deref(),
        Some("ok"),
        "the profile is not wedged"
    );
}

// ── Classifications follow a rename, Task 3: the move (R1, spec §5.1-§5.3) ──

/// A classification row: `(tag, schema, table, column)`.
type Row = (Uuid, String, String, String);

impl Env {
    async fn rename(&self, from: &str, to: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            "tables/rename",
            Some(json!({
                "source": {"namespace": ["sales"], "name": from},
                "destination": {"namespace": ["sales"], "name": to},
            })),
        )
        .await
    }

    /// A classification with a role-bearing clearance on `sales.{table}.{column}`
    /// (not recompiled: the caller does).
    async fn classify_column(&self, table: &str, column: &str) -> Uuid {
        let tag = self.new_gated_tag().await;
        self.assign(tag, table, column).await;
        tag
    }

    async fn new_gated_tag(&self) -> Uuid {
        let tag: Uuid =
            sqlx::query_scalar("INSERT INTO tags (key, name) VALUES ($1, $1) RETURNING id")
                .bind(unique("th-tag"))
                .fetch_one(&self.db.pool)
                .await
                .expect("tag");
        sqlx::query(
            "INSERT INTO classification_policies (tag_id, required_roles, required_groups) \
             VALUES ($1, $2, '{}')",
        )
        .bind(tag)
        .bind(vec![unique("th-role")])
        .execute(&self.db.pool)
        .await
        .expect("gate");
        tag
    }

    async fn assign(&self, tag: Uuid, table: &str, column: &str) {
        sqlx::query(
            "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
             column_name) VALUES ($1,$2,'sales',$3,$4)",
        )
        .bind(tag)
        .bind(self.warehouse_id)
        .bind(table)
        .bind(column)
        .execute(&self.db.pool)
        .await
        .expect("assign");
    }

    /// Every classification row of the warehouse, sorted.
    async fn rows(&self) -> Vec<Row> {
        sqlx::query_as(
            "SELECT tag_id, schema_name, table_name, column_name FROM catalog_tag_assignments \
              WHERE warehouse_id = $1 ORDER BY 1, 2, 3, 4",
        )
        .bind(self.warehouse_id)
        .fetch_all(&self.db.pool)
        .await
        .expect("rows")
    }

    async fn versions(&self) -> Vec<(i64, i64, i64)> {
        sqlx::query_as(
            "SELECT id, tag_version, policy_version FROM policy.authz_services \
              WHERE id = ANY($1) ORDER BY id",
        )
        .bind(vec![self.trino_id, self.profile_id])
        .fetch_all(&self.db.pool)
        .await
        .expect("versions")
    }

    async fn tag_version(&self) -> i64 {
        sqlx::query_scalar("SELECT tag_version FROM policy.authz_services WHERE id = $1")
            .bind(self.trino_id)
            .fetch_one(&self.db.pool)
            .await
            .expect("tag version")
    }

    fn ranger(&self) -> axum::Router {
        egret_policy::ranger_router(egret_policy::RangerState {
            store: self.policy.clone(),
            auth_token: Arc::from(plugins::RANGER_TOKEN),
            mode: egret_policy::ranger::AuthMode::Required,
            verifier: None,
        })
    }

    async fn ranger_get(&self, uri: String) -> Value {
        let req = axum::http::Request::builder()
            .uri(uri)
            .header("authorization", format!("Bearer {}", plugins::RANGER_TOKEN))
            .body(Body::empty())
            .unwrap();
        let resp = self.ranger().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).expect("download")
    }

    /// `(table, column)` of every resource the Trino plugin's tag download
    /// serves (a table-level row has no column: `""`).
    async fn served_trino_resources(&self) -> Vec<(String, String)> {
        let tags = self
            .ranger_get(format!(
                "/tags/download/{}?lastKnownVersion=-1",
                self.trino_name
            ))
            .await;
        let first = |r: &Value, level: &str| {
            r["resourceElements"][level]["values"][0]
                .as_str()
                .unwrap_or("")
                .to_string()
        };
        let mut out: Vec<(String, String)> = tags["serviceResources"]
            .as_array()
            .expect("serviceResources")
            .iter()
            .map(|r| (first(r, "table"), first(r, "column")))
            .collect();
        out.sort();
        out
    }

    /// The names of every policy the StarRocks plugin's download serves.
    async fn served_starrocks_policies(&self) -> Vec<String> {
        let download = self
            .ranger_get(format!(
                "/plugins/policies/download/{}?lastKnownVersion=-1",
                self.profile_name
            ))
            .await;
        download["policies"]
            .as_array()
            .expect("policies")
            .iter()
            .map(|p| p["name"].as_str().expect("name").to_string())
            .collect()
    }

    fn start_trino_plugin(&self) -> plugins::Plugin {
        plugins::start_trino(self.policy.clone(), self.trino_name.clone(), POLL)
    }

    /// The fake Trino and StarRocks plugins, each polled once.
    async fn start_plugins(&self) -> (plugins::Plugin, plugins::Plugin) {
        let trino = self.start_trino_plugin();
        let starrocks =
            plugins::start_starrocks(self.policy.clone(), self.profile_name.clone(), POLL);
        trino.polled().await;
        starrocks.polled().await;
        (trino, starrocks)
    }

    /// Arm [`observe`] to record what the catalog held when `what` reached
    /// lakekeeper.
    fn probe_reach(&self, what: &str) {
        *self.rows_at_reach.lock().unwrap() = Some((
            format!("{} /{}/{}", "POST", self.prefix, what),
            self.warehouse_id,
            (self.trino_id, self.profile_id),
            None,
        ));
    }

    fn reached(&self) -> AtReach {
        self.rows_at_reach
            .lock()
            .unwrap()
            .take()
            .and_then(|(_, _, _, seen)| seen)
            .expect("the observer saw the request reach lakekeeper")
    }

    /// `orders(id, email)` with tag A on the table and tag B on `email`, both
    /// compiled into every bound profile.
    async fn classified_orders(&self) -> (Uuid, Uuid) {
        self.create_table("orders", &[(1, "id"), (2, "email")])
            .await;
        let a = self.classify_table("orders").await;
        let b = self.classify_column("orders", "email").await;
        self.recompile_all().await;
        (a, b)
    }

    async fn recompile_all(&self) {
        let mut tx = self.db.pool.begin().await.expect("begin");
        let mut ids = vec![self.profile_id, self.trino_id];
        ids.sort_unstable();
        egret_perm_compile::recompile_services_in_tx(&mut tx, &ids)
            .await
            .expect("recompile");
        tx.commit().await.expect("commit");
    }
}

fn row(tag: Uuid, table: &str, column: &str) -> Row {
    (tag, "sales".into(), table.into(), column.into())
}

fn sorted(mut rows: Vec<Row>) -> Vec<Row> {
    rows.sort();
    rows
}

/// R1: a renamed table keeps its classifications, on both engines, and the old
/// name loses them.
#[tokio::test]
async fn a_renamed_table_keeps_its_classifications() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders_v2", ""), row(b, "orders_v2", "email")])
    );
    let served = env.served_trino_resources().await;
    assert!(
        served.contains(&("orders_v2".into(), String::new()))
            && served.contains(&("orders_v2".into(), "email".into())),
        "{served:?}"
    );
    assert!(served.iter().all(|(t, _)| t != "orders"), "{served:?}");
    let policies = env.served_starrocks_policies().await;
    let clearance = egret_policy::COMPILER_CLEARANCE_PREFIX;
    let c = &env.catalog;
    // One mask per column, named after the lower of its tags (D2 C5).
    for name in [
        format!("{clearance}{a}-{c}.sales.orders_v2.*"),
        format!("{clearance}{}-mask-{c}.sales.orders_v2.email", a.min(b)),
        format!("{clearance}{a}-mask-{c}.sales.orders_v2.id"),
    ] {
        assert!(policies.contains(&name), "{name} not in {policies:?}");
    }
    assert!(
        policies.iter().all(|p| !p.contains(".sales.orders.")),
        "{policies:?}"
    );
}

/// R1: the rename reaches lakekeeper only once the rows are on both names
/// and the Trino plugin has reported the tag version the copy left.
#[tokio::test]
async fn the_rename_reaches_lakekeeper_only_after_trino_serves_the_moved_tags() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let (plugin, _starrocks) = env.start_plugins().await;
    env.probe_reach("tables/rename");

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let reached = env.reached();
    assert_eq!(reached.tables, vec!["orders", "orders_v2"]);
    let reported = plugin.report_of(reached.tag_version).await;
    assert!(
        reported < reached.at,
        "the plugin reported the copy's version {} only after the rename reached lakekeeper",
        reached.tag_version
    );
}

/// R1: a move the overlap check refuses answers 409 and renames nothing. A
/// tag-addressed mask on tag B and a path mask on `sales.orders_v2.email`
/// that decides differently are a pair the move would complete.
#[tokio::test]
async fn a_rename_whose_move_is_refused_answers_409_and_does_not_rename() {
    let Some(env) = env().await else { return };
    let (_, b) = env.classified_orders().await;
    let b_key: String = sqlx::query_scalar("SELECT key FROM tags WHERE id = $1")
        .bind(b)
        .fetch_one(&env.db.pool)
        .await
        .expect("key");
    let catalog_id: Uuid = sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
        .bind(&env.catalog)
        .fetch_one(&env.db.pool)
        .await
        .expect("catalog id");
    let perm = egret_perm::PermStore::new(env.db.pool.clone());
    let mask = |name: String, mask_type: &str, selector: egret_perm::Selector| egret_perm::Rule {
        id: Uuid::nil(),
        name,
        kind: egret_perm::RuleKind::Mask {
            mask_type: mask_type.into(),
            value_expr: None,
        },
        selector,
        exempt: egret_perm::PrincipalSet::default(),
    };
    perm.create_rule(&mask(
        unique("th-tag-mask"),
        "MASK",
        egret_perm::Selector::Tag { key: b_key },
    ))
    .await
    .expect("tag rule");
    perm.create_rule(&mask(
        unique("th-path-mask"),
        "MASK_NULL",
        egret_perm::Selector::Path(egret_perm::Scope {
            catalog_id,
            schema: Some("sales".into()),
            table: Some("orders_v2".into()),
            column: Some("email".into()),
        }),
    ))
    .await
    .expect("path rule");
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;
    let (rows, versions) = (env.rows().await, env.versions().await);

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.starts_with(
            "egret refused the table change: the table's classifications cannot move to"
        ),
        "{message}"
    );
    // Live check F4: the compile's own advice is not followed by a second
    // "resolve it".
    assert!(message.ends_with(". Nothing was renamed."), "{message}");
    assert!(!message.contains("resolve it, then retry"), "{message}");
    assert!(env.source("orders").await.is_some(), "not renamed");
    assert!(env.source("orders_v2").await.is_none());
    assert_eq!(env.rows().await, rows);
    assert_eq!(env.versions().await, versions);
}

/// R1: a rename lakekeeper refuses (the destination exists) undoes the copy:
/// its answer is returned as it is, no row is left on the new name, and the
/// tag version moved twice (copy, compensation).
#[tokio::test]
async fn a_failed_rename_undoes_the_copy() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    env.create_table("orders_v2", &[(1, "id")]).await;
    let _plugins = env.start_plugins().await;
    let before = env.tag_version().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    // Lakekeeper answers a rename onto an existing table 404 ("Error getting
    // tabular from catalog"), not 409.
    assert!(!status.is_success(), "{status} {body}");
    assert!(
        !body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .starts_with("egret refused"),
        "lakekeeper's own answer: {body}"
    );
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders", ""), row(b, "orders", "email")])
    );
    assert_eq!(env.tag_version().await, before + 2);
}

/// R4, as the grants-follow package changed it (G2): the classification rows
/// move; a path deny grant on `sales.orders` stays where it is, and a copy of
/// it now restricts the new name.
#[tokio::test]
async fn a_rename_keeps_a_deny_on_the_old_name_and_copies_it() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let catalog_id: Uuid = sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
        .bind(&env.catalog)
        .fetch_one(&env.db.pool)
        .await
        .expect("catalog id");
    let grant: Uuid = sqlx::query_scalar(
        "INSERT INTO perm.grants (effect, actions, catalog_id, schema_name, table_name) \
         VALUES ('deny', ARRAY['read'], $1, 'sales', 'orders') RETURNING id",
    )
    .bind(catalog_id)
    .fetch_one(&env.db.pool)
    .await
    .expect("deny grant");
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let table: String = sqlx::query_scalar("SELECT table_name FROM perm.grants WHERE id = $1")
        .bind(grant)
        .fetch_one(&env.db.pool)
        .await
        .expect("grant");
    assert_eq!(table, "orders");
    assert!(env
        .perm()
        .await
        .contains(&perm_row("grant", "deny", "orders_v2", "")));
}

// ── Task 4: wait for StarRocks too; no Trino, silent engines (C4, C5, R5) ──

impl Env {
    fn start_starrocks_plugin(&self, poll: Duration) -> plugins::Plugin {
        plugins::start_starrocks(self.policy.clone(), self.profile_name.clone(), poll)
    }

    /// Unbind an engine from the catalog.
    async fn detach(&self, engine: Uuid) {
        sqlx::query("DELETE FROM registry.engine_catalog_attachments WHERE engine_id = $1")
            .bind(engine)
            .execute(&self.db.pool)
            .await
            .expect("detach");
    }
}

/// C5: the rename reaches lakekeeper only once the StarRocks plugin has
/// reported the policy version the copy left, and its download then masks
/// the new name.
#[tokio::test]
async fn the_rename_waits_for_the_starrocks_policy_version() {
    let Some(env) = env().await else { return };
    let (a, _) = env.classified_orders().await;
    let trino = env.start_trino_plugin();
    // Five times slower than Trino's: a rename that waited for Trino alone
    // reaches lakekeeper before StarRocks reports.
    let starrocks = env.start_starrocks_plugin(POLL * 5);
    trino.polled().await;
    starrocks.polled().await;
    env.probe_reach("tables/rename");

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let reached = env.reached();
    let reported = starrocks.report_of(reached.policy_version).await;
    assert!(
        reported < reached.at,
        "StarRocks reported the copy's policy version {} only after the rename reached \
         lakekeeper",
        reached.policy_version
    );
    let policies = env.served_starrocks_policies().await;
    let mask = format!(
        "{}{a}-mask-{}.sales.orders_v2.id",
        egret_policy::COMPILER_CLEARANCE_PREFIX,
        env.catalog
    );
    assert!(policies.contains(&mask), "{policies:?}");
}

/// C4: with no Trino engine bound, a classified rename is not refused and
/// waits on StarRocks alone.
#[tokio::test]
async fn a_rename_with_no_trino_bound_moves_without_a_trino_wait() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    env.detach(env.trino_engine).await;
    let starrocks = env.start_starrocks_plugin(POLL);
    starrocks.polled().await;
    env.probe_reach("tables/rename");

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders_v2", ""), row(b, "orders_v2", "email")])
    );
    let reached = env.reached();
    assert!(starrocks.report_of(reached.policy_version).await < reached.at);
}

/// R5: a bound engine whose plugins never confirm refuses the rename at the
/// deadline and undoes the copy.
#[tokio::test]
async fn a_rename_no_plugin_confirms_is_refused_and_undone() {
    let Some(env) = env_with_limit(Duration::from_secs(2)).await else {
        return;
    };
    let (a, b) = env.classified_orders().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.starts_with(
            "egret refused the table change: engines did not confirm the moved \
             classifications within 2 s: "
        ),
        "{message}"
    );
    assert!(
        message.contains(egret_policy::NO_PLUGIN_POLLED),
        "{message}"
    );
    // Live check F9: every refusal of a held rename ends the same way.
    assert!(message.ends_with(". Nothing was renamed."), "{message}");
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders", ""), row(b, "orders", "email")])
    );
    assert!(env.source("orders").await.is_some(), "not renamed");
}

/// C4, C5: with no engine bound at all, nothing can be waited for and the
/// move goes through at once.
#[tokio::test]
async fn a_rename_with_nothing_bound_moves_at_once() {
    // A generous deadline: a wait on a silent engine would end in a 409 at the deadline, which
    // the success check below already catches. The elapsed bound only says "did not sit there".
    let Some(env) = env_with_limit(LIMIT * 6).await else {
        return;
    };
    let (a, b) = env.classified_orders().await;
    env.detach(env.trino_engine).await;
    env.detach(env.starrocks_engine).await;

    let started = Instant::now();
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    // No wait: well inside the deadline a wait on a silent engine would reach.
    assert!(started.elapsed() < LIMIT * 3, "{:?}", started.elapsed());
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders_v2", ""), row(b, "orders_v2", "email")])
    );
}

// ── Task 5: the rename defaults (C1-C3, C9, C10, C17, #755 interplay) ──

impl Env {
    async fn rename_across(
        &self,
        from: (&[&str], &str),
        to: (&[&str], &str),
    ) -> (StatusCode, Value) {
        self.call(
            "POST",
            "tables/rename",
            Some(json!({
                "source": {"namespace": from.0, "name": from.1},
                "destination": {"namespace": to.0, "name": to.1},
            })),
        )
        .await
    }

    /// Hold the view hold's name lock (C17) on `sales.{table}` from a
    /// connection of the test's own, as another hold would.
    async fn hold_name(&self, table: &str) -> sqlx::PgConnection {
        use sqlx::Connection as _;
        let mut conn = sqlx::PgConnection::connect(&egret_test_db::url().await.expect("url"))
            .await
            .expect("connect");
        let key = egret_catalog_engine::view_lock_key(&self.prefix, "sales", table);
        let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
            .bind(key)
            .fetch_one(&mut conn)
            .await
            .expect("lock");
        assert!(got, "the test's lock");
        conn
    }
}

/// C1: renaming onto a name that already carries rows unions them; a failed
/// rename's compensation leaves the rows that were there.
#[tokio::test]
async fn a_rename_onto_a_name_with_rows_unions_them() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let c = env.new_gated_tag().await;
    env.assign(c, "orders_v2", "").await;
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    // The failing variant first: a live `orders_v2` makes lakekeeper refuse.
    env.create_table("orders_v2", &[(1, "id")]).await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(!status.is_success(), "{status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(a, "orders", ""),
            row(b, "orders", "email"),
            row(c, "orders_v2", ""),
        ])
    );
    let (status, body) = env
        .call_raw("DELETE", "namespaces/sales/tables/orders_v2", None)
        .await;
    assert!(status.is_success(), "drop: {status} {body}");

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(a, "orders_v2", ""),
            row(b, "orders_v2", "email"),
            row(c, "orders_v2", ""),
        ])
    );
}

/// C2: no row can be stored under a multi-level name, so a classified table
/// may not move into one.
#[tokio::test]
async fn a_classified_rename_into_a_multi_level_namespace_is_refused() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let rows = env.rows().await;
    let (status, body) = env
        .rename_across((&["sales"], "orders"), (&["sales", "eu"], "orders"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(message.contains("more than one level"), "{message}");
    assert_eq!(env.rows().await, rows, "nothing written");
    assert!(env.source("orders").await.is_some(), "not renamed");
}

/// C3: a rename into another single-level namespace moves the rows.
#[tokio::test]
async fn a_cross_namespace_rename_moves_the_rows() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces",
            Some(json!({"namespace": ["archive"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "archive: {body}");
    let _plugins = env.start_plugins().await;

    let (status, body) = env
        .rename_across((&["sales"], "orders"), (&["archive"], "orders"))
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    let archived = |tag: Uuid, column: &str| -> Row {
        (tag, "archive".into(), "orders".into(), column.into())
    };
    assert_eq!(
        env.rows().await,
        sorted(vec![archived(a, ""), archived(b, "email")])
    );
}

/// P4.3 QA condition (tag through rename): the move a write-audit-publish adoption makes,
/// `sales.orders` into the release schema `sales__r1`, carries every classification with it and
/// both engines serve the masks under the new name, none under the old. Not covered here: the
/// `SECURITY DEFINER` view published afterwards in `sales` (its masks are the view layer's).
#[tokio::test]
async fn a_wap_adoption_rename_into_a_release_schema_keeps_the_masks_on_both_engines() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces",
            Some(json!({"namespace": ["sales__r1"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "release schema: {body}");
    let _plugins = env.start_plugins().await;

    let (status, body) = env
        .rename_across((&["sales"], "orders"), (&["sales__r1"], "orders"))
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    let moved = |tag: Uuid, column: &str| -> Row {
        (tag, "sales__r1".into(), "orders".into(), column.into())
    };
    assert_eq!(
        env.rows().await,
        sorted(vec![moved(a, ""), moved(b, "email")]),
        "the rows follow the table and none stays on the old name"
    );
    let policies = env.served_starrocks_policies().await;
    let clearance = egret_policy::COMPILER_CLEARANCE_PREFIX;
    let c = &env.catalog;
    for name in [
        format!("{clearance}{a}-{c}.sales__r1.orders.*"),
        format!("{clearance}{}-mask-{c}.sales__r1.orders.email", a.min(b)),
        format!("{clearance}{a}-mask-{c}.sales__r1.orders.id"),
    ] {
        assert!(policies.contains(&name), "{name} not in {policies:?}");
    }
    assert!(
        policies.iter().all(|p| !p.contains(".sales.orders.")),
        "{policies:?}"
    );
    let tags = env
        .ranger_get(format!(
            "/tags/download/{}?lastKnownVersion=-1",
            env.trino_name
        ))
        .await;
    let first = |r: &Value, level: &str| {
        r["resourceElements"][level]["values"][0]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let mut trino: Vec<(String, String, String)> = tags["serviceResources"]
        .as_array()
        .expect("serviceResources")
        .iter()
        .map(|r| (first(r, "schema"), first(r, "table"), first(r, "column")))
        .collect();
    trino.sort();
    assert!(
        trino.contains(&("sales__r1".into(), "orders".into(), String::new()))
            && trino.contains(&("sales__r1".into(), "orders".into(), "email".into())),
        "{trino:?}"
    );
    assert!(trino.iter().all(|(s, _, _)| s != "sales"), "{trino:?}");
}

/// C18: source rows are matched folded; the copies take the request's
/// destination spelling.
#[tokio::test]
async fn a_rename_into_a_name_spelled_differently_writes_the_destination_spelling() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let a = env.new_gated_tag().await;
    sqlx::query(
        "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
         column_name) VALUES ($1,$2,'Sales','Orders','Email')",
    )
    .bind(a)
    .bind(env.warehouse_id)
    .execute(&env.db.pool)
    .await
    .expect("assign");
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.rows().await, vec![row(a, "orders_v2", "Email")]);
}

/// C10: a case-only rename changes no name any engine matches: no lock, no
/// row written, no tag version bumped.
#[tokio::test]
async fn a_case_only_rename_is_not_held() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let _plugins = env.start_plugins().await;
    let (rows, tag_version) = (env.rows().await, env.tag_version().await);
    let _held = env.hold_name("orders").await;

    let (status, body) = env.rename("orders", "Orders").await;
    let message = body["error"]["message"].as_str().unwrap_or("");
    assert!(!message.starts_with("egret refused"), "{status} {body}");
    assert_eq!(env.rows().await, rows);
    // No move bumped the tag version. #755's own after-commit recompile still
    // runs (the StarRocks policies are spelled as the catalog spells the
    // table), so the StarRocks policy version may move.
    assert_eq!(env.tag_version().await, tag_version);
}

/// R1: a source that carries no row is not held: nothing copied, no version
/// bumped.
#[tokio::test]
async fn an_unclassified_rename_is_not_held() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let versions = env.versions().await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert!(env.rows().await.is_empty());
    assert_eq!(env.versions().await, versions);
}

/// C9: a view sent to the TABLE rename endpoint is not moved here (its rows
/// move with the view hold); lakekeeper answers it.
#[tokio::test]
async fn a_view_sent_to_the_table_rename_endpoint_is_not_moved() {
    let Some(env) = env().await else { return };
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/views",
            Some(json!({
                "name": "v",
                "schema": schema(0, &[(1, "id")]),
                "view-version": {
                    "version-id": 1, "schema-id": 0,
                    "timestamp-ms": 1_700_000_000_000_i64,
                    "summary": {"engine-name": "trino"},
                    "default-namespace": ["sales"],
                    "representations": [{"type": "sql", "sql": "SELECT 1 AS id", "dialect": "trino"}]
                },
                "properties": {}
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create view: {body}");
    let a = env.classify_column("v", "id").await;
    let versions = env.versions().await;

    let (status, body) = env.rename("v", "v2").await;
    let message = body["error"]["message"].as_str().unwrap_or("");
    assert!(!message.starts_with("egret refused"), "{status} {body}");
    assert_eq!(env.rows().await, vec![row(a, "v", "id")]);
    assert_eq!(env.versions().await, versions);
}

/// C17: a name held by another change refuses the rename at once.
#[tokio::test]
async fn a_held_name_refuses_a_second_rename_at_once() {
    // "At once" = without waiting on an engine: a wait would end at the deadline with a different
    // answer (checked below), so the bound is a fraction of a generous deadline, not 1 s.
    let Some(env) = env_with_limit(LIMIT * 6).await else {
        return;
    };
    env.classified_orders().await;
    let _held = env.hold_name("orders_v2").await;
    let started = Instant::now();
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("being held"),
        "{body}"
    );
    assert!(started.elapsed() < LIMIT * 3, "{:?}", started.elapsed());
    assert!(env.source("orders").await.is_some(), "not renamed");
}

/// C7: a column add on another whole-table-classified table of the warehouse,
/// sent while a rename waits, waits for the rename's profile locks: it reaches
/// lakekeeper only after the rename's after-commit step removed the old rows.
#[tokio::test]
async fn a_held_rename_and_a_column_add_on_the_same_profile_run_one_after_the_other() {
    // The deadline is not under test here. This test waits on the slowest plugin (one poll per
    // `POLL * 5`) while a column add queues behind the rename, so the 5 s deadline is only met on
    // an idle machine: under load the rename is refused with 409 "engines did not confirm ...
    // within 5 s" (seen on CI; reproduced 3 of 3 with three copies of this binary at once). A
    // rename ends as soon as the plugins confirm, so a longer deadline costs nothing when it passes.
    let Some(env) = env_with_limit(LIMIT * 6).await else {
        return;
    };
    let env = Arc::new(env);
    env.classified_orders().await;
    env.create_table("events", &[(1, "id")]).await;
    env.classify_table("events").await;
    let trino = env.start_trino_plugin();
    // Slow, so the rename waits long enough for the column add to arrive.
    let starrocks = env.start_starrocks_plugin(POLL * 5);
    trino.polled().await;
    starrocks.polled().await;

    let rename = {
        let env = env.clone();
        tokio::spawn(async move { env.rename("orders", "orders_v2").await })
    };
    // The copy has committed once the new name carries rows.
    for _ in 0..200 {
        if env.rows().await.iter().any(|r| r.2 == "orders_v2") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!rename.is_finished(), "the rename is still held");
    env.probe_reach("namespaces/sales/tables/events");
    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/events",
            Some(schema_commit(schema(1, &[(1, "id"), (2, "kind")]))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "column add: {body}");
    let (status, body) = rename.await.expect("rename");
    assert!(status.is_success(), "rename: {status} {body}");
    let reached = env.reached();
    assert_eq!(
        reached.tables,
        vec!["events", "orders_v2"],
        "the column add reached lakekeeper after the rename finished"
    );
}

// ── Task 6: a column rename follows by field id (R3, C12) ──

impl Env {
    /// Trino's `ALTER TABLE … RENAME COLUMN`: a new schema with the same field
    /// ids, made current.
    async fn commit_schema(
        &self,
        table: &str,
        id: i64,
        fields: &[(i64, &str)],
    ) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("namespaces/sales/tables/{table}"),
            Some(schema_commit(schema(id, fields))),
        )
        .await
    }

    /// The policies the StarRocks profile held when the armed request reached
    /// lakekeeper ([`OnReach`]).
    fn arm_policies_at_reach(&self, what: &str) {
        *self.on_reach.lock().unwrap() = Some((
            format!("POST /{}/{what}", self.prefix),
            self.profile_id,
            None,
        ));
    }

    fn policies_at_reach(&self) -> Vec<String> {
        let (policies, _) = self
            .on_reach
            .lock()
            .unwrap()
            .take()
            .and_then(|(_, _, seen)| seen)
            .expect("the observer saw the request reach lakekeeper");
        policies
            .as_array()
            .expect("policies")
            .iter()
            .map(|p| p[0].as_str().expect("name").to_string())
            .collect()
    }
}

/// R3: a renamed column keeps its classification, on Trino before the commit.
/// The old name keeps it too: older snapshots of the table still have it.
#[tokio::test]
async fn a_renamed_column_keeps_its_classification() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let (trino, _starrocks) = env.start_plugins().await;
    env.probe_reach("namespaces/sales/tables/orders");

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(a, "orders", ""),
            row(b, "orders", "email"),
            row(b, "orders", "mail"),
        ])
    );
    let served = env.served_trino_resources().await;
    for column in ["mail", "email"] {
        assert!(
            served.contains(&("orders".into(), column.into())),
            "{column}: {served:?}"
        );
    }
    let reached = env.reached();
    assert!(trino.report_of(reached.tag_version).await < reached.at);
}

/// C12: a whole-table classification names its StarRocks masks per column,
/// so a column rename is held until StarRocks serves the new name's mask;
/// while held both names are masked, after it only the new one.
#[tokio::test]
async fn a_column_rename_on_a_whole_table_classification_waits_for_starrocks() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let a = env.classify_table("orders").await;
    env.recompile_all().await;
    let trino = env.start_trino_plugin();
    let starrocks = env.start_starrocks_plugin(POLL * 5);
    trino.polled().await;
    starrocks.polled().await;
    env.probe_reach("namespaces/sales/tables/orders");
    env.arm_policies_at_reach("namespaces/sales/tables/orders");

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reached = env.reached();
    assert!(starrocks.report_of(reached.policy_version).await < reached.at);
    let prefix = format!(
        "{}{a}-mask-{}.sales.orders.",
        egret_policy::COMPILER_CLEARANCE_PREFIX,
        env.catalog
    );
    let at_reach = env.policies_at_reach();
    for column in ["mail", "email"] {
        assert!(
            at_reach.contains(&format!("{prefix}{column}")),
            "{column} at reach: {at_reach:?}"
        );
    }
    assert_eq!(env.masked_columns(a, "orders").await, vec!["id", "mail"]);
}

/// R3: two columns swapping names in one commit: each name carries both
/// classifications, as swapped columns carry both sets of path rules.
#[tokio::test]
async fn swapped_column_names_carry_both_classifications() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "a"), (3, "b")])
        .await;
    let b_tag = env.classify_column("orders", "a").await;
    let c_tag = env.classify_column("orders", "b").await;
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "b"), (3, "a")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(b_tag, "orders", "a"),
            row(b_tag, "orders", "b"),
            row(c_tag, "orders", "a"),
            row(c_tag, "orders", "b"),
        ])
    );
}

/// R3: a multi-table commit moves each table's renamed columns.
#[tokio::test]
async fn a_multi_table_commit_moves_each_tables_renamed_columns() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    env.create_table("events", &[(1, "id"), (2, "kind")]).await;
    let b = env.classify_column("orders", "email").await;
    let k = env.classify_column("events", "kind").await;
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    let change = |table: &str, fields: &[(i64, &str)]| {
        json!({
            "identifier": {"namespace": ["sales"], "name": table},
            "requirements": [],
            "updates": [
                {"action": "add-schema", "schema": schema(1, fields)},
                {"action": "set-current-schema", "schema-id": -1}
            ]
        })
    };
    let (status, body) = env
        .call(
            "POST",
            "transactions/commit",
            Some(json!({"table-changes": [
                change("orders", &[(1, "id"), (2, "mail")]),
                change("events", &[(1, "id"), (2, "type")]),
            ]})),
        )
        .await;
    assert!(status.is_success(), "commit: {status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(b, "orders", "email"),
            row(b, "orders", "mail"),
            row(k, "events", "kind"),
            row(k, "events", "type"),
        ])
    );
}

/// R3: a dropped column's rows stay dormant on its name; nothing is held.
#[tokio::test]
async fn a_dropped_column_keeps_its_rows_dormant() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let _plugins = env.start_plugins().await;
    let tag_version = env.tag_version().await;
    let _held = env.hold_name("orders").await;

    let (status, body) = env.commit_schema("orders", 1, &[(1, "id")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders", ""), row(b, "orders", "email")])
    );
    assert_eq!(env.tag_version().await, tag_version);
}

/// C12: a commit that changes no schema takes no lock and writes nothing
/// (#755's `a_commit_on_an_unclassified_table_runs_no_compile`, extended).
#[tokio::test]
async fn an_append_is_not_held() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let (rows, versions) = (env.rows().await, env.versions().await);
    let _held = env.hold_name("orders").await;

    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/tables/orders",
            Some(json!({"requirements": [], "updates": [
                {"action": "set-properties", "updates": {"owner": "x"}}
            ]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env.rows().await, rows);
    assert_eq!(env.versions().await, versions);
}

/// C12: a column add that renames nothing takes #755's path: no copy, no
/// name lock, and the new column is masked after the commit.
#[tokio::test]
async fn a_column_add_without_a_rename_takes_the_755_path() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let a = env.classify_table("orders").await;
    let (rows, tag_version) = (env.rows().await, env.tag_version().await);
    let _held = env.hold_name("orders").await;

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "email"), (3, "phone")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env.rows().await, rows);
    assert_eq!(env.tag_version().await, tag_version);
    assert_eq!(
        env.masked_columns(a, "orders").await,
        vec!["email", "id", "phone"]
    );
}

// ── Task 7: governance events by the real caller (C6, C6a, R7) ──

impl Env {
    /// A catalog client of the warehouse named `name`, returning
    /// `(id, client_id)`.
    async fn catalog_client(&self, name: &str) -> (Uuid, String) {
        let pool = &self.db.pool;
        let workspace: Uuid =
            sqlx::query_scalar("SELECT workspace_id FROM catalog.warehouses WHERE id = $1")
                .bind(self.warehouse_id)
                .fetch_one(pool)
                .await
                .expect("workspace");
        let role: Uuid = sqlx::query_scalar(
            "INSERT INTO catalog.catalog_roles (warehouse_id, name, consumer_type) \
             VALUES ($1, $2, 'engine') RETURNING id",
        )
        .bind(self.warehouse_id)
        .bind(unique("th-role"))
        .fetch_one(pool)
        .await
        .expect("catalog role");
        let client_id = unique(name);
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO catalog.catalog_clients (name, consumer_type, workspace_id, \
             warehouse_id, catalog_role_id, client_id, client_secret_hash) \
             VALUES ($1, 'engine', $2, $3, $4, $5, 'x') RETURNING id",
        )
        .bind(name)
        .bind(workspace)
        .bind(self.warehouse_id)
        .bind(role)
        .bind(&client_id)
        .fetch_one(pool)
        .await
        .expect("catalog client");
        (id, client_id)
    }

    /// `(actor_user_id, detail)` of every `tag:move` event on `sales.{table}`.
    async fn move_events(&self, table: &str) -> Vec<(Option<Uuid>, Value)> {
        sqlx::query_as(
            "SELECT actor_user_id, detail FROM audit.audit_log \
              WHERE action = 'tag:move' AND resource_type = 'catalog' AND resource_id = $1 \
              ORDER BY id",
        )
        .bind(format!("{}:sales.{table}", self.warehouse_id))
        .fetch_all(&self.db.pool)
        .await
        .expect("events")
    }
}

/// C6, R7: a completed move records one `tag:move` event, by the catalog
/// client whose token sent the rename; `kept` lists what the new name carried
/// already (C1).
#[tokio::test]
async fn a_completed_move_records_one_tag_move_event_by_its_caller() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let c = env.new_gated_tag().await;
    env.assign(c, "orders_v2", "").await;
    env.recompile_all().await;
    let (client, client_id) = env.catalog_client("trino-main").await;
    *env.caller.lock().unwrap() = client_id.clone();
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let events = env.move_events("orders").await;
    assert_eq!(events.len(), 1, "{events:?}");
    let (actor, detail) = &events[0];
    assert_eq!(*actor, None);
    assert_eq!(
        detail["actor"],
        json!({"kind": "catalog_client", "id": client, "client_id": client_id,
               "name": "trino-main", "consumer_type": "engine"})
    );
    assert_eq!(
        detail["before"],
        json!({"schema": "sales", "table": "orders", "column": null})
    );
    assert_eq!(
        detail["after"],
        json!({"schema": "sales", "table": "orders_v2", "column": null})
    );
    assert_eq!(detail["rows"], json!(2));
    assert_eq!(detail["trigger"], json!("iceberg_rename"));
    let mut tags: Vec<String> = detail["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect();
    tags.sort();
    let mut want = vec![a.to_string(), b.to_string()];
    want.sort();
    assert_eq!(tags, want);
    let kept = detail["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["tag"]["id"], json!(c));
}

/// C6a: a client deleted since keeps its `client_id`; its id and name are
/// unknown.
#[tokio::test]
async fn a_move_by_a_deleted_client_keeps_its_client_id() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let (client, client_id) = env.catalog_client("trino-main").await;
    sqlx::query("DELETE FROM catalog.catalog_clients WHERE id = $1")
        .bind(client)
        .execute(&env.db.pool)
        .await
        .expect("delete client");
    *env.caller.lock().unwrap() = client_id.clone();
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let events = env.move_events("orders").await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].1["actor"],
        json!({"kind": "catalog_client", "id": null, "client_id": client_id,
               "name": null, "consumer_type": null})
    );
}

/// C6a: with no guard (no caller known) the move is egret's: no actor.
#[tokio::test]
async fn a_move_with_no_guard_is_by_egret() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = send(
        &env.unguarded,
        &env.prefix,
        "POST",
        "tables/rename",
        Some(json!({
            "source": {"namespace": ["sales"], "name": "orders"},
            "destination": {"namespace": ["sales"], "name": "orders_v2"},
        })),
    )
    .await;
    assert!(status.is_success(), "rename: {status} {body}");
    let events = env.move_events("orders").await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, None);
    assert!(events[0].1.get("actor").is_none(), "{:?}", events[0].1);
}

/// C6: a refused or undone move records nothing.
#[tokio::test]
async fn a_refused_or_undone_move_records_nothing() {
    let Some(env) = env().await else { return };
    env.classified_orders().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env
        .rename_across((&["sales"], "orders"), (&["sales", "eu"], "orders"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    env.create_table("orders_v2", &[(1, "id")]).await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(!status.is_success(), "{status} {body}");
    assert!(env.move_events("orders").await.is_empty());
}

// ── Task 8: drops (R2, R9, C13) ──

impl Env {
    /// Record `columns` and a computed lineage reading `bases` for the view
    /// `{schema}.{name}` of the env's catalog, with the view's derived rows.
    async fn lineage_view(
        &self,
        schema: &str,
        name: &str,
        bases: &[(&str, &str)],
        columns: &[&str],
    ) -> egret_perm_compile::lineage::ViewRef {
        let view = egret_perm_compile::lineage::ViewRef {
            catalog: self.catalog.clone(),
            schema: schema.into(),
            name: name.into(),
        };
        let tables: std::collections::BTreeSet<egret_perm_compile::lineage::LineageTable> = bases
            .iter()
            .map(|(s, t)| (self.catalog.clone(), s.to_string(), t.to_string()))
            .collect();
        let columns: Vec<String> = columns.iter().map(|c| c.to_string()).collect();
        let mut tx = self.db.pool.begin().await.expect("begin");
        egret_perm_compile::lineage::write_lineage(&mut tx, &view, &tables)
            .await
            .expect("lineage");
        egret_perm_compile::lineage::set_view_columns(&mut tx, &view, Some(&columns))
            .await
            .expect("columns");
        egret_perm_compile::retag_view_in_tx(&mut tx, &view)
            .await
            .expect("derive");
        tx.commit().await.expect("commit");
        view
    }

    /// Every classification row of the warehouse in any spelling of `schema`.
    async fn rows_in(&self, schema: &str) -> Vec<Row> {
        sqlx::query_as(
            "SELECT tag_id, schema_name, table_name, column_name FROM catalog_tag_assignments \
              WHERE warehouse_id = $1 AND lower(schema_name) = lower($2) ORDER BY 1, 2, 3, 4",
        )
        .bind(self.warehouse_id)
        .bind(schema)
        .fetch_all(&self.db.pool)
        .await
        .expect("rows")
    }
}

/// C13: a recursive namespace drop (which cannot be undropped) deletes every
/// classification row under it in any spelling, the lineage of its views,
/// and the rows its tables gave views elsewhere; one `tag:purge` event, by
/// the caller.
#[tokio::test]
async fn a_recursive_namespace_drop_deletes_its_classifications() {
    let Some(env) = env().await else { return };
    let (a, _) = env.classified_orders().await;
    env.create_table("events", &[(1, "id")]).await;
    env.classify_table("events").await;
    let shouting = env.new_gated_tag().await;
    sqlx::query(
        "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
         column_name) VALUES ($1,$2,'SALES','Events','')",
    )
    .bind(shouting)
    .bind(env.warehouse_id)
    .execute(&env.db.pool)
    .await
    .expect("assign");
    let in_sales = env
        .lineage_view("sales", "v_orders", &[("sales", "orders")], &["id"])
        .await;
    let elsewhere = env
        .lineage_view("other", "v_orders", &[("sales", "orders")], &["id"])
        .await;
    assert!(
        env.rows()
            .await
            .contains(&(a, "other".into(), "v_orders".into(), "id".into())),
        "the view elsewhere carries the base's classification"
    );
    let (client, client_id) = env.catalog_client("spark-etl").await;
    *env.caller.lock().unwrap() = client_id.clone();
    let tag_version = env.tag_version().await;

    let (status, body) = env
        .call("DELETE", "namespaces/sales?recursive=true", None)
        .await;
    assert!(status.is_success(), "drop namespace: {status} {body}");
    assert!(
        env.rows_in("sales").await.is_empty(),
        "{:?}",
        env.rows_in("sales").await
    );
    assert!(
        env.rows_in("other").await.is_empty(),
        "the view elsewhere is re-tagged"
    );
    let mut conn = env.db.pool.acquire().await.unwrap();
    assert_eq!(
        egret_perm_compile::lineage::recorded_lineage(&mut conn, &in_sales)
            .await
            .unwrap(),
        egret_perm_compile::lineage::RecordedLineage::Missing
    );
    assert_ne!(
        egret_perm_compile::lineage::recorded_lineage(&mut conn, &elsewhere)
            .await
            .unwrap(),
        egret_perm_compile::lineage::RecordedLineage::Missing,
        "a view elsewhere keeps its lineage"
    );
    let events: Vec<Value> = sqlx::query_scalar(
        "SELECT detail FROM audit.audit_log WHERE action = 'tag:purge' AND resource_id = $1",
    )
    .bind(format!("{}:sales", env.warehouse_id))
    .fetch_all(&env.db.pool)
    .await
    .expect("events");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["actor"]["id"], json!(client));
    // orders (A, B on email), events, Events in another spelling, and the
    // sales view's derived rows (A, B on `id`).
    assert_eq!(events[0]["rows"], json!(6));
    assert_eq!(events[0]["views"], json!(1));
    assert!(env.tag_version().await > tag_version);
}

/// R9: a plain namespace drop removes only an empty namespace; a row placed
/// on it beforehand stays (the stale-row report shows it).
#[tokio::test]
async fn a_plain_namespace_drop_keeps_rows() {
    let Some(env) = env().await else { return };
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces",
            Some(json!({"namespace": ["empty_ns"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let a = env.new_gated_tag().await;
    sqlx::query(
        "INSERT INTO catalog_tag_assignments (tag_id, warehouse_id, schema_name, table_name, \
         column_name) VALUES ($1,$2,'empty_ns','later','')",
    )
    .bind(a)
    .bind(env.warehouse_id)
    .execute(&env.db.pool)
    .await
    .expect("assign");

    let (status, body) = env.call("DELETE", "namespaces/empty_ns", None).await;
    assert!(status.is_success(), "drop: {status} {body}");
    assert_eq!(env.rows_in("empty_ns").await.len(), 1);
}

/// R9, E35: lakekeeper refuses a plain drop of a namespace that still holds a
/// soft-deleted table, so a plain drop never removes a dropped table's rows.
/// If this ever passes the drop, R9's purge must be built.
#[tokio::test]
async fn a_plain_drop_of_a_namespace_with_a_dropped_table_is_refused() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    env.soft_drop("orders").await;

    let (status, body) = env.call("DELETE", "namespaces/sales", None).await;
    assert!(!status.is_success(), "{status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders", ""), row(b, "orders", "email")])
    );
}

/// R2: a dropped table keeps its rows; an undrop brings its classifications
/// back on both engines.
#[tokio::test]
async fn a_dropped_table_keeps_its_rows_and_an_undrop_restores_them() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let id = env.soft_drop("orders").await;
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders", ""), row(b, "orders", "email")])
    );

    env.undrop(id).await.expect("undrop");
    let served = env.served_trino_resources().await;
    assert!(
        served.contains(&("orders".into(), String::new())),
        "{served:?}"
    );
    assert!(
        served.contains(&("orders".into(), "email".into())),
        "{served:?}"
    );
    let policies = env.served_starrocks_policies().await;
    let mask = format!(
        "{}{a}-mask-{}.sales.orders.id",
        egret_policy::COMPILER_CLEARANCE_PREFIX,
        env.catalog
    );
    assert!(policies.contains(&mask), "{policies:?}");
}

// ── Task 9: the stale-row report's table states (C14) ──

impl Env {
    async fn states(
        &self,
        keys: &[(&str, &str)],
    ) -> Vec<egret_perm_compile::table_columns::TableState> {
        let keys: Vec<egret_perm_compile::table_columns::TableKey> = keys
            .iter()
            .map(|(s, t)| egret_perm_compile::table_columns::TableKey {
                warehouse_id: self.warehouse_id,
                schema: s.to_string(),
                table: t.to_string(),
            })
            .collect();
        let mut conn = self.db.pool.acquire().await.expect("acquire");
        egret_perm_compile::table_columns::table_states_via(&mut conn, &keys)
            .await
            .expect("table states")
    }
}

/// C14, the drift guard of the stale-row report: its states follow what
/// Lakekeeper holds, folded, through a rename and a soft drop.
#[tokio::test]
async fn table_states_follow_lakekeeper() {
    use egret_perm_compile::table_columns::TableState::{Dropped, Live, Missing};
    let Some(env) = env().await else { return };
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/tables",
            Some(json!({"name": "orders", "schema": schema(0, &[(1, "id")])})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create: {body}");
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/views",
            Some(json!({
                "name": "v_orders",
                "schema": schema(0, &[(1, "id")]),
                "view-version": {
                    "version-id": 1, "schema-id": 0,
                    "timestamp-ms": 1_700_000_000_000_i64,
                    "summary": {"engine-name": "trino"},
                    "default-namespace": ["sales"],
                    "representations": [{"type": "sql", "sql": "SELECT 1 AS id", "dialect": "trino"}]
                },
                "properties": {}
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create view: {body}");
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces",
            Some(json!({"namespace": ["sales", "eu"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "nested namespace: {body}");
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales%1Feu/tables",
            Some(json!({"name": "deep", "schema": schema(0, &[(1, "id")])})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "nested table: {body}");
    assert_eq!(
        env.states(&[
            ("sales", "orders"),
            ("SALES", "Orders"),
            ("sales", "v_orders"),
            ("sales", "ghost"),
            ("eu", "deep"),
            ("sales", "deep"),
        ])
        .await,
        vec![Live, Live, Live, Missing, Missing, Missing]
    );

    let (status, body) = env
        .call_raw(
            "POST",
            "tables/rename",
            Some(json!({
                "source": {"namespace": ["sales"], "name": "orders"},
                "destination": {"namespace": ["sales"], "name": "orders_v2"},
            })),
        )
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.states(&[("sales", "orders"), ("sales", "orders_v2")])
            .await,
        vec![Missing, Live]
    );

    set_delete_profile(env.state.clone(), SYSTEM_USER, &env.prefix, Some(3600))
        .await
        .expect("soft delete profile");
    let (status, body) = env
        .call_raw("DELETE", "namespaces/sales/tables/orders_v2", None)
        .await;
    assert!(status.is_success(), "drop: {status} {body}");
    assert_eq!(env.states(&[("sales", "orders_v2")]).await, vec![Dropped]);
}

// ── Task 10: columns that are not in their table (R8) ──

impl Env {
    async fn missing_columns(
        &self,
        table: &str,
        columns: &[&str],
    ) -> Vec<(String, Option<String>)> {
        let key = egret_perm_compile::table_columns::TableKey {
            warehouse_id: self.warehouse_id,
            schema: "sales".into(),
            table: table.into(),
        };
        let columns: Vec<String> = columns.iter().map(|c| c.to_string()).collect();
        let mut conn = self.db.pool.acquire().await.expect("acquire");
        egret_perm_compile::table_columns::missing_columns_via(&mut conn, &[(key, columns)])
            .await
            .expect("missing columns")
            .into_iter()
            .map(|m| (m.column, m.renamed_to))
            .collect()
    }
}

/// R8, the drift guard of the missing-columns report: a classified column the
/// current schema lacks is missing, with the field that last carried its name
/// as the rename candidate when that field is still there.
#[tokio::test]
async fn missing_columns_follow_the_schema_history() {
    let Some(env) = env().await else { return };
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/tables",
            Some(json!({
                "name": "orders",
                "schema": schema(0, &[(1, "id"), (2, "email"), (3, "region")]),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create: {body}");
    for (id, fields) in [
        (1, vec![(1, "id"), (2, "mail"), (3, "region")]),
        (2, vec![(1, "id"), (2, "mail")]),
    ] {
        let (status, body) = env
            .call_raw(
                "POST",
                "namespaces/sales/tables/orders",
                Some(schema_commit(schema(id, &fields))),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "schema {id}: {body}");
    }
    assert_eq!(
        env.missing_columns("orders", &["email", "region", "ghost", "ID"])
            .await,
        vec![
            ("email".to_string(), Some("mail".to_string())),
            ("region".to_string(), None),
            ("ghost".to_string(), None),
        ]
    );

    // A new `region` (field 4), renamed to `area`: the newest field that
    // carried the name is the candidate, a suggestion a steward confirms.
    for (id, fields) in [
        (3, vec![(1, "id"), (2, "mail"), (4, "region")]),
        (4, vec![(1, "id"), (2, "mail"), (4, "area")]),
    ] {
        let (status, body) = env
            .call_raw(
                "POST",
                "namespaces/sales/tables/orders",
                Some(schema_commit(schema(id, &fields))),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "schema {id}: {body}");
    }
    assert_eq!(
        env.missing_columns("orders", &["region"]).await,
        vec![("region".to_string(), Some("area".to_string()))]
    );
}

// ── Review fix 1: a soft-deleted twin keeps the source name's rows ──

/// Review finding 1: `orders` dropped (soft) and created again share the
/// name's rows. Renaming the live one away copies them; it does not take them
/// from the dropped one, which an undrop brings back classified on both
/// engines.
#[tokio::test]
async fn a_rename_keeps_the_rows_a_dropped_twin_of_the_source_needs() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let old = env.soft_drop("orders").await;
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(a, "orders", ""),
            row(a, "orders_v2", ""),
            row(b, "orders", "email"),
            row(b, "orders_v2", "email"),
        ])
    );
    let events = env.move_events("orders").await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1["source_kept"], json!(true));

    env.undrop(old).await.expect("undrop");
    let served = env.served_trino_resources().await;
    assert!(
        served.contains(&("orders".into(), String::new())),
        "{served:?}"
    );
    assert!(
        served.contains(&("orders".into(), "email".into())),
        "{served:?}"
    );
    let deny = format!(
        "{}{a}-{}.sales.orders.*",
        egret_policy::COMPILER_CLEARANCE_PREFIX,
        env.catalog
    );
    assert!(env.served_starrocks_policies().await.contains(&deny));
}

/// Review finding 1, column variant: a column renamed on the live table keeps
/// its old row while a dropped twin of the table (which still has the column)
/// can come back.
#[tokio::test]
async fn a_column_rename_keeps_the_rows_a_dropped_twin_needs() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    env.soft_drop("orders").await;
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(a, "orders", ""),
            row(b, "orders", "email"),
            row(b, "orders", "mail"),
        ])
    );
}

// ── Review fix 2: catalog-tag writes during a hold ──

/// Review finding 2: a classification write on a table whose rename is held
/// is refused (409, `table_change_held`) instead of landing on the name the
/// move is about to leave; in any spelling of the name. Once the rename has
/// finished, the write goes through.
#[tokio::test]
async fn a_catalog_tag_write_during_a_held_rename_is_refused() {
    let Some(env) = env().await else { return };
    let env = Arc::new(env);
    env.classified_orders().await;
    let pii = env.new_gated_tag().await;
    let trino = env.start_trino_plugin();
    let starrocks = env.start_starrocks_plugin(POLL * 5);
    trino.polled().await;
    starrocks.polled().await;
    let repo = egret_bi::catalog_tags::CatalogTagRepo::new(env.db.clone());

    let rename = {
        let env = env.clone();
        tokio::spawn(async move { env.rename("orders", "orders_v2").await })
    };
    for _ in 0..200 {
        if env.rows().await.iter().any(|r| r.2 == "orders_v2") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!rename.is_finished(), "the rename is still held");
    let refused = repo
        .assign_catalog(pii, env.warehouse_id, "Sales", "ORDERS", "email", None)
        .await
        .expect_err("refused while held");
    let resp = refused.into_response();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["code"], "table_change_held", "{body}");
    assert!(!env.rows().await.iter().any(|r| r.0 == pii));

    let (status, body) = rename.await.expect("rename");
    assert!(status.is_success(), "rename: {status} {body}");
    repo.assign_catalog(pii, env.warehouse_id, "sales", "orders_v2", "email", None)
        .await
        .expect("free once the rename has finished");
}

// ── Review fix 3: a held multi-table commit dry-runs its other tables ──

/// Review finding 3: one table of a multi-table commit renames a classified
/// column (so the commit is held) and another grows a whole-table
/// classification past its ceiling. The hold's compile is the dry run for
/// both: the commit is refused 409 before it lands, and neither table
/// changes.
#[tokio::test]
async fn a_held_multi_table_commit_refuses_another_tables_ceiling() {
    let Some(env) = env().await else { return };
    let (_, b) = env.classified_orders().await;
    // 1 deny + 498 masks = 499; growing to 500 columns makes it 501.
    let wide = fields(498);
    env.create_table("wide", &refs(&wide)).await;
    env.classify_table("wide").await;
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    let grown = fields(500);
    let change = |table: &str, fields: &[(i64, &str)]| {
        json!({
            "identifier": {"namespace": ["sales"], "name": table},
            "requirements": [],
            "updates": [
                {"action": "add-schema", "schema": schema(1, fields)},
                {"action": "set-current-schema", "schema-id": -1}
            ]
        })
    };
    let (status, body) = env
        .call(
            "POST",
            "transactions/commit",
            Some(json!({"table-changes": [
                change("orders", &[(1, "id"), (2, "mail")]),
                change("wide", &refs(&grown)),
            ]})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().unwrap_or("");
    assert!(message.contains("ceiling"), "{message}");
    assert_eq!(env.loaded("wide").await.len(), 498, "nothing committed");
    assert_eq!(
        env.loaded("orders").await,
        vec!["id".to_string(), "email".to_string()]
    );
    assert!(env.rows().await.contains(&row(b, "orders", "email")));
    assert!(!env.rows().await.iter().any(|r| r.3 == "mail"));
}

// ── Review fix 4: a non-2xx after the commit is not undone ──

/// Review finding 4: lakekeeper commits the rename, then the answer becomes an
/// error. The hook checks the catalog (the destination holds the source's
/// table id) and finishes the move instead of undoing it, so the renamed
/// table keeps its classifications.
#[tokio::test]
async fn an_error_after_a_committed_rename_finishes_the_move() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let _plugins = env.start_plugins().await;
    *env.fail_after_commit.lock().unwrap() = Some(format!("POST /{}/tables/rename", env.prefix));

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(
        env.source("orders_v2").await.is_some(),
        "the rename committed"
    );
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders_v2", ""), row(b, "orders_v2", "email")])
    );
    assert_eq!(env.move_events("orders").await.len(), 1);
}

/// Review finding 4, column variant: the schema commit landed, then failed.
#[tokio::test]
async fn an_error_after_a_committed_column_rename_finishes_the_move() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    let _plugins = env.start_plugins().await;
    *env.fail_after_commit.lock().unwrap() = Some(format!(
        "POST /{}/namespaces/sales/tables/orders",
        env.prefix
    ));

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(a, "orders", ""),
            row(b, "orders", "email"),
            row(b, "orders", "mail"),
        ])
    );
}

// ── Live check F1: a rename onto a dropped table's name ──

/// Live check F1: lakekeeper refuses a rename onto a name a soft-deleted table
/// holds (pinned here without egret's hook), with a misleading 404, and a
/// classified rename used to learn that only after the whole hold. egret
/// refuses it at once with a 409 that names the cause; nothing is written.
#[tokio::test]
async fn a_classified_rename_onto_a_dropped_tables_name_is_refused_at_once() {
    let Some(env) = env_with_limit(LIMIT * 6).await else {
        return;
    };
    let (a, b) = env.classified_orders().await;
    env.create_table("binned", &[(1, "id")]).await;
    env.soft_drop("binned").await;
    env.create_table("plain", &[(1, "id")]).await;
    let (status, body) = env
        .call_raw(
            "POST",
            "tables/rename",
            Some(json!({
                "source": {"namespace": ["sales"], "name": "plain"},
                "destination": {"namespace": ["sales"], "name": "binned"},
            })),
        )
        .await;
    assert!(
        !status.is_success(),
        "lakekeeper refuses it: {status} {body}"
    );
    let tag_version = env.tag_version().await;

    let started = Instant::now();
    let (status, body) = env.rename("orders", "binned").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(started.elapsed() < LIMIT * 3, "{:?}", started.elapsed());
    let message = body["error"]["message"].as_str().unwrap_or("");
    assert!(message.contains("recycle bin"), "{message}");
    assert!(message.ends_with(". Nothing was renamed."), "{message}");
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders", ""), row(b, "orders", "email")])
    );
    assert_eq!(env.tag_version().await, tag_version);
}

// ── Review fix 9: LOW-list tests ──

/// Review finding 7 (documented, over-tag): one commit drops field 3 (`b`) and
/// renames field 2 (`a`) to `b`. `a`'s rows follow field 2 to `b`; `b`'s rows
/// stay on the name `b` (R3 keeps a dropped field's rows dormant, by name), so
/// field 2 now carries both. Over-tags, never under-tags.
#[tokio::test]
async fn a_column_renamed_onto_a_dropped_fields_name_carries_both() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "a"), (3, "b")])
        .await;
    let on_a = env.classify_column("orders", "a").await;
    let on_b = env.classify_column("orders", "b").await;
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env.commit_schema("orders", 1, &[(1, "id"), (2, "b")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![
            row(on_a, "orders", "a"),
            row(on_a, "orders", "b"),
            row(on_b, "orders", "b"),
        ])
    );
}

/// The hold's work runs uncancellable: a client that goes away mid-hold does
/// not stop the wait, the forward or `finish`. The rename lands and the rows
/// end on the new name only.
#[tokio::test]
async fn a_client_that_cancels_mid_hold_does_not_stop_the_move() {
    let Some(env) = env().await else { return };
    let env = Arc::new(env);
    let (a, b) = env.classified_orders().await;
    let trino = env.start_trino_plugin();
    let starrocks = env.start_starrocks_plugin(POLL * 5);
    trino.polled().await;
    starrocks.polled().await;

    let rename = {
        let env = env.clone();
        tokio::spawn(async move { env.rename("orders", "orders_v2").await })
    };
    for _ in 0..200 {
        if env.rows().await.iter().any(|r| r.2 == "orders_v2") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!rename.is_finished(), "the rename is still held");
    rename.abort();

    let moved = sorted(vec![row(a, "orders_v2", ""), row(b, "orders_v2", "email")]);
    for _ in 0..100 {
        if env.rows().await == moved {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(env.rows().await, moved);
    assert!(env.source("orders_v2").await.is_some(), "the rename landed");
}

// ── Grants follow a rename, Task 6: restrictions copied before the commit ──

impl Env {
    async fn catalog_id(&self) -> Uuid {
        sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
            .bind(&self.catalog)
            .fetch_one(&self.db.pool)
            .await
            .expect("catalog id")
    }

    /// A grant on `levels` under the catalog, to `users`.
    async fn perm_grant(
        &self,
        effect: egret_perm::Effect,
        levels: &[&str],
        users: &[&str],
    ) -> Uuid {
        let at = |i: usize| levels.get(i).map(|s| s.to_string());
        egret_perm::PermStore::new(self.db.pool.clone())
            .create_grant(&egret_perm::Grant {
                id: Uuid::nil(),
                effect,
                actions: vec![egret_perm::Action::Read],
                scope: egret_perm::Scope {
                    catalog_id: self.catalog_id().await,
                    schema: at(0),
                    table: at(1),
                    column: at(2),
                },
                principals: egret_perm::PrincipalSet {
                    include: users
                        .iter()
                        .map(|u| egret_perm::Principal {
                            kind: egret_perm::PrincipalKind::User,
                            r#ref: u.to_string(),
                        })
                        .collect(),
                    exclude: Vec::new(),
                },
                origin: egret_perm::GrantOrigin::Explicit,
            })
            .await
            .expect("grant")
    }

    /// A path rule on `levels`, exempting nobody.
    async fn perm_rule(&self, kind: egret_perm::RuleKind, levels: &[&str]) -> Uuid {
        let at = |i: usize| levels.get(i).map(|s| s.to_string());
        egret_perm::PermStore::new(self.db.pool.clone())
            .create_rule(&egret_perm::Rule {
                id: Uuid::nil(),
                name: unique("th-rule"),
                kind,
                selector: egret_perm::Selector::Path(egret_perm::Scope {
                    catalog_id: self.catalog_id().await,
                    schema: at(0),
                    table: at(1),
                    column: at(2),
                }),
                exempt: egret_perm::PrincipalSet::default(),
            })
            .await
            .expect("rule")
    }

    async fn perm(&self) -> Vec<(String, String, String, String)> {
        perm_rows(&self.db, self.warehouse_id).await
    }

    /// `orders(id, email)`, readable to `u` and `v` everywhere in the
    /// catalog; `u` denied `sales.orders`, `email` hash-masked and `orders`
    /// filtered to `region = 'eu'`: `(deny, mask, filter)`. Compiled into
    /// every bound profile.
    async fn restricted_orders(&self) -> (Uuid, Uuid, Uuid) {
        self.create_table("orders", &[(1, "id"), (2, "email")])
            .await;
        self.perm_grant(egret_perm::Effect::Allow, &[], &["u", "v"])
            .await;
        let deny = self
            .perm_grant(egret_perm::Effect::Deny, &["sales", "orders"], &["u"])
            .await;
        let mask = self
            .perm_rule(
                egret_perm::RuleKind::Mask {
                    mask_type: "MASK_HASH".into(),
                    value_expr: None,
                },
                &["sales", "orders", "email"],
            )
            .await;
        let filter = self
            .perm_rule(
                egret_perm::RuleKind::RowFilter {
                    filter_expr: "region = 'eu'".into(),
                },
                &["sales", "orders"],
            )
            .await;
        self.recompile_all().await;
        (deny, mask, filter)
    }

    fn column(
        &self,
        table: &'static str,
        column: &'static str,
        schema_level: &'static str,
    ) -> Vec<(String, String)> {
        vec![
            ("catalog".into(), self.catalog.clone()),
            (schema_level.into(), "sales".into()),
            ("table".into(), table.into()),
            ("column".into(), column.into()),
        ]
    }

    /// What `user` reading `sales.{table}.id` gets from Trino's download.
    async fn trino_reads(&self, user: &str, table: &'static str) -> bool {
        let r = self.column(table, "id", "schema");
        let r: Vec<(&str, &str)> = r.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        engine_eval::allowed(
            &engine_eval::trino_decides(&self.db, self.trino_id, user, "select", &r).await,
        )
    }

    /// What `user` reading `sales.{table}.id` gets from StarRocks' download.
    async fn starrocks_reads(&self, user: &str, table: &'static str) -> bool {
        let r = self.column(table, "id", "database");
        let r: Vec<(&str, &str)> = r.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        engine_eval::allowed(
            &engine_eval::starrocks_decides(&self.db, self.profile_id, user, "select", &r).await,
        )
    }

    /// The mask StarRocks applies to `user` reading `sales.{table}.email`.
    async fn starrocks_mask_of(&self, user: &str, table: &'static str) -> Option<String> {
        let r = self.column(table, "email", "database");
        let r: Vec<(&str, &str)> = r.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        engine_eval::mask_type(
            &engine_eval::starrocks_mask(&self.db, self.profile_id, user, &r).await,
        )
    }

    /// The row filter StarRocks applies to `user` reading `sales.{table}`.
    async fn starrocks_filter_of(&self, user: &str, table: &'static str) -> Option<String> {
        let r = self.column(table, "id", "database");
        let r: Vec<(&str, &str)> = r[..3]
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        match engine_eval::starrocks_row_filter(&self.db, self.profile_id, user, &r).await {
            egret_ranger_eval::eval::RowFilterDecision::Filtered(f) => Some(f.filter_expr),
            egret_ranger_eval::eval::RowFilterDecision::NoFilter => None,
            other => panic!("undecidable row filter: {other:?}"),
        }
    }
}

fn perm_row(kind: &str, what: &str, table: &str, column: &str) -> (String, String, String, String) {
    (kind.into(), what.into(), table.into(), column.into())
}

/// G2, D1: a rename copies the deny, the path mask and the path row filter to
/// the new name before the commit and keeps the originals; both engines'
/// downloads restrict both names.
#[tokio::test]
async fn a_renamed_table_keeps_its_restrictions_on_both_names() {
    let Some(env) = env().await else { return };
    let (deny, mask, filter) = env.restricted_orders().await;
    let _plugins = env.start_plugins().await;
    let before = {
        let mut conn = env.db.pool.acquire().await.expect("acquire");
        (
            egret_perm::get_grant_via(&mut conn, deny)
                .await
                .expect("deny"),
            egret_perm::get_rule_via(&mut conn, mask)
                .await
                .expect("mask"),
            egret_perm::get_rule_via(&mut conn, filter)
                .await
                .expect("filter"),
        )
    };

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.perm().await,
        vec![
            perm_row("grant", "allow", "", ""),
            perm_row("grant", "deny", "orders", ""),
            perm_row("grant", "deny", "orders_v2", ""),
            perm_row("rule", "mask", "orders", "email"),
            perm_row("rule", "mask", "orders_v2", "email"),
            perm_row("rule", "row_filter", "orders", ""),
            perm_row("rule", "row_filter", "orders_v2", ""),
        ]
    );
    let after = {
        let mut conn = env.db.pool.acquire().await.expect("acquire");
        (
            egret_perm::get_grant_via(&mut conn, deny)
                .await
                .expect("deny"),
            egret_perm::get_rule_via(&mut conn, mask)
                .await
                .expect("mask"),
            egret_perm::get_rule_via(&mut conn, filter)
                .await
                .expect("filter"),
        )
    };
    assert_eq!(after, before, "the originals keep their ids and bodies");
    for table in ["orders", "orders_v2"] {
        assert!(
            !env.trino_reads("u", table).await,
            "Trino lets u read {table}"
        );
        assert!(
            env.trino_reads("v", table).await,
            "Trino refuses v on {table}"
        );
        assert!(
            !env.starrocks_reads("u", table).await,
            "StarRocks lets u read {table}"
        );
        assert_eq!(
            env.starrocks_mask_of("v", table).await.as_deref(),
            Some("MASK_HASH"),
            "{table}"
        );
        assert_eq!(
            env.starrocks_filter_of("v", table).await.as_deref(),
            Some("region = 'eu'"),
            "{table}"
        );
    }
}

/// D6: the rename reaches lakekeeper only once the copies exist and the Trino
/// plugin has reported the policy version the copy left.
#[tokio::test]
async fn the_rename_reaches_lakekeeper_only_after_trino_serves_the_copied_restrictions() {
    let Some(env) = env().await else { return };
    env.restricted_orders().await;
    // Five times slower than StarRocks: a rename that waited for StarRocks
    // alone reaches lakekeeper before Trino reports.
    let trino = plugins::start_trino(env.policy.clone(), env.trino_name.clone(), POLL * 5);
    let starrocks = env.start_starrocks_plugin(POLL);
    trino.polled().await;
    starrocks.polled().await;
    env.probe_reach("tables/rename");

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let reached = env.reached();
    assert!(
        reached
            .perm
            .contains(&perm_row("grant", "deny", "orders_v2", "")),
        "{:?}",
        reached.perm
    );
    let reported = trino.policy_report_of(reached.trino_policy_version).await;
    assert!(
        reported < reached.at,
        "the Trino plugin reported the copy's policy version {} only after the rename reached \
         lakekeeper",
        reached.trino_policy_version
    );
}

/// D1: a rename lakekeeper refuses undoes the copies; the originals stay.
#[tokio::test]
async fn a_failed_rename_deletes_the_copies() {
    let Some(env) = env().await else { return };
    env.restricted_orders().await;
    env.create_table("orders_v2", &[(1, "id")]).await;
    let _plugins = env.start_plugins().await;
    let before = env.perm().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(!status.is_success(), "{status} {body}");
    assert!(
        !body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .starts_with("egret refused"),
        "lakekeeper's own answer: {body}"
    );
    assert_eq!(env.perm().await, before);
}

/// D6, #757 R5: a bound Trino whose plugin never confirms refuses the rename
/// at the deadline and undoes the copies.
#[tokio::test]
async fn a_rename_no_trino_plugin_confirms_is_refused_and_undone() {
    let Some(env) = env_with_limit(Duration::from_secs(2)).await else {
        return;
    };
    env.restricted_orders().await;
    let starrocks = env.start_starrocks_plugin(POLL);
    starrocks.polled().await;
    let before = env.perm().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.starts_with(
            "egret refused the table change: engines did not confirm the copied restrictions \
             within 2 s: "
        ),
        "{message}"
    );
    assert!(message.ends_with(". Nothing was renamed."), "{message}");
    assert_eq!(env.perm().await, before);
    assert!(env.source("orders").await.is_some(), "not renamed");
}

/// #757 interplay: a classified table with a deny moves its classifications
/// and copies its deny in one hold.
#[tokio::test]
async fn a_classified_rename_still_moves_its_classifications() {
    let Some(env) = env().await else { return };
    let (a, b) = env.classified_orders().await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders"], &["u"])
        .await;
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.rows().await,
        sorted(vec![row(a, "orders_v2", ""), row(b, "orders_v2", "email")])
    );
    assert_eq!(
        env.perm().await,
        vec![
            perm_row("grant", "deny", "orders", ""),
            perm_row("grant", "deny", "orders_v2", ""),
        ]
    );
}

// ── Grants follow a rename, Task 7: allows move after the commit; events ──

impl Env {
    /// `(table, column)` grant `id` names now.
    async fn grant_at(&self, id: Uuid) -> (String, Option<String>) {
        sqlx::query_as("SELECT table_name, column_name FROM perm.grants WHERE id = $1")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .expect("grant")
    }

    /// The grant and rule events of the warehouse's catalog, oldest first:
    /// `(action, resource id, detail)`.
    async fn perm_events(&self) -> Vec<(String, String, Value)> {
        sqlx::query_as(
            "SELECT action, resource_id, detail FROM audit.audit_log \
              WHERE kind = 'mutation' AND action IN ('perm_grant:move', 'perm_grant:copy', \
                    'perm_rule:copy', 'perm_grant:left', 'ranger_policy:left') \
                AND (detail -> 'after' ->> 'catalog' = $1 OR detail ->> 'catalog' = $1 \
                     OR detail -> 'before' ->> 'catalog' = $1 \
                     OR starts_with(detail -> 'after' ->> 'selector', $1 || '.')) \
              ORDER BY id",
        )
        .bind(&self.catalog)
        .fetch_all(&self.db.pool)
        .await
        .expect("events")
    }
}

/// G2, D2: the allows follow the renamed table in place, ids kept, after the
/// commit; a rename that carries only allows waits for no plugin.
#[tokio::test]
async fn a_renamed_tables_allows_move_and_keep_their_ids() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let allow = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "orders"], &["u"])
        .await;
    let column = env
        .perm_grant(
            egret_perm::Effect::Allow,
            &["sales", "orders", "email"],
            &["v"],
        )
        .await;
    env.recompile_all().await;
    // No plugin runs: a hold that waited would time out with a 409 naming
    // `<no plugin has polled>`, so the 2xx itself proves it did not wait.
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.grant_at(allow).await, ("orders_v2".into(), None));
    assert_eq!(
        env.grant_at(column).await,
        ("orders_v2".into(), Some("email".into()))
    );
    assert!(env.trino_reads("u", "orders_v2").await);
    assert!(!env.trino_reads("u", "orders").await);
}

/// G6: before the commit no allow names the new name.
#[tokio::test]
async fn an_allow_is_not_on_the_new_name_before_the_commit() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Allow, &["sales", "orders"], &["u"])
        .await;
    env.probe_reach("tables/rename");

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.reached().perm,
        vec![perm_row("grant", "allow", "orders", "")]
    );
    assert_eq!(
        env.perm().await,
        vec![perm_row("grant", "allow", "orders_v2", "")]
    );
}

/// D9: a completed rename records one `perm_grant:move` per allow and one
/// `perm_grant:copy` / `perm_rule:copy` per restriction, by its caller.
#[tokio::test]
async fn a_completed_rename_records_move_and_copy_events_by_its_caller() {
    let Some(env) = env().await else { return };
    let (deny, mask, filter) = env.restricted_orders().await;
    let allow = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "orders"], &["w"])
        .await;
    let (_, client) = env.catalog_client("trino-main").await;
    *env.caller.lock().unwrap() = client.clone();
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let events = env.perm_events().await;
    let of = |a: &str| -> Vec<&(String, String, Value)> {
        events.iter().filter(|(x, _, _)| x == a).collect()
    };
    let moves = of("perm_grant:move");
    assert_eq!(moves.len(), 1, "{events:?}");
    assert_eq!(moves[0].1, allow.to_string());
    let copies = of("perm_grant:copy");
    assert_eq!(copies.len(), 1, "{events:?}");
    assert_eq!(copies[0].2["before"]["id"], json!(deny));
    assert_ne!(copies[0].1, deny.to_string());
    let rules = of("perm_rule:copy");
    let mut sources: Vec<Value> = rules.iter().map(|e| e.2["before"]["id"].clone()).collect();
    sources.sort_by_key(Value::to_string);
    let mut want = vec![json!(mask), json!(filter)];
    want.sort_by_key(Value::to_string);
    assert_eq!(sources, want);
    for (_, _, d) in &events {
        assert_eq!(d["actor"]["client_id"], json!(client), "{d}");
        assert_eq!(d["actor"]["name"], json!("trino-main"), "{d}");
        assert_eq!(d["trigger"], "iceberg_rename", "{d}");
        assert_eq!(
            d["rename"],
            json!({"from": "sales.orders", "to": "sales.orders_v2"}),
            "{d}"
        );
        if d["after"]["selector"].is_string() {
            let at = |side: &str| d[side]["selector"].as_str().unwrap().to_string();
            assert!(at("after").contains(".sales.orders_v2"), "{d}");
            assert!(!at("before").contains(".sales.orders_v2"), "{d}");
        } else {
            assert_eq!(d["after"]["table"], "orders_v2", "{d}");
            assert_eq!(d["before"]["table"], "orders", "{d}");
        }
    }
}

/// D9: a refused or undone rename records no grant event.
#[tokio::test]
async fn a_refused_or_undone_rename_records_no_grant_event() {
    let Some(env) = env_with_limit(Duration::from_secs(2)).await else {
        return;
    };
    env.restricted_orders().await;
    env.perm_grant(egret_perm::Effect::Allow, &["sales", "orders"], &["w"])
        .await;
    // No plugin: the wait times out and the copy is undone.
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // Lakekeeper refuses: the copy is undone.
    env.create_table("orders_v2", &[(1, "id")]).await;
    let _plugins = env.start_plugins().await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(!status.is_success(), "{status} {body}");
    assert!(env.perm_events().await.is_empty());
}

// ── Grants follow a rename, Task 8: patterns refuse or are reported (G4) ──

impl Env {
    async fn create_namespace(&self, levels: &[&str]) {
        let (status, body) = self
            .call_raw("POST", "namespaces", Some(json!({"namespace": levels})))
            .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "create namespace {levels:?}: {body}"
        );
    }

    /// Hold the table hook's profile lock on the lowest bound profile from a
    /// connection of the test's own: a held rename plans, then waits for it.
    async fn hold_profile_lock(&self) -> sqlx::PgConnection {
        use sqlx::Connection as _;
        let mut conn = sqlx::PgConnection::connect(&egret_test_db::url().await.expect("url"))
            .await
            .expect("connect");
        sqlx::query("SELECT pg_advisory_lock(hashtextextended('egret-table-hook\u{1e}' || $1, 0))")
            .bind(self.trino_id.min(self.profile_id).to_string())
            .execute(&mut conn)
            .await
            .expect("profile lock");
        conn
    }

    async fn assert_refused_and_unrenamed(
        &self,
        status: StatusCode,
        body: &Value,
        names: &[String],
    ) {
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let message = body["error"]["message"].as_str().expect("message");
        assert!(
            message.starts_with("egret refused the table change: "),
            "{message}"
        );
        assert!(message.ends_with(". Nothing was renamed."), "{message}");
        for n in names {
            assert!(message.contains(n.as_str()), "{n} not in {message}");
        }
        assert!(self.source("orders").await.is_some(), "not renamed");
    }
}

/// G4, D4: a restrictive pattern that would stop covering the table refuses
/// the rename at plan time; nothing is locked, written or recompiled.
#[tokio::test]
async fn a_restrictive_pattern_that_would_stop_covering_the_table_refuses_the_rename() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let pattern = env
        .perm_grant(egret_perm::Effect::Deny, &["sales", "orders*"], &["u"])
        .await;
    env.recompile_all().await;
    let (perm, versions) = (env.perm().await, env.versions().await);

    let (status, body) = env.rename("orders", "archive").await;
    env.assert_refused_and_unrenamed(
        status,
        &body,
        &[format!("deny grant {pattern} (sales.orders*)")],
    )
    .await;
    assert_eq!(env.perm().await, perm);
    assert_eq!(env.versions().await, versions);
    // No lock was left: the same refusal again, not "being held".
    let (status, body) = env.rename("orders", "archive").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        !body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("being held"),
        "{body}"
    );

    // A schema-level row filter and a rename into another namespace.
    drop(env);
    let Some(env) = self::env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.create_namespace(&["finance"]).await;
    env.perm_rule(
        egret_perm::RuleKind::RowFilter {
            filter_expr: "region = 'eu'".into(),
        },
        &["sales"],
    )
    .await;
    let (status, body) = env
        .rename_across((&["sales"], "orders"), (&["finance"], "orders"))
        .await;
    env.assert_refused_and_unrenamed(status, &body, &["(sales)".to_string()])
        .await;
}

/// G4, D4: an allow pattern that stops covering the table is left as it is
/// and reported (`perm_grant:left`).
#[tokio::test]
async fn an_allow_pattern_is_left_and_reported() {
    let Some(env) = env().await else { return };
    env.create_table("tmp_a", &[(1, "id")]).await;
    let pattern = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "tmp_*"], &["u"])
        .await;

    let (status, body) = env.rename("tmp_a", "a").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.grant_at(pattern).await, ("tmp_*".into(), None));
    let events = env.perm_events().await;
    let left: Vec<_> = events
        .iter()
        .filter(|(a, _, _)| a == "perm_grant:left")
        .collect();
    assert_eq!(left.len(), 1, "{events:?}");
    assert_eq!(left[0].1, pattern.to_string());
    assert_eq!(
        left[0].2["rename"],
        json!({"from": "sales.tmp_a", "to": "sales.a"})
    );
}

/// D14: a restriction cannot follow into a namespace of several levels.
#[tokio::test]
async fn a_restriction_into_a_multi_level_namespace_refuses() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.create_namespace(&["sales", "eu"]).await;
    let deny = env
        .perm_grant(egret_perm::Effect::Deny, &["sales", "orders"], &["u"])
        .await;
    let (status, body) = env
        .rename_across((&["sales"], "orders"), (&["sales", "eu"], "orders"))
        .await;
    env.assert_refused_and_unrenamed(status, &body, &[deny.to_string()])
        .await;
}

/// D4 under the locks: a pattern written after the plan read is caught by the
/// copy transaction's re-read, which rolls the copy back.
#[tokio::test]
async fn a_pattern_written_during_the_plan_is_caught_under_the_locks() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders"], &["u"])
        .await;
    let _plugins = env.start_plugins().await;
    let lock = env.hold_profile_lock().await;
    let perm = env.perm().await;

    let app = env.app.clone();
    let prefix = env.prefix.clone();
    let rename = tokio::spawn(async move {
        send(
            &app,
            &prefix,
            "POST",
            "tables/rename",
            Some(json!({
                "source": {"namespace": ["sales"], "name": "orders"},
                "destination": {"namespace": ["sales"], "name": "archive"},
            })),
        )
        .await
    });
    // The rename has planned and waits for the profile lock.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // Another subject than the copied deny's, which would cover it (G5, D21).
    let pattern = env
        .perm_grant(egret_perm::Effect::Deny, &["sales", "ord*"], &["w"])
        .await;
    {
        use sqlx::Connection as _;
        lock.close().await.expect("release");
    }
    let (status, body) = rename.await.expect("rename task");
    env.assert_refused_and_unrenamed(status, &body, &[pattern.to_string()])
        .await;
    let mut want = perm;
    want.push(perm_row("grant", "deny", "ord*", ""));
    want.sort();
    assert_eq!(env.perm().await, want, "the copy was rolled back");
}

/// D4: a pattern that covers both names changes nothing.
#[tokio::test]
async fn a_pattern_that_covers_both_names_changes_nothing() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "ord*"], &["u"])
        .await;
    let perm = env.perm().await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.perm().await, perm);
    assert!(env.perm_events().await.is_empty());
}

// ── Grants follow a rename, Task 9: a covered destination (G5, §5.9) ──

/// G5: a pattern deny that would stop covering the table does not refuse
/// when the new name already carries an equal deny; nothing is copied for it
/// and the exact-name row restricts the renamed table.
#[tokio::test]
async fn a_covered_destination_lets_the_rename_through() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Allow, &[], &["u", "v"])
        .await;
    let pattern = env
        .perm_grant(egret_perm::Effect::Deny, &["sales", "orders*"], &["u"])
        .await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "archive"], &["u"])
        .await;
    env.recompile_all().await;
    let perm = env.perm().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("orders", "archive").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.grant_at(pattern).await, ("orders*".into(), None));
    assert_eq!(env.perm().await, perm, "nothing copied, nothing moved");
    assert!(!env.trino_reads("u", "archive").await);
    assert!(!env.starrocks_reads("u", "archive").await);
    assert!(env.trino_reads("v", "archive").await);
}

/// G5: a partial cover refuses, naming what the new name lacks.
#[tokio::test]
async fn a_partially_covered_destination_is_refused_with_what_is_missing() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders*"], &["u", "w"])
        .await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "archive"], &["u"])
        .await;
    let (status, body) = env.rename("orders", "archive").await;
    env.assert_refused_and_unrenamed(
        status,
        &body,
        &["lacks a deny of read for user:w".to_string()],
    )
    .await;
}

/// G5 under the locks: a cover deleted after the plan read refuses in the
/// copy transaction.
#[tokio::test]
async fn a_cover_deleted_before_the_copy_refuses() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders*"], &["u"])
        .await;
    let cover = env
        .perm_grant(egret_perm::Effect::Deny, &["sales", "archive"], &["u"])
        .await;
    let _plugins = env.start_plugins().await;
    let lock = env.hold_profile_lock().await;
    let app = env.app.clone();
    let prefix = env.prefix.clone();
    let rename = tokio::spawn(async move {
        send(
            &app,
            &prefix,
            "POST",
            "tables/rename",
            Some(json!({
                "source": {"namespace": ["sales"], "name": "orders"},
                "destination": {"namespace": ["sales"], "name": "archive"},
            })),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // Straight to the store: the hold already holds the name lock a route
    // write would take (D10).
    sqlx::query("DELETE FROM perm.grants WHERE id = $1")
        .bind(cover)
        .execute(&env.db.pool)
        .await
        .expect("delete the cover");
    {
        use sqlx::Connection as _;
        lock.close().await.expect("release");
    }
    let (status, body) = rename.await.expect("rename task");
    env.assert_refused_and_unrenamed(
        status,
        &body,
        &["lacks a deny of read for user:u".to_string()],
    )
    .await;
}

// ── Grants follow a rename, Task 10: hand-written policies (G3, D5) ──

impl Env {
    /// An operator policy on the Trino profile, returning its id.
    async fn handwritten(&self, body: Value, enabled: bool) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO policy.authz_policies (service_id, name, policy_jsonb, enabled, managed_by) \
             VALUES ($1, $2, $3, $4, 'operator') RETURNING id",
        )
        .bind(self.trino_id)
        .bind(unique("th-hand"))
        .bind(body)
        .bind(enabled)
        .fetch_one(&self.db.pool)
        .await
        .expect("hand-written policy")
    }

    async fn policy_row(&self, id: i64) -> (Value, i64) {
        sqlx::query_as("SELECT policy_jsonb, version FROM policy.authz_policies WHERE id = $1")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .expect("policy")
    }

    fn access_policy(&self, table: &[&str], excludes: bool, deny: bool) -> Value {
        let item = json!([{"users": ["u"], "accesses": [{"type": "select", "isAllowed": true}]}]);
        json!({
            "policyType": 0,
            "resources": {
                "catalog": {"values": [self.catalog], "isExcludes": false},
                "schema": {"values": ["sales"], "isExcludes": false},
                "table": {"values": table, "isExcludes": excludes},
                "column": {"values": ["*"], "isExcludes": false},
            },
            "policyItems": if deny { json!([]) } else { item.clone() },
            "denyPolicyItems": if deny { item } else { json!([]) },
        })
    }
}

/// G3, D5: an enabled operator mask, an exclusion-list allow or a deny naming
/// the table refuses the rename, naming the policy; the policy is untouched.
#[tokio::test]
async fn a_handwritten_mask_naming_the_table_refuses_the_rename() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let mask = env
        .handwritten(
            json!({
                "policyType": 1,
                "resources": {
                    "catalog": {"values": [env.catalog]}, "schema": {"values": ["sales"]},
                    "table": {"values": ["orders"]}, "column": {"values": ["email"]},
                },
                "dataMaskPolicyItems": [{"users": ["u"],
                                         "dataMaskInfo": {"dataMaskType": "MASK_HASH"}}],
            }),
            true,
        )
        .await;
    let before = env.policy_row(mask).await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    let label = format!("{}/", env.trino_name);
    env.assert_refused_and_unrenamed(status, &body, &[label.clone(), format!("({mask})")])
        .await;
    assert_eq!(
        env.policy_row(mask).await,
        before,
        "byte-identical, same version"
    );

    for (excludes, deny) in [(true, false), (false, true)] {
        sqlx::query(
            "DELETE FROM policy.authz_policies WHERE service_id = $1 AND managed_by = 'operator'",
        )
        .bind(env.trino_id)
        .execute(&env.db.pool)
        .await
        .expect("clear");
        let id = env
            .handwritten(env.access_policy(&["orders"], excludes, deny), true)
            .await;
        let (status, body) = env.rename("orders", "orders_v2").await;
        env.assert_refused_and_unrenamed(status, &body, &[format!("({id})")])
            .await;
    }
}

/// D5: a plain hand-written allow naming the table is reported
/// (`ranger_policy:left`), not refused, and stays as it was.
#[tokio::test]
async fn a_plain_handwritten_allow_is_reported() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let allow = env
        .handwritten(
            env.access_policy(&["orders", "customers"], false, false),
            true,
        )
        .await;
    let before = env.policy_row(allow).await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.policy_row(allow).await, before);
    let left: Vec<(String, Value)> = sqlx::query_as(
        "SELECT resource_id, detail FROM audit.audit_log \
          WHERE action = 'ranger_policy:left' AND resource_id = $1",
    )
    .bind(allow.to_string())
    .fetch_all(&env.db.pool)
    .await
    .expect("events");
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].1["before"]["service"], json!(env.trino_name));
    assert_eq!(
        left[0].1["rename"],
        json!({"from": "sales.orders", "to": "sales.orders_v2"})
    );
}

/// D5 guards: a disabled policy, or one on a profile not bound to the
/// catalog, does not refuse.
#[tokio::test]
async fn a_disabled_or_unbound_policy_does_not_refuse() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.handwritten(env.access_policy(&["orders"], false, true), false)
        .await;
    let unbound = env
        .policy
        .create_service(&unique("th_unbound"), "trino", &json!({}))
        .await
        .expect("unbound profile");
    sqlx::query(
        "INSERT INTO policy.authz_policies (service_id, name, policy_jsonb, enabled, managed_by) \
         VALUES ($1, $2, $3, true, 'operator')",
    )
    .bind(unbound.id)
    .bind(unique("th-unbound"))
    .bind(env.access_policy(&["orders"], false, true))
    .execute(&env.db.pool)
    .await
    .expect("unbound policy");
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
}

// ── KI-320: hand-written policies that reach the table through a pattern ──

/// KI-320: an enabled hand-written deny on the table value `ord*` reaches
/// `orders` through a pattern; a rename to `archive`, which it does not reach,
/// is refused with a 409 naming the policy, and nothing is renamed. A rename
/// to a name it still reaches goes through.
#[tokio::test]
async fn a_handwritten_deny_through_a_pattern_refuses_a_rename_it_stops_covering() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let deny = env
        .handwritten(env.access_policy(&["ord*"], false, true), true)
        .await;
    let before = env.policy_row(deny).await;

    let (status, body) = env.rename("orders", "archive").await;
    env.assert_refused_and_unrenamed(
        status,
        &body,
        &[
            format!("{}/", env.trino_name),
            format!("({deny})"),
            "through a name pattern".to_string(),
        ],
    )
    .await;
    assert_eq!(
        env.policy_row(deny).await,
        before,
        "the policy is untouched"
    );

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
}

/// KI-320, by Ranger's matching for the profile's own service-def: a
/// StarRocks mask on `database`/`table` `ord*`, and a Trino deny whose
/// pattern sits in an `additionalResources` map, each refuse.
#[tokio::test]
async fn handwritten_patterns_are_matched_as_the_engine_matches_them() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let mask: i64 = sqlx::query_scalar(
        "INSERT INTO policy.authz_policies (service_id, name, policy_jsonb, enabled, managed_by) \
         VALUES ($1, $2, $3, true, 'operator') RETURNING id",
    )
    .bind(env.profile_id)
    .bind(unique("th-sr-hand"))
    .bind(json!({
        "policyType": 1,
        "resources": {
            "catalog": {"values": [env.catalog]}, "database": {"values": ["sales"]},
            "table": {"values": ["ord*"]}, "column": {"values": ["email"]},
        },
        "dataMaskPolicyItems": [{"users": ["u"], "dataMaskInfo": {"dataMaskType": "MASK_HASH"}}],
    }))
    .fetch_one(&env.db.pool)
    .await
    .expect("starrocks policy");
    let (status, body) = env.rename("orders", "archive").await;
    env.assert_refused_and_unrenamed(
        status,
        &body,
        &[format!("{}/", env.profile_name), format!("({mask})")],
    )
    .await;

    sqlx::query("DELETE FROM policy.authz_policies WHERE id = $1")
        .bind(mask)
        .execute(&env.db.pool)
        .await
        .expect("clear");
    let mut deny = env.access_policy(&["customers"], false, true);
    deny["additionalResources"] = json!([{
        "catalog": {"values": [env.catalog]}, "schema": {"values": ["sales"]},
        "table": {"values": ["o?ders"]}, "column": {"values": ["*"]},
    }]);
    let deny = env.handwritten(deny, true).await;
    let (status, body) = env.rename("orders", "archive").await;
    env.assert_refused_and_unrenamed(status, &body, &[format!("({deny})")])
        .await;
}

/// KI-320: a hand-written allow-only pattern that stops reaching the table
/// is not refused; it is recorded (`ranger_policy:left`), as #764 records a
/// plain literal allow.
#[tokio::test]
async fn a_handwritten_allow_pattern_that_stops_covering_is_reported() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let allow = env
        .handwritten(env.access_policy(&["ord*"], false, false), true)
        .await;
    let (status, body) = env.rename("orders", "archive").await;
    assert!(status.is_success(), "rename: {status} {body}");
    let left: Vec<(String, Value)> = sqlx::query_as(
        "SELECT resource_id, detail FROM audit.audit_log \
          WHERE action = 'ranger_policy:left' AND resource_id = $1",
    )
    .bind(allow.to_string())
    .fetch_all(&env.db.pool)
    .await
    .expect("events");
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(
        left[0].1["rename"],
        json!({"from": "sales.orders", "to": "sales.archive"})
    );
}

/// KI-320: an exclusion list is a statement about names. An allow on every
/// table but `tmp*` would newly reach `tmp_a` renamed to `a`, and a deny on
/// every table but `pub*` would stop reaching `orders` renamed to
/// `pub_orders`: both are refused.
#[tokio::test]
async fn a_rename_across_a_handwritten_exclusion_pattern_is_refused() {
    let Some(env) = env().await else { return };
    env.create_table("tmp_a", &[(1, "id")]).await;
    let allow = env
        .handwritten(env.access_policy(&["tmp*"], true, false), true)
        .await;
    let (status, body) = env.rename("tmp_a", "a").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains(&format!("({allow})")),
        "{body}"
    );

    sqlx::query("DELETE FROM policy.authz_policies WHERE id = $1")
        .bind(allow)
        .execute(&env.db.pool)
        .await
        .expect("clear");
    env.create_table("orders", &[(1, "id")]).await;
    let deny = env
        .handwritten(env.access_policy(&["pub*"], true, true), true)
        .await;
    let (status, body) = env.rename("orders", "pub_orders").await;
    env.assert_refused_and_unrenamed(status, &body, &[format!("({deny})")])
        .await;
}

// ── Grants follow a rename, Task 11: the defaults (D11, D13, swap) ──

impl Env {
    /// The grants of the catalog on `sales.{table}`: `(id, effect)`, sorted.
    async fn grants_on(&self, table: &str) -> Vec<(Uuid, String)> {
        sqlx::query_as(
            "SELECT g.id, g.effect::text FROM perm.grants g \
               JOIN registry.catalogs c ON c.id = g.catalog_id \
              WHERE c.warehouse_id = $1 AND g.table_name = $2 ORDER BY 2, 1",
        )
        .bind(self.warehouse_id)
        .bind(table)
        .fetch_all(&self.db.pool)
        .await
        .expect("grants")
    }
}

/// G2: the swap pattern (`t → t_old`, `t_new → t`) leaves the new `t`
/// restricted by the original deny, while the allows follow their tables.
#[tokio::test]
async fn the_swap_pattern_leaves_the_new_table_restricted() {
    let Some(env) = env().await else { return };
    env.create_table("t", &[(1, "id")]).await;
    env.create_table("t_new", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Allow, &[], &["u"]).await;
    let deny = env
        .perm_grant(egret_perm::Effect::Deny, &["sales", "t"], &["u"])
        .await;
    let a = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "t"], &["v"])
        .await;
    let a2 = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "t_new"], &["w"])
        .await;
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;

    let (status, body) = env.rename("t", "t_old").await;
    assert!(status.is_success(), "t → t_old: {status} {body}");
    let (status, body) = env.rename("t_new", "t").await;
    assert!(status.is_success(), "t_new → t: {status} {body}");

    let t_old = env.grants_on("t_old").await;
    assert_eq!(t_old.len(), 2, "{t_old:?}");
    assert!(t_old.contains(&(a, "allow".into())), "{t_old:?}");
    assert!(
        t_old.iter().any(|(id, e)| e == "deny" && *id != deny),
        "{t_old:?}"
    );
    let mut t = env.grants_on("t").await;
    t.sort();
    let mut want = vec![(deny, "deny".to_string()), (a2, "allow".to_string())];
    want.sort();
    assert_eq!(t, want);
    assert!(!env.trino_reads("u", "t").await, "the new t is restricted");
    assert!(!env.trino_reads("u", "t_old").await);
}

/// D13: renaming back and forth does not stack equivalent copies.
#[tokio::test]
async fn a_rename_onto_a_name_with_dormant_copies_does_not_stack_them() {
    let Some(env) = env().await else { return };
    env.create_table("t", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "t"], &["u"])
        .await;
    let _plugins = env.start_plugins().await;
    for (from, to) in [("t", "t_old"), ("t_old", "t"), ("t", "t_old")] {
        let (status, body) = env.rename(from, to).await;
        assert!(status.is_success(), "{from} → {to}: {status} {body}");
    }
    assert_eq!(env.grants_on("t").await.len(), 1);
    assert_eq!(env.grants_on("t_old").await.len(), 1);
}

/// #757 C10: a rename that changes case only moves, copies and records
/// nothing (every engine folds case).
#[tokio::test]
async fn a_case_only_rename_moves_nothing() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders"], &["u"])
        .await;
    env.perm_grant(egret_perm::Effect::Allow, &["sales", "orders"], &["v"])
        .await;
    let perm = env.perm().await;
    let _ = env.rename("orders", "Orders").await;
    assert_eq!(env.perm().await, perm);
    assert!(env.perm_events().await.is_empty());
}

/// #757 C9: a view sent to the table rename endpoint carries no grant.
#[tokio::test]
async fn a_view_sent_to_the_table_rename_endpoint_moves_no_grant() {
    let Some(env) = env().await else { return };
    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales/views",
            Some(json!({
                "name": "v_orders",
                "schema": schema(0, &[(1, "id")]),
                "view-version": {
                    "version-id": 1, "schema-id": 0,
                    "timestamp-ms": 1_700_000_000_000_i64,
                    "summary": {"engine-name": "trino"},
                    "default-namespace": ["sales"],
                    "representations": [{"type": "sql", "sql": "SELECT 1 AS id", "dialect": "trino"}]
                },
                "properties": {}
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create view: {body}");
    env.perm_grant(egret_perm::Effect::Allow, &["sales", "v_orders"], &["v"])
        .await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "v_orders"], &["u"])
        .await;
    let perm = env.perm().await;
    let _ = env.rename("v_orders", "v_orders_2").await;
    assert_eq!(env.perm().await, perm);
}

/// D11: a rename whose source carries nothing takes #755's path: no hold,
/// no compile.
#[tokio::test]
async fn a_rename_whose_source_carries_nothing_takes_the_755_path() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "events"], &["u"])
        .await;
    env.recompile().await;
    let compiled = env.last_compile().await;
    let perm = env.perm().await;
    // A held name refuses a hold at once; #755's path takes no name lock.
    let _held = env.hold_name("orders_v2").await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.perm().await, perm);
    assert_eq!(env.last_compile().await, compiled, "no compile ran");
}

/// #757 review finding 4: lakekeeper answers 500 after committing; the move
/// still finishes: the allow moves and the copy stays.
#[tokio::test]
async fn a_non_2xx_after_a_committed_rename_still_moves_allows() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let allow = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "orders"], &["v"])
        .await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders"], &["u"])
        .await;
    let _plugins = env.start_plugins().await;
    *env.fail_after_commit.lock().unwrap() = Some(format!("POST /{}/tables/rename", env.prefix));

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(env.grant_at(allow).await, ("orders_v2".into(), None));
    assert_eq!(
        env.perm().await,
        vec![
            perm_row("grant", "allow", "orders_v2", ""),
            perm_row("grant", "deny", "orders", ""),
            perm_row("grant", "deny", "orders_v2", ""),
        ]
    );
}

// ── Grants follow a rename, Task 12: column renames (spec §5.4) ──

/// G1, §5.4: a renamed column keeps its path mask and its column deny on both
/// names, copied before the commit, which waits for Trino's policy version.
#[tokio::test]
async fn a_renamed_column_keeps_its_mask_and_deny_on_both_names() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    env.perm_grant(egret_perm::Effect::Allow, &[], &["u", "v"])
        .await;
    env.perm_grant(
        egret_perm::Effect::Deny,
        &["sales", "orders", "email"],
        &["u"],
    )
    .await;
    env.perm_rule(
        egret_perm::RuleKind::Mask {
            mask_type: "MASK_HASH".into(),
            value_expr: None,
        },
        &["sales", "orders", "email"],
    )
    .await;
    env.recompile_all().await;
    let trino = plugins::start_trino(env.policy.clone(), env.trino_name.clone(), POLL * 5);
    let starrocks = env.start_starrocks_plugin(POLL);
    trino.polled().await;
    starrocks.polled().await;
    env.probe_reach("namespaces/sales/tables/orders");

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.perm().await,
        vec![
            perm_row("grant", "allow", "", ""),
            perm_row("grant", "deny", "orders", "email"),
            perm_row("grant", "deny", "orders", "mail"),
            perm_row("rule", "mask", "orders", "email"),
            perm_row("rule", "mask", "orders", "mail"),
        ]
    );
    let reached = env.reached();
    assert!(
        reached
            .perm
            .contains(&perm_row("rule", "mask", "orders", "mail")),
        "{:?}",
        reached.perm
    );
    assert!(trino.policy_report_of(reached.trino_policy_version).await < reached.at);
    let mail = env.column("orders", "mail", "database");
    let mail: Vec<(&str, &str)> = mail.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(
        engine_eval::mask_type(
            &engine_eval::starrocks_mask(&env.db, env.profile_id, "v", &mail).await
        )
        .as_deref(),
        Some("MASK_HASH")
    );
}

/// G2, §5.4: a column allow follows its column after the commit, id kept.
#[tokio::test]
async fn a_renamed_columns_allow_moves() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let allow = env
        .perm_grant(
            egret_perm::Effect::Allow,
            &["sales", "orders", "email"],
            &["v"],
        )
        .await;
    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.grant_at(allow).await,
        ("orders".into(), Some("mail".into()))
    );
}

/// G4 one level down: a column pattern that would stop covering the renamed
/// column refuses the commit.
#[tokio::test]
async fn a_column_pattern_that_stops_matching_refuses() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    env.perm_rule(
        egret_perm::RuleKind::Mask {
            mask_type: "MASK_HASH".into(),
            value_expr: None,
        },
        &["sales", "orders", "e*"],
    )
    .await;
    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("(sales.orders.e*)"),
        "{body}"
    );
    assert_eq!(env.source_fields("orders").await.unwrap()[1].1, "email");
}

/// §5.4: swapped columns carry both sets of restrictions: each name keeps its
/// own and gets the other's copy.
#[tokio::test]
async fn swapped_columns_carry_both_sets() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "a"), (3, "b")])
        .await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders", "a"], &["u"])
        .await;
    env.perm_grant(egret_perm::Effect::Deny, &["sales", "orders", "b"], &["w"])
        .await;
    let _plugins = env.start_plugins().await;
    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "b"), (3, "a")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env.denied_on_column("a").await, vec!["u", "w"]);
    assert_eq!(env.denied_on_column("b").await, vec!["u", "w"]);
}

impl Env {
    /// The principals the catalog's grants on `sales.orders.{column}` name.
    async fn denied_on_column(&self, column: &str) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT p.ref FROM perm.grants g \
               JOIN perm.grant_principals p ON p.grant_id = g.id \
               JOIN registry.catalogs c ON c.id = g.catalog_id \
              WHERE c.name = $1 AND g.column_name = $2 ORDER BY 1",
        )
        .bind(&self.catalog)
        .bind(column)
        .fetch_all(&self.db.pool)
        .await
        .expect("denied")
    }
}

/// #757 guards with a column deny: a dropped column keeps its rows and takes
/// no hold.
#[tokio::test]
async fn a_dropped_column_keeps_its_grants_and_takes_no_hold() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    env.perm_grant(
        egret_perm::Effect::Deny,
        &["sales", "orders", "email"],
        &["u"],
    )
    .await;
    let perm = env.perm().await;
    let _held = env.hold_name("orders").await;
    let (status, body) = env.commit_schema("orders", 1, &[(1, "id")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env.perm().await, perm);
}

/// §5.4 with masks: swapping two columns whose path masks differ would put
/// both masks on each column, a pair the overlap check refuses (#757's rule
/// for a copied mask meeting one already on the destination): 409, nothing
/// renamed, no copy left.
#[tokio::test]
async fn swapped_columns_with_different_masks_are_refused_by_the_overlap_check() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "a"), (3, "b")])
        .await;
    for (column, mask_type) in [("a", "MASK_HASH"), ("b", "MASK_NULL")] {
        env.perm_rule(
            egret_perm::RuleKind::Mask {
                mask_type: mask_type.into(),
                value_expr: None,
            },
            &["sales", "orders", column],
        )
        .await;
    }
    env.recompile_all().await;
    let perm = env.perm().await;
    let _plugins = env.start_plugins().await;
    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "b"), (3, "a")])
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .ends_with("Nothing was renamed."),
        "{body}"
    );
    assert_eq!(env.perm().await, perm);
    assert_eq!(env.source_fields("orders").await.unwrap()[1].1, "a");
}

// ── Grants follow a rename, Task 13: catalog grants (KI-309, D8) ──

impl Env {
    /// A role holding one catalog grant; returns the grant id.
    async fn catalog_grant(
        &self,
        securable: &str,
        ns: Option<&[&str]>,
        table: Option<&str>,
        privilege: &str,
    ) -> Uuid {
        let store = egret_catalog_engine::CatalogStore::new(self.db.clone());
        let role = store
            .create_role(self.warehouse_id, &unique("th-role"), "external", None)
            .await
            .expect("role");
        self.catalog_grant_of(role.id, securable, ns, table, privilege)
            .await
    }

    async fn catalog_grant_of(
        &self,
        role: Uuid,
        securable: &str,
        ns: Option<&[&str]>,
        table: Option<&str>,
        privilege: &str,
    ) -> Uuid {
        egret_catalog_engine::CatalogStore::new(self.db.clone())
            .add_grant(
                role,
                &egret_catalog_engine::GrantInput {
                    securable_type: securable.into(),
                    namespace: ns.map(|n| n.iter().map(|s| s.to_string()).collect()),
                    table_name: table.map(str::to_string),
                    privilege: privilege.into(),
                },
            )
            .await
            .expect("catalog grant")
            .id
    }

    /// `(namespace, table)` catalog grant `id` names now, `None` when gone.
    async fn catalog_grant_at(&self, id: Uuid) -> Option<(Option<Vec<String>>, Option<String>)> {
        sqlx::query_as("SELECT namespace, table_name FROM catalog.catalog_grants WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.db.pool)
            .await
            .expect("catalog grant")
    }

    async fn catalog_grant_events(&self) -> Vec<(String, String, Value)> {
        sqlx::query_as(
            "SELECT action, resource_id, detail FROM audit.audit_log \
              WHERE resource_type = 'catalog_grant' AND detail ->> 'warehouse_id' = $1 \
              ORDER BY id",
        )
        .bind(self.warehouse_id.to_string())
        .fetch_all(&self.db.pool)
        .await
        .expect("events")
    }
}

fn at(ns: &[&str], table: &str) -> Option<(Option<Vec<String>>, Option<String>)> {
    Some((
        Some(ns.iter().map(|s| s.to_string()).collect()),
        Some(table.to_string()),
    ))
}

/// KI-309, D8: a `table` catalog grant follows its renamed table, with a
/// `catalog_grant:move` event by the caller.
#[tokio::test]
async fn a_table_catalog_grant_follows_the_rename() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let grant = env
        .catalog_grant("table", Some(&["sales"]), Some("orders"), "read")
        .await;
    let (_, client) = env.catalog_client("spark-etl").await;
    *env.caller.lock().unwrap() = client.clone();

    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.catalog_grant_at(grant).await,
        at(&["sales"], "orders_v2")
    );
    let events = env.catalog_grant_events().await;
    assert_eq!(events.len(), 1, "{events:?}");
    let (action, id, d) = &events[0];
    assert_eq!(action, "catalog_grant:move");
    assert_eq!(id, &grant.to_string());
    assert_eq!(d["actor"]["client_id"], json!(client));
    assert_eq!(
        d["before"],
        json!({"namespace": ["sales"], "table": "orders"})
    );
    assert_eq!(
        d["after"],
        json!({"namespace": ["sales"], "table": "orders_v2"})
    );
    assert_eq!(d["merged"], json!(false));
}

/// D8: a rename into another namespace moves the namespace too, at any depth.
#[tokio::test]
async fn a_cross_namespace_rename_moves_the_namespace_too() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.create_namespace(&["finance"]).await;
    let grant = env
        .catalog_grant("table", Some(&["sales"]), Some("orders"), "read")
        .await;
    let (status, body) = env
        .rename_across((&["sales"], "orders"), (&["finance"], "orders"))
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.catalog_grant_at(grant).await,
        at(&["finance"], "orders")
    );

    env.create_namespace(&["sales", "eu"]).await;
    env.create_namespace(&["sales", "us"]).await;
    let (status, body) = env
        .call(
            "POST",
            "namespaces/sales%1Feu/tables",
            Some(json!({"name": "x", "schema": schema(0, &[(1, "id")])})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create sales.eu.x: {body}");
    let deep = env
        .catalog_grant("table", Some(&["sales", "eu"]), Some("x"), "write")
        .await;
    let (status, body) = env
        .rename_across((&["sales", "eu"], "x"), (&["sales", "us"], "x"))
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.catalog_grant_at(deep).await, at(&["sales", "us"], "x"));
}

/// D8: a moved grant that the role already holds on the new name merges.
#[tokio::test]
async fn a_moved_grant_merges_with_an_identical_one() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let store = egret_catalog_engine::CatalogStore::new(env.db.clone());
    let role = store
        .create_role(env.warehouse_id, &unique("th-role"), "external", None)
        .await
        .expect("role");
    let moving = env
        .catalog_grant_of(role.id, "table", Some(&["sales"]), Some("orders"), "read")
        .await;
    let there = env
        .catalog_grant_of(
            role.id,
            "table",
            Some(&["sales"]),
            Some("orders_v2"),
            "read",
        )
        .await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(env.catalog_grant_at(moving).await, None);
    assert_eq!(
        env.catalog_grant_at(there).await,
        at(&["sales"], "orders_v2")
    );
    assert_eq!(env.catalog_grant_events().await[0].2["merged"], json!(true));
}

/// D8: catalog grants need no hold: a held destination name does not refuse
/// a rename that carries only catalog grants.
#[tokio::test]
async fn catalog_grants_need_no_hold() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    let grant = env
        .catalog_grant("table", Some(&["sales"]), Some("orders"), "read")
        .await;
    let _held = env.hold_name("orders_v2").await;
    let (status, body) = env.rename("orders", "orders_v2").await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.catalog_grant_at(grant).await,
        at(&["sales"], "orders_v2")
    );
}

/// D8 guards: a `namespace` grant stays; a rename between two spellings of
/// one name moves nothing.
#[tokio::test]
async fn a_namespace_grant_stays_and_a_case_only_rename_moves_no_catalog_grant() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id")]).await;
    env.create_namespace(&["finance"]).await;
    let ns = env
        .catalog_grant("namespace", Some(&["sales"]), None, "read")
        .await;
    let table = env
        .catalog_grant("table", Some(&["sales"]), Some("orders"), "read")
        .await;
    let _ = env.rename("orders", "ORDERS").await;
    assert_eq!(env.catalog_grant_at(table).await, at(&["sales"], "orders"));
    assert!(env.catalog_grant_events().await.is_empty());
    let source = if env.source("orders").await.is_some() {
        "orders"
    } else {
        "ORDERS"
    };
    let (status, body) = env
        .rename_across((&["sales"], source), (&["finance"], "orders"))
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    assert_eq!(
        env.catalog_grant_at(ns).await,
        Some((Some(vec!["sales".to_string()]), None))
    );
    assert_eq!(
        env.catalog_grant_at(table).await,
        at(&["finance"], "orders")
    );
}

// ── Grants follow a rename, Task 14: recursive namespace drop (D15) ──

/// D15: a recursive drop removes the literal allow grants on the namespace's
/// tables and its `table` catalog grants (children included), with events by
/// the caller; restrictions, schema and pattern scopes, `namespace` catalog
/// grants stay.
#[tokio::test]
async fn a_recursive_drop_purges_allows_and_catalog_grants_but_keeps_restrictions() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    let allow = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "orders"], &["v"])
        .await;
    let column_allow = env
        .perm_grant(
            egret_perm::Effect::Allow,
            &["sales", "orders", "email"],
            &["v"],
        )
        .await;
    let deny = env
        .perm_grant(egret_perm::Effect::Deny, &["sales", "orders"], &["u"])
        .await;
    let mask = env
        .perm_rule(
            egret_perm::RuleKind::Mask {
                mask_type: "MASK_HASH".into(),
                value_expr: None,
            },
            &["sales", "orders", "email"],
        )
        .await;
    let schema_allow = env
        .perm_grant(egret_perm::Effect::Allow, &["sales"], &["v"])
        .await;
    let pattern_allow = env
        .perm_grant(egret_perm::Effect::Allow, &["sales", "ord*"], &["v"])
        .await;
    let table_grant = env
        .catalog_grant("table", Some(&["sales"]), Some("orders"), "read")
        .await;
    let deep_grant = env
        .catalog_grant("table", Some(&["sales", "eu"]), Some("x"), "read")
        .await;
    let ns_grant = env
        .catalog_grant("namespace", Some(&["sales"]), None, "read")
        .await;
    env.recompile_all().await;
    let (_, client) = env.catalog_client("spark-etl").await;
    *env.caller.lock().unwrap() = client.clone();

    let (status, body) = env
        .call("DELETE", "namespaces/sales?recursive=true", None)
        .await;
    assert!(status.is_success(), "drop namespace: {status} {body}");
    let grants: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM perm.grants WHERE id = ANY($1)")
        .bind(vec![allow, column_allow, deny, schema_allow, pattern_allow])
        .fetch_all(&env.db.pool)
        .await
        .expect("grants");
    let mut want = vec![deny, schema_allow, pattern_allow];
    want.sort();
    let mut grants = grants;
    grants.sort();
    assert_eq!(grants, want);
    let rule: i64 = sqlx::query_scalar("SELECT count(*) FROM perm.rules WHERE id = $1")
        .bind(mask)
        .fetch_one(&env.db.pool)
        .await
        .expect("rule");
    assert_eq!(rule, 1, "the mask stays");
    assert_eq!(env.catalog_grant_at(table_grant).await, None);
    assert_eq!(env.catalog_grant_at(deep_grant).await, None);
    assert!(env.catalog_grant_at(ns_grant).await.is_some());

    let deletes: Vec<(String, Value)> = sqlx::query_as(
        "SELECT resource_id, detail FROM audit.audit_log \
          WHERE action = 'perm_grant:delete' AND resource_id = ANY($1)",
    )
    .bind(vec![allow.to_string(), column_allow.to_string()])
    .fetch_all(&env.db.pool)
    .await
    .expect("events");
    assert_eq!(deletes.len(), 2, "{deletes:?}");
    for (_, d) in &deletes {
        assert_eq!(d["trigger"], "iceberg_drop_namespace");
        assert_eq!(d["actor"]["client_id"], json!(client));
    }
    let catalog_deletes = env.catalog_grant_events().await;
    assert_eq!(catalog_deletes.len(), 2, "{catalog_deletes:?}");
    assert!(catalog_deletes
        .iter()
        .all(|(a, _, d)| a == "catalog_grant:delete" && d["actor"]["client_id"] == json!(client)));
    // The served Trino download no longer carries the deleted allows.
    let served = env
        .ranger_get(format!(
            "/plugins/policies/download/{}?lastKnownVersion=-1",
            env.trino_name
        ))
        .await;
    let names: Vec<&str> = served["policies"]
        .as_array()
        .expect("policies")
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    for gone in [allow, column_allow] {
        assert!(
            !names.iter().any(|n| n.contains(&gone.to_string())),
            "{gone} still served: {names:?}"
        );
    }
    assert!(
        names.iter().any(|n| n.contains(&deny.to_string())),
        "{names:?}"
    );
}

/// D15 guard: a plain namespace drop deletes nothing.
#[tokio::test]
async fn a_plain_namespace_drop_deletes_no_grant() {
    let Some(env) = env().await else { return };
    env.create_namespace(&["empty"]).await;
    let allow = env
        .perm_grant(egret_perm::Effect::Allow, &["empty", "t"], &["v"])
        .await;
    let grant = env
        .catalog_grant("table", Some(&["empty"]), Some("t"), "read")
        .await;
    let (status, body) = env.call("DELETE", "namespaces/empty", None).await;
    assert!(status.is_success(), "drop namespace: {status} {body}");
    assert_eq!(env.grant_at(allow).await, ("t".into(), None));
    assert!(env.catalog_grant_at(grant).await.is_some());
}

// ── Grants follow a rename, Task 15: table states at any depth (drift) ──

/// D16, the drift guard of `table_states_ns_via` against the REAL Lakekeeper:
/// a table in `["sales", "eu"]` is live under any spelling of each level; its
/// old name after a rename is missing; single-level answers equal
/// `table_states_via`'s.
#[tokio::test]
async fn table_states_follow_lakekeeper_at_any_depth() {
    use egret_perm_compile::table_columns::{
        table_states_ns_via, table_states_via, NsTableKey, TableKey, TableState,
    };
    let Some(env) = env().await else { return };
    env.create_namespace(&["sales", "eu"]).await;
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales%1Feu/tables",
            Some(json!({"name": "x", "schema": schema(0, &[(1, "id")])})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "create sales.eu.x: {body}");
    env.create_table("orders", &[(1, "id")]).await;
    let key = |ns: &[&str], t: &str| NsTableKey {
        warehouse_id: env.warehouse_id,
        namespace: ns.iter().map(|s| s.to_string()).collect(),
        table: t.into(),
    };
    let mut conn = env.db.pool.acquire().await.expect("acquire");
    let states = table_states_ns_via(
        &mut conn,
        &[
            key(&["sales", "eu"], "x"),
            key(&["SALES", "Eu"], "X"),
            key(&["sales"], "x"),
            key(&["sales", "eu", "x"], "x"),
            key(&["sales"], "orders"),
            key(&["sales\u{1f}eu"], "x"),
        ],
    )
    .await
    .expect("states");
    assert_eq!(
        states,
        vec![
            TableState::Live,
            TableState::Live,
            TableState::Missing,
            TableState::Missing,
            TableState::Live,
            TableState::Missing,
        ]
    );
    drop(conn);
    let (status, body) = env
        .rename_across((&["sales", "eu"], "x"), (&["sales", "eu"], "y"))
        .await;
    assert!(status.is_success(), "rename: {status} {body}");
    let mut conn = env.db.pool.acquire().await.expect("acquire");
    assert_eq!(
        table_states_ns_via(
            &mut conn,
            &[key(&["sales", "eu"], "x"), key(&["sales", "eu"], "y")]
        )
        .await
        .expect("states"),
        vec![TableState::Missing, TableState::Live]
    );
    let single = [
        TableKey {
            warehouse_id: env.warehouse_id,
            schema: "sales".into(),
            table: "orders".into(),
        },
        TableKey {
            warehouse_id: env.warehouse_id,
            schema: "sales".into(),
            table: "nothing".into(),
        },
    ];
    assert_eq!(
        table_states_via(&mut conn, &single).await.expect("states"),
        table_states_ns_via(
            &mut conn,
            &[key(&["sales"], "orders"), key(&["sales"], "nothing")]
        )
        .await
        .expect("states")
    );
}

// ── older versions keep the names of their time ────────────────────────────

impl Env {
    /// A write to `sales.{table}`: snapshot `id`, under the schema `schema_id`.
    async fn write_snapshot(&self, table: &str, id: i64, schema_id: i64) {
        let snapshot = json!({ "updates": [
            { "action": "add-snapshot", "snapshot": {
                "snapshot-id": id, "sequence-number": id, "schema-id": schema_id,
                "timestamp-ms": chrono::Utc::now().timestamp_millis(),
                "manifest-list": format!("s3://stub/snap-{id}.avro"),
                "summary": { "operation": "append" } } },
            { "action": "set-snapshot-ref", "ref-name": "main", "type": "branch",
              "snapshot-id": id }
        ], "requirements": [] });
        let (status, body) = self
            .call_raw(
                "POST",
                &format!("namespaces/sales/tables/{table}"),
                Some(snapshot),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "write: {body}");
    }

    async fn older(
        &self,
        table: &str,
        columns: &[&str],
    ) -> Vec<(String, i64, bool, Option<String>)> {
        let mut conn = self.db.pool.acquire().await.expect("conn");
        let found = egret_perm_compile::older_versions::of_columns_via(
            &mut conn,
            self.warehouse_id,
            "sales",
            table,
            columns,
        )
        .await
        .expect("older versions");
        assert!(found.checked);
        found
            .columns
            .into_iter()
            .map(|c| (c.column, c.snapshots, c.same_column_now, c.renamed_to))
            .collect()
    }
}

/// The drift guard of `older_versions`: what Lakekeeper itself keeps of
/// snapshots and their schemas is what a removed restriction is judged by, and
/// an expired snapshot no longer counts.
#[tokio::test]
async fn older_versions_follow_the_snapshots_lakekeeper_keeps() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email")]).await;
    env.write_snapshot("orders", 71, 0).await;
    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    env.write_snapshot("orders", 72, 1).await;

    let asked = ["Email", "mail", "id", "ghost"];
    let id = ("id".to_string(), 2, true, None);
    let mail = ("mail".to_string(), 1, true, None);
    assert_eq!(
        env.older("ORDERS", &asked).await,
        vec![
            ("email".to_string(), 1, false, Some("mail".to_string())),
            id,
            mail.clone()
        ]
    );
    let expire = json!({ "updates": [{"action": "remove-snapshots", "snapshot-ids": [71]}],
                         "requirements": [] });
    let (status, body) = env
        .call_raw("POST", "namespaces/sales/tables/orders", Some(expire))
        .await;
    assert_eq!(status, StatusCode::OK, "expire: {body}");
    assert_eq!(
        env.older("orders", &asked).await,
        vec![("id".to_string(), 1, true, None), mail]
    );
}

/// Both names of a renamed column are policies from then on, so both count: a
/// rename that would cross a ceiling is refused before it commits, instead of
/// leaving a profile no later change can be compiled for.
#[tokio::test]
async fn a_column_rename_counts_the_name_that_stays() {
    let Some(env) = env().await else { return };
    // One classification with a StarRocks mask on 500 columns, its ceiling.
    let f = fields(500);
    env.create_table("wide", &refs(&f)).await;
    let tag = env.classify_column("wide", &f[0].1).await;
    for (_, column) in &f[1..] {
        env.assign(tag, "wide", column).await;
    }
    let key: String = sqlx::query_scalar("SELECT key FROM tags WHERE id = $1")
        .bind(tag)
        .fetch_one(&env.db.pool)
        .await
        .expect("key");
    // No clearance here: the mask rule alone is counted.
    sqlx::query("DELETE FROM classification_policies WHERE tag_id = $1")
        .bind(tag)
        .execute(&env.db.pool)
        .await
        .expect("no clearance");
    egret_perm::PermStore::new(env.db.pool.clone())
        .create_rule(&egret_perm::Rule {
            id: Uuid::nil(),
            name: unique("wide-mask"),
            kind: egret_perm::RuleKind::Mask {
                mask_type: "MASK_NULL".into(),
                value_expr: None,
            },
            selector: egret_perm::Selector::Tag { key },
            exempt: Default::default(),
        })
        .await
        .expect("rule");
    env.recompile_all().await;
    let _plugins = env.start_plugins().await;
    let before = env.rows().await;

    let mut renamed = f.clone();
    renamed[0].1 = "renamed".into();
    let (status, body) = env.commit_schema("wide", 1, &refs(&renamed)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(message.contains("501"), "{message}");
    assert_eq!(env.rows().await, before);
    env.recompile_all().await;
}

/// Columns renamed before old names kept a classification get it back once;
/// what is removed afterwards stays removed, and no name in use is touched.
#[tokio::test]
async fn older_names_get_their_classification_once() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email"), (3, "a"), (4, "b")])
        .await;
    env.write_snapshot("orders", 81, 0).await;
    // As an older egret left it: renamed, the classification on the new name;
    // `a` and `b` swapped, with only the column now called `b` classified.
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/tables/orders",
            Some(schema_commit(schema(
                1,
                &[(1, "id"), (2, "mail"), (3, "b"), (4, "a")],
            ))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pii = env.classify_column("orders", "mail").await;
    let swapped = env.classify_column("orders", "b").await;
    env.recompile_all().await;
    let tag_version = env.tag_version().await;

    let run = || egret_perm_compile::older_versions::backfill_older_names(&env.db.pool);
    let done = run().await.expect("backfill");
    assert_eq!((done.written, done.refused), (1, 0));
    let both = sorted(vec![
        row(pii, "orders", "email"),
        row(pii, "orders", "mail"),
        row(swapped, "orders", "b"),
    ]);
    assert_eq!(env.rows().await, both);
    assert!(env.tag_version().await > tag_version, "plugins ask again");
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit.audit_log WHERE action = 'tag:assign' AND resource_id = $1",
    )
    .bind(format!("{}:sales.orders.email", env.warehouse_id))
    .fetch_one(&env.db.pool)
    .await
    .expect("audit");
    assert_eq!(audited, 1);

    sqlx::query("DELETE FROM catalog_tag_assignments WHERE tag_id = $1 AND column_name = 'email'")
        .bind(pii)
        .execute(&env.db.pool)
        .await
        .expect("an administrator removes it");
    let done = run().await.expect("second start");
    assert_eq!((done.written, done.refused), (0, 0));
    assert_eq!(env.rows().await.len(), 2);

    // The migration itself may run twice.
    const MIGRATION: &str = include_str!("../../../migrations/0314_older_column_names.sql");
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION)
            .execute(&env.db.pool)
            .await
            .expect("migration 0314");
    }
    assert_eq!(run().await.expect("third start").written, 0);
}

/// A server of an older version, running beside a new one after the list was
/// made, moves a classification without leaving it on the old name: the next
/// run finds the move. A column dropped after its rename counts too.
#[tokio::test]
async fn moves_of_an_older_server_and_dropped_columns_are_found() {
    let Some(env) = env().await else { return };
    env.create_table("orders", &[(1, "id"), (2, "email"), (3, "fax")])
        .await;
    env.write_snapshot("orders", 91, 0).await;
    let raw = |id: i64, fields: &[(i64, &str)]| schema_commit(schema(id, fields));
    for (id, fields) in [
        (1, vec![(1, "id"), (2, "email"), (3, "telefax")]),
        (2, vec![(1, "id"), (2, "email")]),
    ] {
        let (status, body) = env
            .call_raw(
                "POST",
                "namespaces/sales/tables/orders",
                Some(raw(id, &fields)),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let run = || egret_perm_compile::older_versions::backfill_older_names(&env.db.pool);
    // Classified as `telefax`, which only a schema without a snapshot had.
    let fax = env.classify_column("orders", "telefax").await;
    env.recompile_all().await;
    assert_eq!(run().await.expect("first").written, 1);
    assert!(env.rows().await.contains(&row(fax, "orders", "fax")));

    // The older server: `email` renamed, its row moved, the move recorded.
    let (status, body) = env
        .call_raw(
            "POST",
            "namespaces/sales/tables/orders",
            Some(raw(3, &[(1, "id"), (2, "mail")])),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pii = env.classify_column("orders", "mail").await;
    env.recompile_all().await;
    assert_eq!(run().await.expect("nothing recorded").written, 0);
    sqlx::query(
        "INSERT INTO audit.audit_log (kind, action, resource_type, resource_id, detail) \
         VALUES ('mutation', 'tag:move', 'catalog', $1, $2)",
    )
    .bind(format!("{}:sales.orders", env.warehouse_id))
    .bind(json!({
        "before": {"schema": "sales", "table": "orders", "column": "email"},
        "after": {"schema": "sales", "table": "orders", "column": "mail"},
        "tags": [{"id": pii, "name": "x"}], "rows": 1, "kept": [], "source_kept": false,
        "trigger": "iceberg_column_rename",
    }))
    .execute(&env.db.pool)
    .await
    .expect("event");
    assert_eq!(run().await.expect("recorded").written, 1);
    assert!(env.rows().await.contains(&row(pii, "orders", "email")));

    // An administrator removes it. The same move is still inside the time the
    // next run looks back over.
    let remove = || async {
        sqlx::query(
            "DELETE FROM catalog_tag_assignments WHERE tag_id = $1 AND column_name = 'email'",
        )
        .bind(pii)
        .execute(&env.db.pool)
        .await
        .expect("removed");
    };
    remove().await;
    assert_eq!(run().await.expect("after a removal").written, 0);

    // The same when no run wrote it: only the removal is on record.
    sqlx::query("DELETE FROM audit.audit_log WHERE action = 'tag:assign'")
        .execute(&env.db.pool)
        .await
        .expect("forget");
    sqlx::query(
        "INSERT INTO audit.audit_log (kind, action, resource_type, resource_id, detail) \
         VALUES ('mutation', 'tag:unassign', 'catalog', $1, $2)",
    )
    .bind(format!("{}:sales.orders.email", env.warehouse_id))
    .bind(json!({ "tag_id": pii }))
    .execute(&env.db.pool)
    .await
    .expect("event");
    assert_eq!(run().await.expect("after a recorded removal").written, 0);
}

// ── engines on OPA ──────────────────────────────────────────────────────────

impl Env {
    /// The Trino profile and its engine on OPA.
    async fn on_opa(&self) {
        sqlx::query("UPDATE policy.authz_services SET mechanism = 'opa' WHERE id = $1")
            .bind(self.trino_id)
            .execute(&self.db.pool)
            .await
            .expect("mechanism");
        sqlx::query("UPDATE engine_mgmt.engines SET applied_mechanism = 'opa' WHERE id = $1")
            .bind(self.trino_engine)
            .execute(&self.db.pool)
            .await
            .expect("applied mechanism");
    }

    /// One egret process that answers OPA, its rules read again every `period`.
    fn start_opa_replica(
        &self,
        period: Duration,
    ) -> (
        Arc<egret_perm_compile::opa::cache::SnapshotCache>,
        tokio::task::JoinHandle<()>,
    ) {
        let cache = Arc::new(egret_perm_compile::opa::cache::SnapshotCache::default());
        let refresher = egret_perm_compile::opa::cache::spawn_snapshot_refresher(
            cache.clone(),
            self.db.pool.clone(),
            period,
            std::future::pending(),
        );
        (cache, refresher)
    }

    async fn opa_reports(&self, n: i64) {
        for _ in 0..100 {
            let seen: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM policy.opa_replicas WHERE service_id = $1",
            )
            .bind(self.trino_id)
            .fetch_one(&self.db.pool)
            .await
            .expect("replicas");
            if seen == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{n} processes never reported");
    }
}

/// A classified column of an engine on OPA is renamed as soon as egret itself
/// answers from the new rules; no plugin has to poll.
#[tokio::test]
async fn a_column_rename_on_opa_waits_for_egrets_own_rules() {
    let Some(env) = env().await else { return };
    let (_, b) = env.classified_orders().await;
    env.on_opa().await;
    let starrocks = env.start_starrocks_plugin(POLL);
    starrocks.polled().await;
    let (cache, _refresher) = env.start_opa_replica(POLL * 5);
    env.opa_reports(1).await;
    env.probe_reach("namespaces/sales/tables/orders");

    let (status, body) = env
        .commit_schema("orders", 1, &[(1, "id"), (2, "mail")])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(env.rows().await.contains(&row(b, "orders", "mail")));
    // What the process held once the rename was let through.
    let held = cache.held();
    let (_, versions) = held
        .iter()
        .find(|(id, _)| *id == env.trino_id)
        .expect("served");
    let reached = env.reached();
    assert!(
        versions.expect("a snapshot").1 >= reached.tag_version,
        "{versions:?} against {}",
        reached.tag_version
    );
}

/// The rename stays refused, and is undone, while any process that answers OPA
/// may do so from the old rules, or while none reports at all.
#[tokio::test]
async fn a_column_rename_on_opa_is_refused_while_a_process_is_behind() {
    let Some(env) = env_with_limit(Duration::from_secs(3)).await else {
        return;
    };
    let (a, b) = env.classified_orders().await;
    env.on_opa().await;
    let starrocks = env.start_starrocks_plugin(POLL);
    starrocks.polled().await;
    let before = sorted(vec![row(a, "orders", ""), row(b, "orders", "email")]);
    let refused = |status: StatusCode, body: &Value, why: &str| {
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let message = body["error"]["message"].as_str().expect("message");
        assert!(message.contains(why), "{message}");
        assert!(message.ends_with(". Nothing was renamed."), "{message}");
    };
    let renamed = [(1, "id"), (2, "mail")];

    let (status, body) = env.commit_schema("orders", 1, &renamed).await;
    refused(status, &body, egret_policy::NO_OPA_REPLICA);
    assert_eq!(env.rows().await, before);

    // One process is up to date, the other reads its rules once an hour.
    let (_c1, _r1) = env.start_opa_replica(POLL);
    let (_c2, _r2) = env.start_opa_replica(Duration::from_secs(3600));
    env.opa_reports(2).await;
    let (status, body) = env.commit_schema("orders", 1, &renamed).await;
    refused(status, &body, "egret process ");
    assert_eq!(env.rows().await, before);
    assert_eq!(env.source_fields("orders").await.unwrap()[1].1, "email");
}
