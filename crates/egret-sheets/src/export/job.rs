//! S4 export jobs (spec 2026-12-23-r5-sheets-s4-design.md §6.2): the `sheets.export_jobs` rows,
//! the object store the files go to, and the running jobs of this process.
//!
//! A job is reachable only by its creator: every read here filters on `created_by`, so another
//! user (a workspace admin included) gets nothing and the route answers 404. The file's object
//! key is `<prefix>/<workspace>/<job id>` (a random UUID); it is claimed once by the download and
//! deleted, or deleted by the sweeper after `expires_at`.
//!
//! Known edge case (QA S4 on B9, accepted): the download checks the creator, not the workbook.
//! A creator who loses access to the workbook (or `sheet:export`) after the job finished can
//! still download that one file until it expires, at most [`DEFAULT_TTL_SECS`] (1 h) after the
//! start. The data is what they were allowed to read when they started; nothing new is read.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_metastore::Db;
use egret_storage::ObjectStore;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::dto::{ExportFormat, ExportJob, ExportJobError, ExportState, ExportWarning};

/// `EGRET_SHEETS__EXPORT_DIR_PREFIX` default: object keys live under `sheets-exports/`.
pub const DEFAULT_PREFIX: &str = "sheets-exports";
/// `EGRET_SHEETS__EXPORT_TTL_SECS` default: a file never downloaded is deleted after 1 hour.
pub const DEFAULT_TTL_SECS: i64 = 3600;
/// Engine timeout of one export (spec §6.2).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);
/// Running exports one viewer may have at a time (spec §6.2).
pub const MAX_RUNNING_PER_VIEWER: i64 = 2;
/// `rows_written` is saved every this many rows.
pub const PROGRESS_EVERY: u64 = 10_000;

/// The sentence of a job whose process stopped while it ran (spec §6.2); set by
/// [`super::sweep::fail_stale`].
pub const RESTART_MESSAGE: &str = "The export stopped when the server restarted. Try again.";
/// `export_timeout` (spec §6.3).
pub const TIMEOUT_MESSAGE: &str =
    "The export took more than 10 minutes. Add a filter or export fewer columns.";

/// The test clock: `None` = the system clock.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Where export files go and how long they stay. `storage: None` (the default) refuses exports
/// with `503 export_unavailable` until `egret-bin` installs the platform store.
#[derive(Clone)]
pub struct ExportService {
    pub storage: Option<Arc<dyn ObjectStore>>,
    /// Bucket of the object store (`[storage] bucket`).
    pub bucket: String,
    pub prefix: String,
    pub ttl: chrono::Duration,
    /// The whole job (engine read, writing, upload) must finish within this.
    pub timeout: Duration,
    /// Where files are written before the upload (XLSX also keeps its row temp file here).
    pub temp_dir: PathBuf,
    pub clock: Option<Clock>,
    /// Jobs running in this process, so `DELETE` can stop one at once.
    running: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl Default for ExportService {
    fn default() -> Self {
        Self {
            storage: None,
            bucket: String::new(),
            prefix: DEFAULT_PREFIX.into(),
            ttl: chrono::Duration::seconds(DEFAULT_TTL_SECS),
            timeout: DEFAULT_TIMEOUT,
            temp_dir: std::env::temp_dir(),
            clock: None,
            running: Arc::default(),
        }
    }
}

impl ExportService {
    /// An export service over `storage` in `bucket`, with the spec defaults.
    pub fn new(storage: Arc<dyn ObjectStore>, bucket: impl Into<String>) -> Self {
        Self {
            storage: Some(storage),
            bucket: bucket.into(),
            ..Self::default()
        }
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.clock.as_ref().map_or_else(Utc::now, |c| c())
    }

    /// Object URI of a job's file: `s3://<bucket>/<prefix>/<workspace>/<job id>`.
    pub fn object_uri(&self, workspace: Uuid, id: Uuid) -> String {
        format!("s3://{}/{}/{workspace}/{id}", self.bucket, self.prefix)
    }

    pub fn storage(&self) -> Option<&Arc<dyn ObjectStore>> {
        self.storage.as_ref()
    }

    /// Remember a running job's cancel token.
    pub(crate) fn track(&self, id: Uuid) -> CancellationToken {
        let token = CancellationToken::new();
        self.running
            .lock()
            .expect("export registry")
            .insert(id, token.clone());
        token
    }

    pub(crate) fn untrack(&self, id: Uuid) {
        self.running.lock().expect("export registry").remove(&id);
    }

    /// Stop job `id` if it runs in this process.
    pub(crate) fn cancel(&self, id: Uuid) {
        if let Some(t) = self.running.lock().expect("export registry").get(&id) {
            t.cancel();
        }
    }
}

/// One `sheets.export_jobs` row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct JobRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub workbook_id: Uuid,
    pub tab_key: String,
    pub created_by: Uuid,
    pub format: String,
    pub state: String,
    pub rows_written: i64,
    pub truncated: bool,
    pub object_key: Option<String>,
    pub file_name: String,
    pub bytes: Option<i64>,
    pub error: Option<Value>,
    pub warnings: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

macro_rules! job_columns {
    () => {
        "id, workspace_id, workbook_id, tab_key, created_by, format, state, rows_written, \
         truncated, object_key, file_name, bytes, error, warnings, created_at, expires_at"
    };
}

pub fn format_str(f: ExportFormat) -> &'static str {
    match f {
        ExportFormat::Csv => "csv",
        ExportFormat::Xlsx => "xlsx",
    }
}

