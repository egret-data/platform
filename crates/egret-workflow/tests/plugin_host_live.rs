//! **W5b Task 6: Kestra plugin tasks through the real worker, the real Docker
//! runner and the real plugin host image** (`egret-plugin-host:dev`).
//!
//! Gated: every test is `#[ignore]`, and runs with
//!
//! ```bash
//! EGRET_PLUGIN_HOST_LIVE=1 DATABASE_URL=… \
//!   cargo test -p egret-workflow --test plugin_host_live -- --ignored --test-threads=1
//! ```
//!
//! Run with `--ignored` but without `EGRET_PLUGIN_HOST_LIVE=1`, a test FAILS
//! (it does not pass having asserted nothing). The Trino and StarRocks legs
//! print `SKIPPED: <reason>` when their engine is unavailable; the Postgres
//! leg is never skipped.
//!
//! Each test is a `#[sqlx::test]`: a scratch database, so the runtime's
//! global claim sees only this test's runs, and **the closing scan covers
//! every row of every `workflow.*` table in that database**.
//!
//! The engines are reached from the plugin container at
//! `host.docker.internal:<published port>` (Docker Desktop). Images are the
//! Task 1 pins (`oracle-exec/docker-compose.w5b.yml`).

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egret_metastore::Db;
use egret_secrets::{Crypto, SecretStore, WorkspaceSecretStore};
use egret_workflow::logs::LogLimits;
use egret_workflow::runners::secrets::{SecretError, SecretSource};
use egret_workflow::runtime::{spawn_with_logs, RuntimeConfig};
use egret_workflow::scripts::RunnerKind;
use egret_workflow::storage::FileStore;
use egret_workflow::worker::commands::DockerRunner;
use egret_workflow::worker::handlers::kestra::{register, KestraRuntime};
use egret_workflow::worker::handlers::script::PgFeatureState;
use egret_workflow::worker::{start_execution, Handlers};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const GATE: &str = "EGRET_PLUGIN_HOST_LIVE";
const HOST_IMAGE: &str = "egret-plugin-host:dev";
const PG_IMAGE: &str =
    "postgres:18@sha256:4ef4dbc939d61acea57712655ddb4b4ab27419c913f94cca0cd57cb3ea3c2280";
const TRINO_IMAGE: &str =
    "trinodb/trino@sha256:db58cc93e593a2706553745f276bb119c9810e69918be56ecde088ba7ccb0534";
const STARROCKS_IMAGE: &str =
    "starrocks/allin1-ubuntu@sha256:faf7ce9c24d9c29c9431b4e8cbd4bb7a74cd169907c63f0c5ebaacc7f9df276b";

/// The Postgres target's password: the workspace secret's value. Written
/// nowhere in this file's flows -- they say `secret('pg', …)`.
const PG_PASSWORD: &str = "w5bT6-Pw-9f3c1e";

fn gate() {
    assert_eq!(
        std::env::var(GATE).as_deref(),
        Ok("1"),
        "set {GATE}=1 to run the plugin host live tests (Docker, {HOST_IMAGE}, {PG_IMAGE})"
    );
}

