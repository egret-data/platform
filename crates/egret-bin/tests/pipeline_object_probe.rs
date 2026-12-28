//! `wait.object` against the real [`StorageObjectProbe`]: which storage connection a pipeline
//! may look at, which keys it may ask for, and what it may learn.
//!
//! The rule under test (spec "Authorization"): only a connection bound to a warehouse of the
//! workspace being run; the key goes through the Storage router's `scope_key`, so no
//! traversal in any spelling, nothing under a prefix egret owns in its own bucket; the store
//! is opened only after that, and is asked with `head` or `list_first(.., 2)` only.
//!
//! DB-gated: FAILS without DATABASE_URL (skips only under `EGRET_ALLOW_DB_SKIP`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use egret_bin::pipeline_object_probe::{ConnSecrets, StorageObjectProbe};
use egret_controlplane::{ConnStoreOpener, StorageScope, SystemPrefixes};
use egret_dbt::pipeline_wait::{ObjectProbe, ProbeAnswer, ProbeError, ProbeRequest};
use egret_metastore::Db;
use egret_storage::{Listing, ObjectMeta, ObjectStore, StorageConfig, StorageError};
use uuid::Uuid;

/// The platform's own bucket; its `query-results/`, `apps/` and `workflow/` are egret's.
const PLATFORM: &str = "egret-platform-bucket";
/// A message a real store may put in an error: it must never come out of the probe.
const LEAK: &str = "bucket egret-secret-bucket at https://s3.internal.example:59413 denied";

#[derive(Default)]
struct Store {
    objects: Mutex<BTreeMap<String, u64>>,
    /// `head:<uri>` and `list:<prefix>:<max>`, in order.
    calls: Mutex<Vec<String>>,
    fail: Mutex<bool>,
}

impl Store {
    fn put(&self, key: &str, size: u64) {
        self.objects.lock().unwrap().insert(key.to_string(), size);
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl ObjectStore for Store {
    async fn put(&self, _: &str, _: Vec<u8>) -> Result<(), StorageError> {
        panic!("a probe never writes")
    }
    async fn get(&self, _: &str) -> Result<Vec<u8>, StorageError> {
        panic!("a probe never reads an object")
    }
    async fn delete(&self, _: &str) -> Result<(), StorageError> {
        panic!("a probe never deletes")
    }
    async fn copy(&self, _: &str, _: &str) -> Result<(), StorageError> {
        panic!("a probe never copies")
    }
    async fn list(&self, _: &str, _: Option<&str>) -> Result<Listing, StorageError> {
        panic!("a probe never lists everything")
    }
    async fn list_first(&self, prefix: &str, max: u16) -> Result<Vec<ObjectMeta>, StorageError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("list:{prefix}:{max}"));
        if *self.fail.lock().unwrap() {
            return Err(StorageError::S3(LEAK.into()));
        }
        let mut out: Vec<ObjectMeta> = self
            .objects
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| ObjectMeta {
                key: k.clone(),
                size: *v as i64,
                last_modified: None,
            })
            .collect();
        out.truncate(usize::from(max));
        Ok(out)
    }
    async fn head(&self, uri: &str) -> Result<Option<u64>, StorageError> {
        self.calls.lock().unwrap().push(format!("head:{uri}"));
        if *self.fail.lock().unwrap() {
            return Err(StorageError::S3(LEAK.into()));
        }
        let key = uri.split_once("//").unwrap().1.split_once('/').unwrap().1;
        Ok(self.objects.lock().unwrap().get(key).copied())
    }
}

struct Opener {
    store: Arc<Store>,
    opened: Mutex<u32>,
    refuse: Mutex<bool>,
}
#[async_trait]
impl ConnStoreOpener for Opener {
    async fn open(&self, _: &StorageConfig) -> Result<Arc<dyn ObjectStore>, StorageError> {
        *self.opened.lock().unwrap() += 1;
        if *self.refuse.lock().unwrap() {
            return Err(StorageError::S3(LEAK.into()));
        }
        Ok(self.store.clone())
    }
}