pub fn state_str(s: ExportState) -> &'static str {
    match s {
        ExportState::Queued => "queued",
        ExportState::Running => "running",
        ExportState::Done => "done",
        ExportState::Failed => "failed",
        ExportState::Cancelled => "cancelled",
        ExportState::Expired => "expired",
    }
}

fn parse_state(s: &str) -> ExportState {
    match s {
        "queued" => ExportState::Queued,
        "running" => ExportState::Running,
        "done" => ExportState::Done,
        "cancelled" => ExportState::Cancelled,
        "expired" => ExportState::Expired,
        _ => ExportState::Failed,
    }
}

impl JobRow {
    pub fn format(&self) -> ExportFormat {
        if self.format == "xlsx" {
            ExportFormat::Xlsx
        } else {
            ExportFormat::Csv
        }
    }

    pub fn state(&self) -> ExportState {
        parse_state(&self.state)
    }

    pub fn to_dto(&self) -> ExportJob {
        ExportJob {
            id: self.id,
            state: self.state(),
            format: self.format(),
            rows_written: self.rows_written.max(0) as u64,
            truncated: self.truncated,
            file_name: self.file_name.clone(),
            bytes: self.bytes.map(|b| b.max(0) as u64),
            error: self
                .error
                .as_ref()
                .and_then(|e| serde_json::from_value::<ExportJobError>(e.clone()).ok()),
            warnings: self
                .warnings
                .as_ref()
                .and_then(|w| serde_json::from_value::<Vec<ExportWarning>>(w.clone()).ok())
                .unwrap_or_default(),
            created_at: self.created_at,
            expires_at: self.expires_at,
        }
    }
}

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// Why a new job was not inserted.
#[derive(Debug)]
pub enum InsertError {
    /// The viewer already has [`MAX_RUNNING_PER_VIEWER`] queued or running exports.
    TooMany,
    Db(Error),
}

/// Insert a `queued` job, unless its creator already has [`MAX_RUNNING_PER_VIEWER`] queued or
/// running ones. The count and the insert run under a per-user advisory lock, so two starts at
/// once cannot both pass the check.
pub async fn insert_queued(db: &Db, job: &JobRow) -> std::result::Result<(), InsertError> {
    let mut tx = db
        .pool
        .begin()
        .await
        .map_err(|e| InsertError::Db(db_err(e)))?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('sheets.export:' || $1::text))")
        .bind(job.created_by)
        .execute(&mut *tx)
        .await
        .map_err(|e| InsertError::Db(db_err(e)))?;
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.export_jobs \
          WHERE created_by = $1 AND state IN ('queued', 'running')",
    )
    .bind(job.created_by)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| InsertError::Db(db_err(e)))?;
    if running >= MAX_RUNNING_PER_VIEWER {
        return Err(InsertError::TooMany);
    }
    sqlx::query(
        "INSERT INTO sheets.export_jobs \
           (id, workspace_id, workbook_id, tab_key, created_by, format, state, file_name, \
            created_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'queued', $7, $8, $9)",
    )
    .bind(job.id)
    .bind(job.workspace_id)
    .bind(job.workbook_id)
    .bind(&job.tab_key)
    .bind(job.created_by)
    .bind(&job.format)
    .bind(&job.file_name)
    .bind(job.created_at)
    .bind(job.expires_at)
    .execute(&mut *tx)
    .await
    .map_err(|e| InsertError::Db(db_err(e)))?;
    tx.commit().await.map_err(|e| InsertError::Db(db_err(e)))?;
    Ok(())
}

/// Drop a job that never left `queued`: the start claimed its place and then failed to plan.
pub async fn discard_queued(db: &Db, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM sheets.export_jobs WHERE id = $1 AND state = 'queued'")
        .bind(id)
        .execute(&db.pool)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Gives a claimed download slot back if the start that claimed it goes away before its job
/// is spawned: the client disconnected (the handler future is dropped at an `.await` while
/// planning) or planning panicked. Neither case reaches [`discard_queued`] or the runner, so
/// without this the `queued` row would hold one of the user's slots until [`fail_stale`]
/// (job timeout + grace), which is meant for jobs whose process stopped, not for live ones.
///
/// [`fail_stale`]: super::sweep::fail_stale
#[must_use = "dropping the guard at once releases the slot"]
pub struct QueuedSlot {
    db: Db,
    id: Uuid,
    armed: bool,
}

impl QueuedSlot {
    pub fn new(db: &Db, id: Uuid) -> Self {
        Self {
            db: db.clone(),
            id,
            armed: true,
        }
    }

    /// The job is spawned (or the caller released the slot itself): dropping does nothing.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for QueuedSlot {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // `Drop` cannot await. Without a runtime (the process is shutting down) the sweeper
        // of the next process settles the row.
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (db, id) = (self.db.clone(), self.id);
        rt.spawn(async move {
            if let Err(e) = discard_queued(&db, id).await {
                tracing::warn!(error = %e, "sheets export: releasing an abandoned slot failed");
            }
        });
    }
}