async fn docker(args: &[&str]) -> (bool, String) {
    let out = Command::new("docker")
        .args(args)
        .output()
        .await
        .expect("docker on PATH");
    let mut text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() {
        text.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    (out.status.success(), text)
}

/// The raw output of the first container labelled with `exec`, followed from
/// the moment it appears until it stops (`docker logs -f`). Empty if none
/// appeared within two minutes -- the caller asserts on content, so an empty
/// capture fails it rather than passing vacuously.
async fn container_output(exec: Uuid) -> String {
    let label = format!("label=egret.io/execution-id={exec}");
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let (_, ids) = docker(&["ps", "-aq", "--filter", &label]).await;
        let id = ids
            .lines()
            .next()
            .filter(|l| !l.is_empty())
            .map(str::to_string);
        // Not while it is only `created`: `docker logs -f` on a container that
        // has not started returns at once, empty.
        let started = match &id {
            Some(id) => {
                let (_, status) = docker(&["inspect", "-f", "{{.State.Status}}", id]).await;
                status != "created"
            }
            None => false,
        };
        if let (Some(id), true) = (id.as_deref(), started) {
            let out = Command::new("docker")
                .args(["logs", "-f", id])
                .output()
                .await
                .expect("docker logs");
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            return text;
        }
        if Instant::now() > deadline {
            return String::new();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A container removed on drop.
struct Engine {
    name: String,
    port: u16,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .args(["rm", "--force", &self.name])
            .output();
    }
}

/// `docker run -d -P` and the host port published for `inner`.
async fn start_engine(image: &str, inner: u16, extra: &[&str]) -> Result<Engine, String> {
    start_engine_with(image, inner, extra, &[]).await
}

/// [`start_engine`] with `cmd` after the image: the server's own arguments.
async fn start_engine_with(
    image: &str,
    inner: u16,
    extra: &[&str],
    cmd: &[&str],
) -> Result<Engine, String> {
    let name = format!("egret-w5b-t6-{}", Uuid::new_v4().simple());
    let port_spec = format!("127.0.0.1::{inner}");
    let mut args = vec!["run", "-d", "--name", &name, "-p", &port_spec];
    args.extend_from_slice(extra);
    args.push(image);
    args.extend_from_slice(cmd);
    let (ok, out) = docker(&args).await;
    if !ok {
        return Err(format!("docker run {image}: {out}"));
    }
    let mut engine = Engine { name, port: 0 };
    let (ok, out) = docker(&["port", &engine.name, &inner.to_string()]).await;
    if !ok {
        return Err(format!("docker port: {out}"));
    }
    engine.port = out
        .lines()
        .next()
        .and_then(|l| l.rsplit(':').next())
        .and_then(|p| p.parse().ok())
        .ok_or_else(|| format!("no published port in {out:?}"))?;
    Ok(engine)
}

async fn start_postgres() -> Engine {
    start_postgres_with(&[]).await
}

/// [`start_postgres`] with the server's `-c name=value` arguments.
async fn start_postgres_with(server_args: &[&str]) -> Engine {
    gate();
    let pw = format!("POSTGRES_PASSWORD={PG_PASSWORD}");
    let pg = start_engine_with(
        PG_IMAGE,
        5432,
        &[
            "-e",
            "POSTGRES_USER=w5b",
            "-e",
            "POSTGRES_DB=w5b",
            "-e",
            &pw,
        ],
        server_args,
    )
    .await
    .expect("the Postgres target starts");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (ok, _) = docker(&[
            "exec", &pg.name, "psql", "-U", "w5b", "-d", "w5b", "-tAc", "SELECT 1",
        ])
        .await;
        if ok {
            // The image's init restarts the server once; give it a moment.
            tokio::time::sleep(Duration::from_secs(2)).await;
            let (ok, _) = docker(&[
                "exec", &pg.name, "psql", "-U", "w5b", "-d", "w5b", "-tAc", "SELECT 1",
            ])
            .await;
            if ok {
                return pg;
            }
        }
        assert!(Instant::now() < deadline, "Postgres did not come up");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn psql(pg: &Engine, sql: &str) -> String {
    let (ok, out) = docker(&[
        "exec", &pg.name, "psql", "-U", "w5b", "-d", "w5b", "-tAc", sql,
    ])
    .await;
    assert!(ok, "psql {sql}: {out}");
    out
}

/// `secret()` over the real `workspace_secrets`, as egret-bin's
/// `WorkspaceSecretSource` (this crate cannot depend on egret-bin).
struct StoreSource(WorkspaceSecretStore);

#[async_trait::async_trait]
impl SecretSource for StoreSource {
    async fn get(&self, ws: Uuid, name: &str) -> Result<BTreeMap<String, String>, SecretError> {
        match self.0.resolve_typed_by_name(ws, name).await {
            Ok(t) => Ok(t.data),
            Err(egret_secrets::SecretsError::NotFound) => {
                Err(SecretError::NotFound { name: name.into() })
            }
            Err(e) => Err(SecretError::Unavailable {
                name: name.into(),
                reason: e.to_string(),
            }),
        }
    }
}

struct Fx {
    db: Db,
    ws: Uuid,
    user: egret_core::UserId,
    store: WorkspaceSecretStore,
    /// Internal storage for the runner and the plugin bridge (W9a Task 9);
    /// `None` is W5b's shape.
    files: Option<Arc<FileStore>>,
}

async fn fx(pool: &sqlx::PgPool) -> Fx {
    let db = Db { pool: pool.clone() };
    let (ws, user) = common::seed_workspace(&db).await;
    common::enable_feature(&db, ws, "workflow_containers").await;
    common::enable_feature(&db, ws, "workflow_kestra_plugins").await;
    common::grant(&db, ws, user, &["workflow:read"]).await;
    let crypto = Crypto::new(b"0123456789abcdef0123456789abcdef").unwrap();
    let store = WorkspaceSecretStore::new(db.clone(), SecretStore::new(db.clone(), Some(crypto)));
    Fx {
        db,
        ws,
        user,
        store,
        files: None,
    }
}

impl Fx {
    async fn secret(&self, name: &str, pairs: &[(&str, &str)]) {
        let data: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        self.store
            .create_typed(Some(self.ws), name, None, "kubernetes.io/basic-auth", &data)
            .await
            .expect("create secret");
    }

    /// The production registry's shape: core tasks + the plugin handler over
    /// a real `DockerRunner`, the real feature state, no `plugin_configurations`
    /// (no `kestra` entry allows the whole catalog; no `allowed-images`
    /// anywhere, which would refuse every script image).
    fn handlers(&self, kill_grace_s: u64) -> Handlers {
        let mut h = Handlers::with_core_tasks(egret_workflow::storage::current());
        register(
            &mut h,
            Arc::new(KestraRuntime {
                runner: Arc::new({
                    let r = DockerRunner::new()
                        .with_logs(egret_workflow::logs::LogRepo::new(self.db.pool.clone()));
                    match &self.files {
                        Some(files) => r.with_files(files.clone()),
                        None => r,
                    }
                }),
                runner_kind: RunnerKind::Docker,
                features: Arc::new(PgFeatureState::new(self.db.pool.clone())),
                plugin_configurations: Default::default(),
                host: egret_config::PluginHostConfig {
                    image: Some(HOST_IMAGE.into()),
                    kill_grace_s,
                    ..Default::default()
                },
                secrets: Arc::new(StoreSource(self.store.clone())),
                files: self.files.clone(),
                // W9b Task 10: namespace files resolve on the test's database.
                pool: self.files.as_ref().map(|_| self.db.pool.clone()),
            }),
        );
        h
    }

    /// Run `source` to a terminal state through `spawn_with_logs`, then stop
    /// the runtime (its join drains the log writer).
    async fn run(&self, source: &str, kill_grace_s: u64, within: Duration) -> Uuid {
        self.run_capturing(source, kill_grace_s, within, false)
            .await
            .0
    }

    /// [`Fx::run`], and with `capture`, what the plugin container printed as
    /// Docker keeps it (`docker logs -f`, stdout and stderr, read while the
    /// container exists): the text `kubectl logs` or a log shipper would see
    /// (fix round 1, I1).
    async fn run_capturing(
        &self,
        source: &str,
        kill_grace_s: u64,
        within: Duration,
        capture: bool,
    ) -> (Uuid, Option<String>) {
        let exec = start_execution(&self.db.pool, self.ws, None, source, serde_json::json!({}))
            .await
            .expect("start execution");
        let captured = capture.then(|| tokio::spawn(container_output(exec)));
        let cancel = CancellationToken::new();
        let rt = spawn_with_logs(
            self.db.pool.clone(),
            self.handlers(kill_grace_s),
            RuntimeConfig {
                enabled: true,
                tick_interval: Duration::from_millis(100),
                batch: 4,
                max_concurrent_runs: 8,
                reaper_interval: Duration::from_secs(3600),
                working_timeout: Duration::from_secs(3600),
                container_default_timeout: egret_workflow::worker::DEFAULT_CONTAINER_TIMEOUT,
                kill_poll: egret_workflow::worker::DEFAULT_KILL_POLL,
                shutdown_drain: egret_workflow::runtime::DEFAULT_SHUTDOWN_DRAIN,
                scheduler_enabled: false,
                trigger_interval: Duration::from_secs(3600),
                log_limits: LogLimits::default(),
                log_retention_days: 0,
            },
            cancel.clone(),
        );
        let start = Instant::now();
        loop {
            let state: String =
                sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
                    .bind(exec)
                    .fetch_one(&self.db.pool)
                    .await
                    .unwrap();
            if ["SUCCESS", "FAILED", "WARNING", "KILLED"].contains(&state.as_str()) {
                break;
            }
            assert!(
                start.elapsed() < within,
                "execution still {state} after {within:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(60), rt.join())
            .await
            .expect("the runtime stops");
        let output = match captured {
            Some(h) => Some(
                tokio::time::timeout(Duration::from_secs(60), h)
                    .await
                    .expect("docker logs ends")
                    .expect("the capture task"),
            ),
            None => None,
        };
        (exec, output)
    }

    async fn task_run(
        &self,
        exec: Uuid,
        task: &str,
    ) -> (String, Option<serde_json::Value>, Option<String>) {
        sqlx::query_as(
            "SELECT state, outputs, message FROM workflow.task_runs \
              WHERE execution_id = $1 AND task_id = $2",
        )
        .bind(exec)
        .bind(task)
        .fetch_one(&self.db.pool)
        .await
        .expect("the task run")
    }
}

/// **Every column of every `workflow.*` table, as text, for `needle`.**
/// Returns `(rows scanned, cells scanned, matches)`.
async fn scan_workflow_schema(pool: &sqlx::PgPool, needle: &str) -> (i64, i64, Vec<String>) {
    let cols: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.table_name::text, c.column_name::text FROM information_schema.columns c \
           JOIN information_schema.tables t \
             ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
          WHERE c.table_schema = 'workflow' AND t.table_type = 'BASE TABLE' \
          ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .expect("columns");
    assert!(!cols.is_empty(), "the workflow schema has columns");
    let mut rows = 0i64;
    let mut cells = 0i64;
    let mut hits = Vec::new();
    let mut tables: Vec<&str> = cols.iter().map(|(t, _)| t.as_str()).collect();
    tables.dedup();
    for t in &tables {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM workflow.\"{t}\""
        )))
        .fetch_one(pool)
        .await
        .expect("count");
        rows += n;
    }
    for (t, c) in &cols {
        let (n, hit): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT count(\"{c}\"), count(*) FILTER (WHERE strpos(\"{c}\"::text, $1) > 0) \
               FROM workflow.\"{t}\""
        )))
        .bind(needle)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("scan {t}.{c}: {e}"));
        cells += n;
        if hit > 0 {
            hits.push(format!("{t}.{c}: {hit}"));
        }
    }
    (rows, cells, hits)
}