struct Key(Option<&'static str>);
#[async_trait]
impl ConnSecrets for Key {
    async fn secret_key(&self, _: Uuid) -> Option<String> {
        self.0.map(str::to_string)
    }
}

struct World {
    db: Db,
    probe: StorageObjectProbe,
    store: Arc<Store>,
    opener: Arc<Opener>,
    ws: Uuid,
    other_ws: Uuid,
}

async fn workspace(db: &Db) -> Uuid {
    let id = Uuid::new_v4();
    let s = id.simple().to_string();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(format!("ws-{s}"))
        .bind(format!("ws {s}"))
        .execute(&db.pool)
        .await
        .unwrap();
    id
}

/// A storage connection `name` and, when `bound` is a workspace, a warehouse of it.
async fn connection(
    db: &Db,
    name: &str,
    bucket: &str,
    key_prefix: Option<&str>,
    bound: Option<Uuid>,
) {
    // The row only needs to exist: the probe's secret source is a fake.
    let (secret,): (Uuid,) =
        sqlx::query_as("INSERT INTO secrets (kind) VALUES ('storage') RETURNING id")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let (secret_ref,): (Uuid,) = sqlx::query_as(
        "INSERT INTO workspace_secrets (workspace_id, name, secret_ref) \
         VALUES (NULL, $1, $2) RETURNING id",
    )
    .bind(format!("s-{name}"))
    .bind(secret)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO storage.storage_connections \
           (name, provider, region, bucket, key_prefix, access_key, secret_ref, path_style, endpoint) \
         VALUES ($1, 's3', 'us-east-1', $2, $3, 'AK', $4, true, 'https://s3.internal.example:59413') \
         RETURNING id",
    )
    .bind(name)
    .bind(bucket)
    .bind(key_prefix)
    .bind(secret_ref)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    if let Some(ws) = bound {
        sqlx::query(
            "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) VALUES ($1,$2,$3)",
        )
        .bind(format!("wh_{}", Uuid::new_v4().simple()))
        .bind(ws)
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    }
}

async fn world(secret: Option<&'static str>) -> World {
    let url = egret_test_db::url().await.expect("a database");
    let db = Db::connect(&url, 4).await.expect("connect");
    let ws = workspace(&db).await;
    let other_ws = workspace(&db).await;
    let store = Arc::new(Store::default());
    let opener = Arc::new(Opener {
        store: store.clone(),
        opened: Mutex::new(0),
        refuse: Mutex::new(false),
    });
    let probe = StorageObjectProbe {
        db: db.clone(),
        registry: egret_storage::StorageRegistry::new(db.clone()),
        secrets: Arc::new(Key(secret)),
        scope: StorageScope {
            system: SystemPrefixes::new(PLATFORM, ["query-results", "apps/", "workflow/"]),
            opener: opener.clone(),
        },
    };
    World {
        db,
        probe,
        store,
        opener,
        ws,
        other_ws,
    }
}

impl World {
    /// A connection of this workspace's warehouse, with names unique per test.
    async fn bound(&self, bucket: &str, prefix: Option<&str>) -> String {
        let name = format!("c{}", Uuid::new_v4().simple());
        connection(&self.db, &name, bucket, prefix, Some(self.ws)).await;
        name
    }
    async fn ask(
        &self,
        location: &str,
        key: &str,
        min: Option<u64>,
    ) -> Result<ProbeAnswer, ProbeError> {
        self.probe
            .exists(&ProbeRequest {
                workspace: self.ws,
                location,
                key,
                min_size: min,
            })
            .await
    }
    fn opened(&self) -> u32 {
        *self.opener.opened.lock().unwrap()
    }
}

#[tokio::test]
async fn an_object_missing_then_present_is_not_yet_then_found_by_one_head() {
    let w = world(Some("k")).await;
    let c = w.bound("lake", None).await;
    assert_eq!(
        w.ask(&c, "in/_SUCCESS", None).await,
        Ok(ProbeAnswer::NotYet)
    );
    w.store.put("in/_SUCCESS", 0);
    assert_eq!(w.ask(&c, "in/_SUCCESS", None).await, Ok(ProbeAnswer::Found));
    assert_eq!(
        w.store.calls(),
        vec!["head:s3://lake/in/_SUCCESS"; 2],
        "head only, and an empty object is found"
    );
}

#[tokio::test]
async fn min_size_is_at_least_not_more_than() {
    let w = world(Some("k")).await;
    let c = w.bound("lake", None).await;
    w.store.put("f.csv", 99);
    assert_eq!(w.ask(&c, "f.csv", Some(100)).await, Ok(ProbeAnswer::NotYet));
    w.store.put("f.csv", 100);
    assert_eq!(w.ask(&c, "f.csv", Some(100)).await, Ok(ProbeAnswer::Found));
    w.store.put("f.csv", 101);
    assert_eq!(w.ask(&c, "f.csv", Some(100)).await, Ok(ProbeAnswer::Found));
}