/// Job `id` of workbook `workbook` in `workspace`, **only if `viewer` created it**.
pub async fn get_own(
    db: &Db,
    workspace: Uuid,
    workbook: Uuid,
    id: Uuid,
    viewer: Uuid,
) -> Result<Option<JobRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        job_columns!(),
        " FROM sheets.export_jobs \
          WHERE id = $1 AND workspace_id = $2 AND workbook_id = $3 AND created_by = $4"
    ))
    .bind(id)
    .bind(workspace)
    .bind(workbook)
    .bind(viewer)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_err)
}

pub async fn get(db: &Db, id: Uuid) -> Result<Option<JobRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        job_columns!(),
        " FROM sheets.export_jobs WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_err)
}

/// `queued` → `running`. False when the job was cancelled first.
pub async fn mark_running(db: &Db, id: Uuid) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sheets.export_jobs SET state = 'running' WHERE id = $1 AND state = 'queued'",
    )
    .bind(id)
    .execute(&db.pool)
    .await
    .map_err(db_err)?
    .rows_affected();
    Ok(n == 1)
}

/// Save progress; returns false when the job is no longer running (cancelled from another
/// process), so the runner stops.
pub async fn save_progress(db: &Db, id: Uuid, rows: u64) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sheets.export_jobs SET rows_written = $2 WHERE id = $1 AND state = 'running'",
    )
    .bind(id)
    .bind(rows as i64)
    .execute(&db.pool)
    .await
    .map_err(db_err)?
    .rows_affected();
    Ok(n == 1)
}

/// `running` → `done` with the uploaded object. False when the job was cancelled meanwhile:
/// the caller deletes the object.
pub async fn mark_done(
    db: &Db,
    id: Uuid,
    rows: u64,
    truncated: bool,
    object_key: &str,
    bytes: u64,
    warnings: &[ExportWarning],
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sheets.export_jobs \
            SET state = 'done', rows_written = $2, truncated = $3, object_key = $4, bytes = $5, \
                warnings = $6 \
          WHERE id = $1 AND state = 'running'",
    )
    .bind(id)
    .bind(rows as i64)
    .bind(truncated)
    .bind(object_key)
    .bind(bytes as i64)
    .bind((!warnings.is_empty()).then(|| serde_json::json!(warnings)))
    .execute(&db.pool)
    .await
    .map_err(db_err)?
    .rows_affected();
    Ok(n == 1)
}

/// `queued`/`running` → `failed` with `code` and its sentence.
pub async fn mark_failed(db: &Db, id: Uuid, code: &str, message: &str) -> Result<()> {
    sqlx::query(
        "UPDATE sheets.export_jobs SET state = 'failed', error = $2 \
          WHERE id = $1 AND state IN ('queued', 'running')",
    )
    .bind(id)
    .bind(serde_json::json!({ "code": code, "message": message }))
    .execute(&db.pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// The creator cancels: a queued or running job becomes `cancelled`. Returns true when it was
/// still going.
pub async fn mark_cancelled(db: &Db, id: Uuid) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE sheets.export_jobs SET state = 'cancelled' \
          WHERE id = $1 AND state IN ('queued', 'running')",
    )
    .bind(id)
    .execute(&db.pool)
    .await
    .map_err(db_err)?
    .rows_affected();
    Ok(n == 1)
}

/// Claim a finished job's file for its one download: clears `object_key` (so a second download
/// finds nothing) and marks the job `expired`. `None` when the file was already taken, expired
/// at `now`, or the job is not `done`.
pub async fn claim_download(db: &Db, id: Uuid, now: DateTime<Utc>) -> Result<Option<String>> {
    sqlx::query_scalar(
        "UPDATE sheets.export_jobs j SET object_key = NULL, state = 'expired' \
           FROM (SELECT id, object_key FROM sheets.export_jobs WHERE id = $1 FOR UPDATE) old \
          WHERE j.id = old.id AND j.state = 'done' AND old.object_key IS NOT NULL \
            AND j.expires_at > $2 \
      RETURNING old.object_key",
    )
    .bind(id)
    .bind(now)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_err)
}

/// Take a job's file away (cancel of a finished job): clears `object_key`, marks it `expired`.
pub async fn take_object(db: &Db, id: Uuid) -> Result<Option<String>> {
    sqlx::query_scalar(
        "UPDATE sheets.export_jobs j SET object_key = NULL, state = 'expired' \
           FROM (SELECT id, object_key FROM sheets.export_jobs WHERE id = $1 FOR UPDATE) old \
          WHERE j.id = old.id AND old.object_key IS NOT NULL \
      RETURNING old.object_key",
    )
    .bind(id)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_err)
}