/// The scan, asserted, and printed beside what it examined.
async fn assert_no_secret_stored(pool: &sqlx::PgPool, needle: &str) {
    let (rows, cells, hits) = scan_workflow_schema(pool, needle).await;
    println!(
        "DB SCAN: {} matches for the secret in {rows} rows / {cells} non-null cells of every \
         workflow.* table",
        hits.len()
    );
    assert!(rows > 0, "the scan must examine rows to mean anything");
    assert!(hits.is_empty(), "the secret's value is stored: {hits:?}");
}

fn pg_flow(id: &str, port: u16, sql: &str, extra: &str) -> String {
    format!(
        "id: {id}\nnamespace: w5b\ntasks:\n  - id: q\n    type: kestra.io.kestra.plugin.jdbc.postgresql.Query\n    \
         url: jdbc:postgresql://host.docker.internal:{port}/w5b\n    \
         username: \"{{{{ secret('pg', subkey='username') }}}}\"\n    \
         password: \"{{{{ secret('pg', subkey='password') }}}}\"\n    \
         sql: \"{sql}\"\n{extra}"
    )
}

/// An unexported `DATABASE_URL` does not skip the `#[sqlx::test]`s below — it
/// silently points them at the database `.env` names, which is the DEV one.
/// Not `#[ignore]`d, so the plain `cargo test` run checks it. See
/// `egret_test_db::assert_database_url_is_exported`.
#[test]
fn database_url_is_exported_rather_than_read_from_dotenv() {
    egret_test_db::assert_database_url_is_exported();
}

