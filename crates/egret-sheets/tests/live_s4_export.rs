//! S4 B9 live: a 1,000,000-row data tab exported as CSV and as XLSX through the real routes,
//! the production Trino port (`EngineState::execute_stream_as`, paged) and a file-backed
//! object store, against the demo Trino. Prints the time and the peak RSS growth of each.
//!
//! Ignored by default. Run one test at a time, with the demo Trino reachable:
//!
//! `EGRET_TEST_TRINO_HOST=172.21.0.6 EGRET_TEST_TRINO_PORT=8080 cargo test -p egret-sheets \
//!  --test live_s4_export -- --ignored --test-threads=1 --nocapture`
//!
//! The source is `memory.default.s4_export_1m` (the first 1,000,000 rows of `tpch.sf1.orders`:
//! bigint, varchar, double, date columns), created when missing and dropped at the end of each
//! test. The peak RSS is the process's `VmHWM`, reset through `/proc/self/clear_refs` right
//! before the export starts; the file is downloaded as a stream and only counted, so neither
//! the store nor the download holds it in memory.

mod export_common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_query::execution::model::Limits;
use egret_query::{DatabaseRepo, EngineState, JobManager, QueryStore};
use egret_storage::{Listing, ObjectStore, StorageError};
use export_common::*;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const TABLE: &str = "s4_export_1m";
const ROWS: u64 = 1_000_000;

fn trino_at() -> (String, u16) {
    let host = std::env::var("EGRET_TEST_TRINO_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("EGRET_TEST_TRINO_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    (host, port)
}

/// Run one statement on Trino over HTTP (curl, as the other live tests do); the data rows.
fn trino(sql: &str) -> Vec<Value> {
    let (host, port) = trino_at();
    let mut next = format!("http://{host}:{port}/v1/statement");
    let mut first = true;
    let mut rows = Vec::new();
    loop {
        let mut cmd = Command::new("curl");
        cmd.args(["-sS", "-m", "900", "-H", "X-Trino-User: egret"]);
        if first {
            cmd.args(["--data-binary", sql]);
        }
        cmd.arg(&next);
        let out = cmd.output().expect("curl");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).expect("trino json");
        if let Some(e) = v.get("error") {
            panic!("trino: {}", e["message"]);
        }
        if let Some(d) = v["data"].as_array() {
            rows.extend(d.iter().cloned());
        }
        match v["nextUri"].as_str() {
            Some(u) => {
                next = u.to_string();
                first = false;
            }
            None => return rows,
        }
    }
}

fn seed() {
    trino(&format!(
        "CREATE TABLE IF NOT EXISTS memory.default.{TABLE} AS \
         SELECT orderkey, custkey, orderstatus, totalprice, orderdate, orderpriority, clerk, \
                comment FROM tpch.sf1.orders LIMIT {ROWS}"
    ));
    let n = trino(&format!("SELECT count(*) FROM memory.default.{TABLE}"));
    assert_eq!(n[0][0], json!(ROWS), "seeded rows");
}

fn drop_seed() {
    trino(&format!("DROP TABLE IF EXISTS memory.default.{TABLE}"));
}

// ── a file-backed object store ──────────────────────────────────────────────

struct FsStore {
    dir: PathBuf,
}

impl FsStore {
    fn path(&self, uri: &str) -> PathBuf {
        self.dir.join(uri.replace(['/', ':'], "_"))
    }
}

fn io(e: std::io::Error) -> StorageError {
    StorageError::S3(e.to_string())
}

#[async_trait]
impl ObjectStore for FsStore {
    async fn put(&self, uri: &str, bytes: Vec<u8>) -> Result<(), StorageError> {
        tokio::fs::write(self.path(uri), bytes).await.map_err(io)
    }
    async fn get(&self, uri: &str) -> Result<Vec<u8>, StorageError> {
        tokio::fs::read(self.path(uri))
            .await
            .map_err(|_| StorageError::NotFound(uri.into()))
    }
    async fn delete(&self, uri: &str) -> Result<(), StorageError> {
        let _ = tokio::fs::remove_file(self.path(uri)).await;
        Ok(())
    }
    async fn copy(&self, src: &str, dst: &str) -> Result<(), StorageError> {
        tokio::fs::copy(self.path(src), self.path(dst))
            .await
            .map(|_| ())
            .map_err(io)
    }
    async fn list(&self, _prefix: &str, _delimiter: Option<&str>) -> Result<Listing, StorageError> {
        Ok(Listing {
            folders: Vec::new(),
            objects: Vec::new(),
        })
    }
    async fn put_stream(
        &self,
        uri: &str,
        body: &mut (dyn tokio::io::AsyncRead + Send + Unpin),
        _size_hint: Option<u64>,
    ) -> Result<u64, StorageError> {
        let mut f = tokio::fs::File::create(self.path(uri)).await.map_err(io)?;
        tokio::io::copy(body, &mut f).await.map_err(io)
    }
    async fn get_stream(
        &self,
        uri: &str,
    ) -> Result<Box<dyn tokio::io::AsyncBufRead + Send + Unpin>, StorageError> {
        let f = tokio::fs::File::open(self.path(uri))
            .await
            .map_err(|_| StorageError::NotFound(uri.into()))?;
        Ok(Box::new(tokio::io::BufReader::new(f)))
    }
    async fn head(&self, uri: &str) -> Result<Option<u64>, StorageError> {
        Ok(tokio::fs::metadata(self.path(uri))
            .await
            .ok()
            .map(|m| m.len()))
    }
}

