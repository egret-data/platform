//! `taskCache` (package #13b): a task's outputs are stored after a SUCCESS run
//! and served to the next run with the same rendered properties.
//!
//! Its own test binary because the file store is a process-global `OnceLock`:
//! `worker.rs` has a test that needs NO store, and these tests install one.
//!
//! Run with:
//!   export DATABASE_URL=postgres://egret:egret@localhost:5442/egret_test
//!   cargo test -p egret-workflow --test task_cache

use std::sync::Mutex;

use egret_metastore::Db;
use egret_workflow::logs::{LogLevel, LogLimits, LogLine};
use egret_workflow::worker::handlers::LogSink;
use egret_workflow::worker::{start_execution, Outcome, Registry, TaskInput};
use uuid::Uuid;

mod common;

async fn seed(pool: &sqlx::PgPool) -> (Db, Uuid) {
    let db = Db { pool: pool.clone() };
    let (ws, _user) = common::seed_workspace(&db).await;
    (db, ws)
}

async fn run_state(pool: &sqlx::PgPool, execution: Uuid, task_id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT state FROM workflow.task_runs WHERE execution_id = $1 AND task_id = $2",
    )
    .bind(execution)
    .bind(task_id)
    .fetch_optional(pool)
    .await
    .expect("read run state")
}

async fn run_outputs(
    pool: &sqlx::PgPool,
    execution: Uuid,
    task_id: &str,
) -> Option<serde_json::Value> {
    sqlx::query_scalar(
        "SELECT outputs FROM workflow.task_runs WHERE execution_id = $1 AND task_id = $2",
    )
    .bind(execution)
    .bind(task_id)
    .fetch_one(pool)
    .await
    .expect("read run outputs")
}

/// Drive `tick` until it claims nothing.
async fn drain_with(pool: &sqlx::PgPool, reg: &dyn Registry) -> usize {
    let mut total = 0;
    for _ in 0..64 {
        let n = egret_workflow::worker::tick(pool, 8, reg)
            .await
            .expect("tick");
        if n == 0 {
            return total;
        }
        total += n;
    }
    panic!("tick never stopped claiming; {total} runs finished");
}

/// A recording [`LogSink`].
#[derive(Debug, Default)]
struct Lines(Mutex<Vec<LogLine>>);

#[async_trait::async_trait]
impl LogSink for Lines {
    async fn write(&self, line: LogLine) {
        self.0.lock().unwrap().push(line);
    }
}

impl Lines {
    /// `(level, message)` of every line about `execution`, in write order.
    fn of(&self, execution: Uuid) -> Vec<(LogLevel, String)> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.execution_id == execution)
            .map(|l| (l.level, l.message.clone()))
            .collect()
    }
}

/// A registry whose output changes on every run: `n` is a counter. A cached
/// task that really skipped its block cannot show a fresh value.
struct Counting {
    sink: std::sync::Arc<Lines>,
    runs: std::sync::atomic::AtomicUsize,
    fail: bool,
}

#[async_trait::async_trait]
impl Registry for Counting {
    async fn run(&self, _task: &TaskInput) -> egret_core::Result<Outcome> {
        let n = self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if self.fail {
            return Ok(Outcome::failed_with("boom"));
        }
        Ok(Outcome::succeeded_with(serde_json::json!({ "n": n })))
    }
    async fn cancel(&self, _task: &TaskInput) -> egret_core::Result<()> {
        Ok(())
    }
    fn log_sink(&self) -> (std::sync::Arc<dyn LogSink>, LogLimits) {
        (self.sink.clone(), LogLimits::default())
    }
}

/// Seed the cache entry the task would have stored: the store half is a later
/// task's, so this test plants the entry the lookup must find.
async fn plant_cache_entry(ws: Uuid, message: &str, outputs: serde_json::Value) {
    let fs = egret_workflow::storage::current().expect("installed");
    let hashed = serde_json::json!({
        "id": "t",
        "type": "io.kestra.plugin.core.log.Log",
        "spec": { "message": message },
    });
    let key = egret_workflow::worker::task_cache::cache_key(&hashed, None);
    egret_workflow::worker::task_cache::store(
        &fs,
        ws,
        "cache/t/cached",
        &key,
        &outputs,
        chrono::Utc::now(),
    )
    .await
    .expect("plant the entry");
}

fn cached_flow(message: &str) -> String {
    format!(
        "id: cached\nnamespace: t\ntasks:\n  - id: t\n    \
         type: io.kestra.plugin.core.log.Log\n    message: {message}\n    \
         taskCache:\n      enabled: true\n"
    )
}