/// **A timed-out `pg_sleep(600)`**: FAILED with W11's `Timeout after …`, and
/// the query is gone from `pg_stat_activity` 20 s later -- the host's
/// shutdown hook called `kill()`, which Postgres honours (Task 1). The scan
/// closes it. (StarRocks's `kill()` blocks, spec §12: not asserted.)
///
/// **The budget is 30 s, not 5 s, and the server log must show the query
/// was sent.** The budget covers the JVM's boot: ~3.6 s to the plugin's
/// connect on an idle machine, over 5 s at load average 35-49 (W5b Task 6
/// fix 1, measured). A SIGTERM that lands before the host registered its
/// hook ends the JVM (exit 143) with nothing sent -- nothing to cancel,
/// correctly -- and a 5 s budget then failed this test on "no cancel line"
/// 10 runs in 16 while measuring nothing. Hence the `sent` assertion first:
/// a boot slower than the budget fails as that, never as a missing cancel.
#[sqlx::test(migrations = "../../migrations")]
#[ignore = "needs EGRET_PLUGIN_HOST_LIVE=1, Docker and egret-plugin-host:dev"]
async fn a_timed_out_query_is_cancelled_on_postgres(pool: sqlx::PgPool) {
    gate();
    // Every statement and connection in the server's log, with times: whether
    // the query was ever SENT is read from it, not inferred.
    let pg = start_postgres_with(&[
        "-c",
        "log_statement=all",
        "-c",
        "log_connections=on",
        "-c",
        "log_disconnections=on",
        "-c",
        "log_line_prefix=%m [%p] ",
    ])
    .await;
    let fx = fx(&pool).await;
    fx.secret("pg", &[("username", "w5b"), ("password", PG_PASSWORD)])
        .await;
    let started = Instant::now();
    println!("EXEC START (UTC): {}", chrono::Utc::now());
    let exec = fx
        .run(
            &pg_flow(
                "pg_sleep",
                pg.port,
                "SELECT pg_sleep(600)",
                "    timeout: PT30S\n",
            ),
            15,
            Duration::from_secs(120),
        )
        .await;
    println!("TIMEOUT: execution terminal after {:?}", started.elapsed());
    let (state, _, message) = fx.task_run(exec, "q").await;
    assert_eq!(state, "FAILED");
    assert_eq!(message.as_deref(), Some("Timeout after 00:00:30.000"));

    tokio::time::sleep(Duration::from_secs(20)).await;
    let sleeping = psql(
        &pg,
        "SELECT count(*) FROM pg_stat_activity WHERE query LIKE 'SELECT pg_sleep%' AND state = 'active'",
    )
    .await;
    let (_, log) = docker(&["logs", &pg.name]).await;
    let (_, err_log) = {
        let o = std::process::Command::new("docker")
            .args(["logs", &pg.name])
            .output()
            .expect("docker logs");
        (true, String::from_utf8_lossy(&o.stderr).to_string())
    };
    let server_log = format!("{log}\n{err_log}");
    let cancelled = server_log.contains("canceling statement due to user request");
    let sent = server_log
        .lines()
        .filter(|l| l.contains("execute <unnamed>: SELECT pg_sleep(600)"))
        .count();
    println!("PG_STAT_ACTIVITY pg_sleep active 20 s later: {sleeping}; server log cancel line: {cancelled}; query sent: {sent}");
    for l in server_log.lines().filter(|l| {
        l.contains("host=172.") || l.contains("execute <unnamed>") || l.contains("canceling")
    }) {
        println!("PG LOG: {l}");
    }
    assert_eq!(
        sleeping.trim(),
        "0",
        "the query outlived its timed-out task"
    );
    assert_eq!(
        sent, 1,
        "the query was never sent: the budget ran out before the JVM reached it, so there \
         was nothing to cancel and this run measured nothing"
    );
    assert!(
        cancelled,
        "the query was cancelled by the plugin's kill(), not by a dropped socket"
    );

    // Nothing of the attempt's container is left.
    let (_, left) = docker(&[
        "ps",
        "-a",
        "--filter",
        "name=egret-",
        "--format",
        "{{.Names}} {{.Image}}",
    ])
    .await;
    assert!(
        !left.lines().any(|l| l.contains(HOST_IMAGE)),
        "the plugin container was removed: {left}"
    );

    assert_no_secret_stored(&pool, PG_PASSWORD).await;
    drop(pg);
}