// ── the production engine port over the demo Trino ──────────────────────────

struct AllowAllPdp;
#[async_trait]
impl egret_core::authz::Pdp for AllowAllPdp {
    async fn authorize(
        &self,
        _s: &egret_core::authz::Subject,
        _a: &str,
        _r: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        Ok(egret_core::authz::Decision {
            allow: true,
            reasons: vec![],
        })
    }
}

/// The connection is not delegated: no engine token is ever asked for.
struct NoMinter;
#[async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for NoMinter {
    async fn mint(
        &self,
        _user: Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Err(egret_analytics_api::engine_token::BrokerError::NoRefreshToken)
    }
}

struct UnusedFactory;
#[async_trait]
impl egret_query::execution::connector::ConnectorFactory for UnusedFactory {
    async fn build(
        &self,
        _db: &egret_query::Database,
        _secret: Option<String>,
        _session_user: Option<String>,
        _bearer_token: Option<String>,
    ) -> Result<Box<dyn egret_query::execution::connector::Connector>, egret_query::EngineError>
    {
        Err(egret_query::EngineError::Connect("unused (test)".into()))
    }
}

fn engine(db: &egret_metastore::Db) -> EngineState {
    let store = QueryStore::new(db.clone());
    let databases = DatabaseRepo::new(
        db.clone(),
        egret_secrets::SecretStore::new(db.clone(), None),
        egret_secrets::WorkspaceSecretStore::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
        ),
    );
    let storage: Arc<dyn ObjectStore> = Arc::new(egret_storage::MemStore::default());
    let limits = Limits {
        max_rows: 1_000,
        timeout: Duration::from_secs(600),
    };
    let jobs = JobManager::new(
        store.clone(),
        databases.clone(),
        Arc::new(UnusedFactory),
        storage.clone(),
        "s3://warehouse".into(),
        "query-results".into(),
        limits.clone(),
        100,
    );
    EngineState {
        store,
        jobs,
        databases,
        storage,
        bucket_uri: "s3://warehouse".into(),
        results_prefix: "query-results".into(),
        limits,
        sessions: egret_auth::session::SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp: Arc::new(AllowAllPdp),
        users: egret_auth::users::UserRepo::new(db.clone()),
        engine_minter: Arc::new(NoMinter),
    }
}

// ── measuring ───────────────────────────────────────────────────────────────

fn vm_hwm_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("VmHWM")
}

fn vm_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("VmRSS")
}

/// Reset `VmHWM` to the current RSS.
fn reset_peak() {
    std::fs::write("/proc/self/clear_refs", "5").expect("reset VmHWM");
}

struct Live {
    f: Fixture,
    app: axum::Router,
    store_dir: PathBuf,
}