#[tokio::test]
async fn a_prefix_is_found_by_one_object_under_it_and_a_placeholder_does_not_count() {
    let w = world(Some("k")).await;
    let c = w.bound("lake", None).await;
    assert_eq!(w.ask(&c, "in/", None).await, Ok(ProbeAnswer::NotYet));
    w.store.put("in/", 0);
    assert_eq!(
        w.ask(&c, "in/", None).await,
        Ok(ProbeAnswer::NotYet),
        "a zero byte object named like the folder is the folder, not data"
    );
    w.store.put("in/part-0", 5);
    assert_eq!(w.ask(&c, "in/", None).await, Ok(ProbeAnswer::Found));
    w.store.put("in/a", 5);
    assert_eq!(w.ask(&c, "in/", None).await, Ok(ProbeAnswer::Found));
    assert!(
        w.store.calls().iter().all(|c| c == "list:in/:2"),
        "{:?}: a listing asks for two keys, never for a thousand, and never head",
        w.store.calls()
    );
}

#[tokio::test]
async fn a_connection_of_another_workspace_is_unknown_and_the_store_stays_closed() {
    let w = world(Some("k")).await;
    // Browsable by anyone with storage:read, but a warehouse of the OTHER workspace holds it.
    let name = format!("c{}", Uuid::new_v4().simple());
    connection(&w.db, &name, "lake", None, Some(w.other_ws)).await;
    assert_eq!(
        w.ask(&name, "a", None).await,
        Err(ProbeError::LocationUnknown)
    );
    assert_eq!(w.opened(), 0);
    assert!(w.store.calls().is_empty());
}

#[tokio::test]
async fn a_connection_no_warehouse_uses_is_unknown_even_in_a_shared_name() {
    let w = world(Some("k")).await;
    let name = format!("c{}", Uuid::new_v4().simple());
    connection(&w.db, &name, "lake", None, None).await;
    assert_eq!(
        w.ask(&name, "a", None).await,
        Err(ProbeError::LocationUnknown)
    );
    assert_eq!(
        w.ask("never-existed", "a", None).await,
        Err(ProbeError::LocationUnknown)
    );
    assert_eq!(w.opened(), 0);
}

#[tokio::test]
async fn a_connection_bound_to_both_workspaces_is_probeable_by_each() {
    let w = world(Some("k")).await;
    let name = format!("c{}", Uuid::new_v4().simple());
    connection(&w.db, &name, "lake", None, Some(w.other_ws)).await;
    let (id,): (Uuid,) = sqlx::query_as("SELECT id FROM storage.storage_connections WHERE name=$1")
        .bind(&name)
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) VALUES ($1,$2,$3)",
    )
    .bind(format!("wh_{}", Uuid::new_v4().simple()))
    .bind(w.ws)
    .bind(id)
    .execute(&w.db.pool)
    .await
    .unwrap();
    assert_eq!(w.ask(&name, "a", None).await, Ok(ProbeAnswer::NotYet));
}

#[tokio::test]
async fn a_key_under_a_prefix_egret_owns_is_refused_in_every_spelling_before_the_store_opens() {
    let w = world(Some("k")).await;
    let c = w.bound(PLATFORM, None).await;
    for key in [
        "query-results/u/1.parquet",
        "query-results",
        "QUERY-RESULTS/x",
        "Apps/x",
        "apps/x",
        "workflow/x",
        "%71uery-results/x",
        "%2571uery-results/x",
        "apps/",
    ] {
        assert_eq!(
            w.ask(&c, key, None).await,
            Err(ProbeError::NotPermitted),
            "{key}"
        );
    }
    assert_eq!(w.opened(), 0);
    // Elsewhere in that bucket is fine.
    assert_eq!(w.ask(&c, "landing/x", None).await, Ok(ProbeAnswer::NotYet));
}

#[tokio::test]
async fn the_same_key_in_a_connection_that_does_not_hold_the_platform_bucket_is_fine() {
    let w = world(Some("k")).await;
    let c = w.bound("customer-bucket", None).await;
    w.store.put("apps/x", 3);
    assert_eq!(w.ask(&c, "apps/x", None).await, Ok(ProbeAnswer::Found));
}