// ---------------------------------------------------------------------------
// W9a Task 9: plugins read and write internal storage through egret
// ---------------------------------------------------------------------------

/// RustFS under a throwaway prefix `w9a-t9-test/<uuid>/`, from the four
/// `EGRET_TEST_S3_*` (the gate: this test is RustFS-gated and FAILS without
/// them, as it does without [`GATE`]).
async fn rustfs_files() -> Arc<FileStore> {
    rustfs_files_under("w9a-t9-test").await
}

/// [`rustfs_files`] under `root/<uuid>/`.
async fn rustfs_files_under(root: &str) -> Arc<FileStore> {
    let need = |k: &str| {
        std::env::var(k).unwrap_or_else(|_| {
            panic!("set {k} (and the other EGRET_TEST_S3_*) to run the plugin storage live test")
        })
    };
    let cfg = egret_storage::StorageConfig {
        endpoint: Some(need("EGRET_TEST_S3_ENDPOINT")),
        region: "us-east-1".into(),
        bucket: need("EGRET_TEST_S3_BUCKET"),
        access_key: need("EGRET_TEST_S3_KEY"),
        secret_key: need("EGRET_TEST_S3_SECRET"),
        path_style: true,
    };
    let store = egret_storage::S3Store::new(&cfg)
        .await
        .expect("an S3 store");
    Arc::new(FileStore {
        store: Arc::new(store),
        bucket: cfg.bucket,
        prefix: format!("{root}/{}/", Uuid::new_v4()),
        caps: egret_workflow::storage::Caps::default(),
        retention_days: 30,
    })
}