/// Package #13b, after Kestra's `TaskCacheTest`: a `taskCache: {enabled: true}`
/// task with a valid entry does not run its block, re-emits the entry's
/// outputs with SUCCESS, and says so. Its pair: the same flow with a different
/// rendered property finds no entry and runs.
#[sqlx::test(migrations = "../../migrations")]
async fn task_cache_hit_reuses_outputs(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    egret_workflow::storage::install_mem_for_tests();
    let (_db, ws) = seed(&pool).await;
    let reg = Counting {
        sink: std::sync::Arc::new(Lines::default()),
        runs: std::sync::atomic::AtomicUsize::new(0),
        fail: false,
    };
    plant_cache_entry(ws, "hi", serde_json::json!({ "n": 99 })).await;

    let hit = start_execution(&pool, ws, None, &cached_flow("hi"), serde_json::json!({}))
        .await
        .expect("start execution");
    drain_with(&pool, &reg).await;
    assert_eq!(
        run_outputs(&pool, hit, "t").await,
        Some(serde_json::json!({ "n": 99 })),
        "the cached outputs, not a fresh run's"
    );
    assert_eq!(run_state(&pool, hit, "t").await.as_deref(), Some("SUCCESS"));
    assert_eq!(
        reg.runs.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the block never ran"
    );
    assert!(reg
        .sink
        .of(hit)
        .iter()
        .any(|(_, m)| m.contains("existing cache entry")));

    let miss = start_execution(
        &pool,
        ws,
        None,
        &cached_flow("other"),
        serde_json::json!({}),
    )
    .await
    .expect("start execution");
    drain_with(&pool, &reg).await;
    assert_eq!(
        run_outputs(&pool, miss, "t").await,
        Some(serde_json::json!({ "n": 1 }))
    );
    assert!(!reg
        .sink
        .of(miss)
        .iter()
        .any(|(_, m)| m.contains("existing cache entry")));
}

fn counting(fail: bool) -> Counting {
    Counting {
        sink: std::sync::Arc::new(Lines::default()),
        runs: std::sync::atomic::AtomicUsize::new(0),
        fail,
    }
}

fn flow_with_cache(cache: &str) -> String {
    format!(
        "id: cached\nnamespace: t\ntasks:\n  - id: t\n    \
         type: io.kestra.plugin.core.log.Log\n    message: hi\n{cache}"
    )
}

fn stored_line(reg: &Counting, ex: Uuid) -> bool {
    reg.sink
        .of(ex)
        .iter()
        .any(|(_, m)| m.contains("Uploading a cache entry"))
}

/// The real two-run case: run 1 executes and stores, run 2 is served from the
/// entry run 1 left, with run 1's outputs and without running the block.
#[sqlx::test(migrations = "../../migrations")]
async fn task_cache_second_run_hits_first_runs_entry(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    egret_workflow::storage::install_mem_for_tests();
    let (_db, ws) = seed(&pool).await;
    let reg = counting(false);
    let flow = cached_flow("hi");

    let first = start_execution(&pool, ws, None, &flow, serde_json::json!({}))
        .await
        .expect("start execution");
    drain_with(&pool, &reg).await;
    assert_eq!(
        run_outputs(&pool, first, "t").await,
        Some(serde_json::json!({ "n": 1 }))
    );
    assert!(stored_line(&reg, first));

    let second = start_execution(&pool, ws, None, &flow, serde_json::json!({}))
        .await
        .expect("start execution");
    drain_with(&pool, &reg).await;
    assert_eq!(
        run_outputs(&pool, second, "t").await,
        Some(serde_json::json!({ "n": 1 }))
    );
    assert_eq!(reg.runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(!stored_line(&reg, second), "a hit stores nothing");
}

/// D4: only a SUCCESS outcome is cached; a failing task runs again.
#[sqlx::test(migrations = "../../migrations")]
async fn task_cache_failed_is_not_cached(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    egret_workflow::storage::install_mem_for_tests();
    let (_db, ws) = seed(&pool).await;
    let reg = counting(true);
    let flow = cached_flow("hi");
    let mut runs = Vec::new();
    for _ in 0..2 {
        let ex = start_execution(&pool, ws, None, &flow, serde_json::json!({}))
            .await
            .expect("start execution");
        drain_with(&pool, &reg).await;
        assert_eq!(run_state(&pool, ex, "t").await.as_deref(), Some("FAILED"));
        runs.push(ex);
    }
    assert_eq!(reg.runs.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(!stored_line(&reg, runs[0]));
}

/// A `ttl` that has passed makes the entry stale: the block runs again.
#[sqlx::test(migrations = "../../migrations")]
async fn task_cache_ttl_expiry_reexecutes(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    egret_workflow::storage::install_mem_for_tests();
    let (_db, ws) = seed(&pool).await;
    let reg = counting(false);
    let flow = flow_with_cache("    taskCache:\n      enabled: true\n      ttl: PT1S\n");
    let first = start_execution(&pool, ws, None, &flow, serde_json::json!({}))
        .await
        .expect("start execution");
    drain_with(&pool, &reg).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let second = start_execution(&pool, ws, None, &flow, serde_json::json!({}))
        .await
        .expect("start execution");
    drain_with(&pool, &reg).await;
    assert_eq!(
        run_outputs(&pool, first, "t").await,
        Some(serde_json::json!({ "n": 1 }))
    );
    assert_eq!(
        run_outputs(&pool, second, "t").await,
        Some(serde_json::json!({ "n": 2 }))
    );
}

/// `enabled: false` and an absent `taskCache` both never cache.
#[sqlx::test(migrations = "../../migrations")]
async fn task_cache_disabled_or_absent_never_caches(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    egret_workflow::storage::install_mem_for_tests();
    let (_db, ws) = seed(&pool).await;
    let reg = counting(false);
    for cache in ["    taskCache:\n      enabled: false\n", ""] {
        let flow = flow_with_cache(cache);
        for _ in 0..2 {
            let ex = start_execution(&pool, ws, None, &flow, serde_json::json!({}))
                .await
                .expect("start execution");
            drain_with(&pool, &reg).await;
            assert!(!reg
                .sink
                .of(ex)
                .iter()
                .any(|(_, m)| m.contains("cache entry")));
        }
    }
    assert_eq!(reg.runs.load(std::sync::atomic::Ordering::SeqCst), 4);
}