#[tokio::test]
async fn a_key_prefix_makes_the_check_relative_and_the_request_is_prefix_plus_key() {
    let w = world(Some("k")).await;
    let c = w.bound("lake", Some("sandbox")).await;
    w.store.put("sandbox/a/b.csv", 1);
    assert_eq!(w.ask(&c, "a/b.csv", None).await, Ok(ProbeAnswer::Found));
    assert_eq!(w.store.calls(), vec!["head:s3://lake/sandbox/a/b.csv"]);
    // Nothing reaches out of it.
    for key in ["../x", "a/../../x", "%2e%2e/x", "a//b", "a\\b", "/a"] {
        assert_eq!(
            w.ask(&c, key, None).await,
            Err(ProbeError::KeyInvalid),
            "{key}"
        );
    }
    assert_eq!(
        w.store.calls().len(),
        1,
        "a refused key never reaches the store"
    );
    // A connection whose Key prefix IS a system prefix of the platform bucket.
    let p = w.bound(PLATFORM, Some("apps")).await;
    assert_eq!(w.ask(&p, "x", None).await, Err(ProbeError::NotPermitted));
}

#[tokio::test]
async fn every_key_that_breaks_the_rules_is_refused_with_zero_store_calls() {
    let w = world(Some("k")).await;
    let c = w.bound("lake", None).await;
    for key in [
        "../x",
        "a/../x",
        "a/%2e%2e/x",
        "a/%252e%252e/x",
        "a//b",
        "a\\b",
        "a/%5cb",
        "/a",
        "a/./b",
        "a/\u{7}b",
        "",
        "/",
    ] {
        assert_eq!(
            w.ask(&c, key, None).await,
            Err(ProbeError::KeyInvalid),
            "{key:?}"
        );
    }
    assert_eq!(w.opened(), 0);
    assert!(w.store.calls().is_empty());
}

#[tokio::test]
async fn check_applies_the_same_rules_without_opening_a_store() {
    let w = world(Some("k")).await;
    let c = w.bound(PLATFORM, None).await;
    let req = |location: &'static str, key: &'static str| ProbeRequest {
        workspace: w.ws,
        location,
        key,
        min_size: None,
    };
    let c: &'static str = Box::leak(c.into_boxed_str());
    assert_eq!(w.probe.check(&req(c, "ok/x")).await, Ok(()));
    assert_eq!(
        w.probe.check(&req(c, "apps/x")).await,
        Err(ProbeError::NotPermitted)
    );
    assert_eq!(
        w.probe.check(&req(c, "../x")).await,
        Err(ProbeError::KeyInvalid)
    );
    assert_eq!(
        w.probe.check(&req("nope", "ok")).await,
        Err(ProbeError::LocationUnknown)
    );
    assert_eq!(w.opened(), 0);
}

#[tokio::test]
async fn a_connection_deleted_between_release_and_run_is_unknown() {
    let w = world(Some("k")).await;
    let c = w.bound("lake", None).await;
    assert_eq!(w.ask(&c, "a", None).await, Ok(ProbeAnswer::NotYet));
    sqlx::query("UPDATE storage.storage_connections SET name = $2 WHERE name = $1")
        .bind(&c)
        .bind(format!("renamed{}", Uuid::new_v4().simple()))
        .execute(&w.db.pool)
        .await
        .unwrap();
    assert_eq!(w.ask(&c, "a", None).await, Err(ProbeError::LocationUnknown));
}

/// Captures what `tracing` prints on this thread.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn a_store_that_fails_is_unavailable_and_nothing_it_said_comes_out() {
    let w = world(Some("k")).await;
    let c = w.bound("egret-secret-bucket", None).await;
    // Capture only the asks: the test's own setup SQL names the bucket and endpoint.
    let cap = Capture::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(cap.clone())
            .without_time()
            // Everything egret logs; not sqlx's own statement text and timings.
            .with_env_filter("trace,sqlx=off")
            .finish(),
    );
    *w.store.fail.lock().unwrap() = true;
    let a = w.ask(&c, "x/y.csv", None).await;
    let b = w.ask(&c, "x/", None).await;
    *w.opener.refuse.lock().unwrap() = true;
    let d = w.ask(&c, "x/y.csv", None).await;
    for r in [&a, &b, &d] {
        assert_eq!(*r, Err(ProbeError::Unavailable));
    }
    let seen = format!(
        "{a:?}{b:?}{d:?}{}",
        String::from_utf8_lossy(&cap.0.lock().unwrap())
    );
    for secret in [
        "egret-secret-bucket",
        "s3.internal.example",
        "59413",
        "x/y.csv",
        "denied",
    ] {
        assert!(!seen.contains(secret), "{secret} leaked: {seen}");
    }
}

#[tokio::test]
async fn a_connection_without_a_readable_secret_is_unavailable_not_a_panic() {
    let w = world(None).await;
    let c = w.bound("lake", None).await;
    assert_eq!(w.ask(&c, "a", None).await, Err(ProbeError::Unavailable));
    assert_eq!(w.opened(), 0);
}