/// Delete, by exact key, every object under `files`' throwaway prefix --
/// never a prefix delete, never outside `w9a-t9-test/` (W9a Task 9) or
/// `w9b-t10-test/` (W9b Task 10). Returns the count.
async fn forget(files: &FileStore) -> usize {
    assert!(
        files.prefix.starts_with("w9a-t9-test/") || files.prefix.starts_with("w9b-t10-test/"),
        "{}",
        files.prefix
    );
    let listed = files.store.list(&files.prefix, None).await.expect("list");
    for o in &listed.objects {
        assert!(o.key.starts_with(&files.prefix), "{}", o.key);
        files
            .store
            .delete(&format!("s3://{}/{}", files.bucket, o.key))
            .await
            .expect("delete by exact key");
    }
    listed.objects.len()
}

/// The three connection lines of a Postgres plugin task at `port`.
fn pg_conn(port: u16) -> String {
    format!(
        "    url: jdbc:postgresql://host.docker.internal:{port}/w5b\n    \
         username: \"{{{{ secret('pg', subkey='username') }}}}\"\n    \
         password: \"{{{{ secret('pg', subkey='password') }}}}\"\n"
    )
}

/// `docker exec … mysql -e` against a throwaway StarRocks.
async fn sr_sql(sr: &Engine, sql: &str) -> (bool, String) {
    docker(&[
        "exec",
        &sr.name,
        "mysql",
        "-h127.0.0.1",
        "-P9030",
        "-uroot",
        "-N",
        "-e",
        sql,
    ])
    .await
}

// ---------------------------------------------------------------------------
// W9b Task 10: plugins read namespace files through egret
// ---------------------------------------------------------------------------

/// Write `body` at `path` of namespace `ns` in `ws`, as the API does.
async fn write_namespace_file(
    pool: &sqlx::PgPool,
    files: &FileStore,
    ws: Uuid,
    ns: &str,
    path: &str,
    body: &str,
) {
    use egret_workflow::storage::nsfiles::{access, path::NsPath, store, CreatedBy};
    let grant = access::authorize(
        ws,
        access::Actor::Api,
        ns,
        access::Resource::NamespaceFiles,
        access::Access::Write,
    )
    .expect("a writable namespace");
    let mut reader = body.as_bytes();
    store::put(
        pool,
        files,
        &grant,
        &NsPath::parse_file(path).expect("a path"),
        &mut reader,
        store::Conflict::Overwrite,
        CreatedBy::User(Uuid::nil()),
    )
    .await
    .expect("the namespace file is written");
}