async fn live() -> Live {
    let f = fixture_with(Opts {
        timeout: Duration::from_secs(900),
        ..Opts::default()
    })
    .await;
    let (host, port) = trino_at();
    sqlx::query("UPDATE query.databases SET host = $2, port = $3, options = $4 WHERE id = $1")
        .bind(f.database)
        .bind(&host)
        .bind(i32::from(port))
        .bind(json!({ "user": "egret", "http_scheme": "http", "impersonate": true }))
        .execute(&f.db.pool)
        .await
        .expect("point the database at the demo Trino");
    let store_dir = std::env::temp_dir().join(format!("egret-b9-live-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&store_dir).unwrap();
    let mut st = f.st.clone();
    st.exec = Arc::new(engine(&f.db));
    st.sheets.exports.storage = Some(Arc::new(FsStore {
        dir: store_dir.clone(),
    }));
    let app = egret_sheets::sheets_app(st);
    Live { f, app, store_dir }
}

impl Live {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Body) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{}/sheets{path}", self.f.slug))
            .header("Cookie", format!("egret_session={}", self.f.owner_tok));
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        (resp.status(), resp.into_body())
    }

    async fn json(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, b) = self.call(method, path, body).await;
        let bytes = axum::body::to_bytes(b, 1 << 20).await.unwrap();
        (s, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn workbook(&self) -> Uuid {
        let tab = json!({ "key": "t1", "name": "Orders", "kind": "data",
            "source": { "type": "table", "database_id": self.f.database, "catalog": "memory",
                        "schema": "default", "table": TABLE },
            "calculated": [], "columns": [], "order": [], "frozen": { "columns": 0 },
            "sort": [], "filters": [] });
        self.f.workbook("Orders 1M", vec![tab]).await
    }

    /// Export the tab as `format`, wait for the job, download it as a stream.
    async fn export(&self, wb: Uuid, format: &str) -> Report {
        let rss_before = vm_rss_kib();
        reset_peak();
        let started = Instant::now();
        let (s, v) = self
            .json(
                "POST",
                &format!("/{wb}/tabs/t1/export"),
                Some(json!({ "format": format, "scope": "tab" })),
            )
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{v}");
        let id = v["id"].as_str().unwrap().to_string();
        let job = loop {
            let (_, j) = self.json("GET", &format!("/{wb}/exports/{id}"), None).await;
            match j["state"].as_str() {
                Some("queued") | Some("running") => {
                    tokio::time::sleep(Duration::from_millis(200)).await
                }
                _ => break j,
            }
        };
        let job_secs = started.elapsed().as_secs_f64();
        let peak_job = vm_hwm_kib();
        assert_eq!(job["state"], "done", "{job}");
        let dl = Instant::now();
        let (s, body) = self
            .call("GET", &format!("/{wb}/exports/{id}/file"), None)
            .await;
        assert_eq!(s, StatusCode::OK);
        let (mut bytes, mut newlines, mut head) = (0u64, 0u64, Vec::new());
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.expect("download chunk");
            if head.len() < 4 {
                head.extend_from_slice(&chunk[..chunk.len().min(4)]);
            }
            bytes += chunk.len() as u64;
            newlines += chunk.iter().filter(|b| **b == b'\n').count() as u64;
        }
        Report {
            format: format.to_string(),
            job,
            job_secs,
            download_secs: dl.elapsed().as_secs_f64(),
            bytes,
            newlines,
            head,
            rss_before_mb: rss_before as f64 / 1024.0,
            peak_job_mb: peak_job as f64 / 1024.0,
            peak_total_mb: vm_hwm_kib() as f64 / 1024.0,
        }
    }

    fn left_files(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for d in [&self.store_dir, &self.f.st.sheets.exports.temp_dir] {
            out.extend(list(d));
        }
        out
    }
}

fn list(d: &Path) -> Vec<String> {
    std::fs::read_dir(d)
        .map(|r| {
            r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

struct Report {
    format: String,
    job: Value,
    job_secs: f64,
    download_secs: f64,
    bytes: u64,
    newlines: u64,
    head: Vec<u8>,
    rss_before_mb: f64,
    peak_job_mb: f64,
    peak_total_mb: f64,
}

impl Report {
    fn print(&self) {
        println!(
            "B9 live {}: rows={} truncated={} file={:.1} MB job={:.1}s download={:.1}s \
             RSS before={:.1} MB peak during job={:.1} MB (+{:.1}) peak with download={:.1} MB \
             (+{:.1})",
            self.format,
            self.job["rows_written"],
            self.job["truncated"],
            self.bytes as f64 / 1_048_576.0,
            self.job_secs,
            self.download_secs,
            self.rss_before_mb,
            self.peak_job_mb,
            self.peak_job_mb - self.rss_before_mb,
            self.peak_total_mb,
            self.peak_total_mb - self.rss_before_mb,
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: needs the demo Trino (EGRET_TEST_TRINO_HOST / EGRET_TEST_TRINO_PORT)"]
async fn live_export_1m_rows_csv() {
    seed();
    let l = live().await;
    let wb = l.workbook().await;
    let r = l.export(wb, "csv").await;
    r.print();
    drop_seed();
    assert_eq!(r.job["rows_written"], json!(ROWS), "{}", r.job);
    assert_eq!(r.job["truncated"], false);
    assert_eq!(r.newlines, ROWS + 1, "a header and one line per row");
    assert!(
        r.peak_job_mb - r.rss_before_mb < 150.0,
        "the CSV export grew the peak RSS by {:.1} MB",
        r.peak_job_mb - r.rss_before_mb
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(l.left_files().is_empty(), "{:?}", l.left_files());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: needs the demo Trino (EGRET_TEST_TRINO_HOST / EGRET_TEST_TRINO_PORT)"]
async fn live_export_1m_rows_xlsx() {
    seed();
    let l = live().await;
    let wb = l.workbook().await;
    let r = l.export(wb, "xlsx").await;
    r.print();
    drop_seed();
    assert_eq!(r.job["rows_written"], json!(ROWS), "{}", r.job);
    assert_eq!(r.job["truncated"], false);
    assert_eq!(&r.head[..2], b"PK", "an XLSX (zip) file");
    assert!(
        r.peak_job_mb - r.rss_before_mb < 300.0,
        "the XLSX export grew the peak RSS by {:.1} MB",
        r.peak_job_mb - r.rss_before_mb
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(l.left_files().is_empty(), "{:?}", l.left_files());
}