/// **Kestra plugins read namespace files through egret** (W9b spec §10),
/// end to end through the real worker, `DockerRunner`, the real host image,
/// a throwaway Postgres and RustFS under `w9b-t10-test/<uuid>/`:
///
/// * `postgresql.Query` with `sql: "{{ read('q.sql') }}"`: a FUNCTION, read
///   at render; no bridge;
/// * `postgresql.CopyIn` with `from: "{{ fileURI('data.csv') }}"`: the
///   BRIDGE -- egret stages the namespace file, lists it in `task.json`'s
///   `namespaceFiles`, and the host's `EgretStorage` serves its
///   `kestra:///…/_files/data.csv` URI to the plugin's `getFile`.
///
/// It installs the process's store, so it runs in a process of its own
/// (W9a's RustFS test installs another): run it alone, by name, `--exact`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs EGRET_PLUGIN_HOST_LIVE=1, Docker, egret-plugin-host:dev and RustFS (EGRET_TEST_S3_*)"]
async fn plugins_read_namespace_files_through_egret() {
    gate();
    let files = rustfs_files_under("w9b-t10-test").await;
    if let Err(other) = egret_workflow::storage::install(files.clone()) {
        panic!(
            "another store is installed in this process ({}): run this test alone, by name, \
             with --exact",
            other.prefix
        );
    }
    let db = common::db().await.expect("DATABASE_URL");
    let pool = db.pool.clone();
    // What egret-bin installs at boot: the render's namespace functions
    // (`read`, `fileURI`) connect with these options.
    egret_workflow::storage::nsfiles::install_db_for_tests(&pool);
    let pg = start_postgres().await;
    psql(&pg, "CREATE TABLE dst (i int, t text)").await;
    let mut fx = fx(&pool).await;
    fx.files = Some(files.clone());
    fx.secret("pg", &[("username", "w5b"), ("password", PG_PASSWORD)])
        .await;
    write_namespace_file(
        &pool,
        &files,
        fx.ws,
        "w9b.t10",
        "/q.sql",
        "SELECT 40 AS answer",
    )
    .await;
    write_namespace_file(
        &pool,
        &files,
        fx.ws,
        "w9b.t10",
        "/q.sql",
        "SELECT 41 + 1 AS answer",
    )
    .await;
    write_namespace_file(
        &pool,
        &files,
        fx.ws,
        "w9b.t10",
        "/data.csv",
        "i,t\n1,a\n2,b\n",
    )
    .await;
    let conn = pg_conn(pg.port);
    let src = format!(
        "id: ns_bridge\nnamespace: w9b.t10\ntasks:\n\
         \x20 - id: q\n    type: kestra.io.kestra.plugin.jdbc.postgresql.Query\n{conn}    \
         sql: \"{{{{ read('q.sql') }}}}\"\n    fetchType: FETCH_ONE\n\
         \x20 - id: copyin\n    type: kestra.io.kestra.plugin.jdbc.postgresql.CopyIn\n{conn}    \
         table: dst\n    from: \"{{{{ fileURI('data.csv') }}}}\"\n    format: CSV\n    header: true\n"
    );
    let exec = fx.run(&src, 15, Duration::from_secs(300)).await;
    let (state, outputs, message) = fx.task_run(exec, "q").await;
    println!("NS q: {state} {outputs:?} {message:?}");
    assert_eq!(state, "SUCCESS", "{message:?}");
    assert_eq!(
        outputs.as_ref().unwrap()["row"]["answer"],
        42,
        "read('q.sql') rendered the latest revision"
    );
    let (state, outputs, message) = fx.task_run(exec, "copyin").await;
    println!("NS copyin: {state} {outputs:?} {message:?}");
    assert_eq!(state, "SUCCESS", "{message:?}");
    assert_eq!(outputs.as_ref().unwrap()["rowCount"], 2);
    assert_eq!(
        psql(
            &pg,
            "SELECT string_agg(i || ':' || t, ',' ORDER BY i) FROM dst"
        )
        .await
        .trim(),
        "1:a,2:b",
        "CopyIn read the namespace file egret staged"
    );
    assert_no_secret_stored(&pool, PG_PASSWORD).await;
    drop(pg);

    let removed = forget(&files).await;
    let left = files
        .store
        .list(&files.prefix, None)
        .await
        .unwrap()
        .objects
        .len();
    println!(
        "RUSTFS: {removed} objects deleted by exact key under {}; {left} left",
        files.prefix
    );
    assert!(
        removed >= 3,
        "the namespace files were in RustFS: {removed}"
    );
    assert_eq!(left, 0);
}
