//! Where S4 import uploads live between upload and commit (spec §5.1, §7.6
//! `sheets.import_uploads`).
//!
//! An upload is written to a temp file while it streams in (the body is never held whole in
//! memory), parsed from that file, then copied to object storage under
//! `<prefix>/<workspace>/<import id>` with one `sheets.import_uploads` row. The row and the object
//! go together: on commit, on `DELETE`, and when the sweeper finds them past `expires_at` (1 h).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_metastore::Db;
use egret_storage::ObjectStore;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

/// Object key prefix of uploads (spec §5.1).
pub const DEFAULT_PREFIX: &str = "sheets-imports";
/// How long an upload is kept (spec §5.1).
pub const DEFAULT_TTL_SECS: i64 = 3600;
/// Parse time limit (spec §5.3).
pub const DEFAULT_PARSE_TIMEOUT: Duration = Duration::from_secs(120);
/// Files read at once by one server. The largest file the limits allow took about 700 MB from
/// reading to the stored content (200,000 cells, 119 MiB of text), so two take a third of a 4 GiB
/// pod (the Helm default).
pub const MAX_PARALLEL_READS: usize = 2;
/// How long an import waits for its turn before it is told to try again: longer than most reads,
/// short enough to look like a slow upload.
pub const READ_WAIT: Duration = Duration::from_secs(10);
/// How often the sweeper looks for expired uploads (plan §B6).
pub const SWEEP_EVERY: Duration = Duration::from_secs(300);

/// A clock the tests can move.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Import settings and the object store. `storage: None` (the default) refuses uploads with
/// `503 import_unavailable` until `egret-bin` installs the platform store.
#[derive(Clone)]
pub struct ImportService {
    pub storage: Option<Arc<dyn ObjectStore>>,
    /// Bucket of the object store (`[storage] bucket`).
    pub bucket: String,
    pub prefix: String,
    pub ttl: chrono::Duration,
    pub parse_timeout: Duration,
    /// One permit per file being read ([`MAX_PARALLEL_READS`]).
    pub read_slots: Arc<Semaphore>,
    pub read_wait: Duration,
    /// Where uploads are spooled while they stream in and while they are parsed.
    pub temp_dir: PathBuf,
    /// `None` = the system clock.
    pub clock: Option<Clock>,
    /// Test hook: sleep this long before parsing (a slow reader for the timeout test).
    #[doc(hidden)]
    pub parse_delay: Option<Duration>,
}

impl Default for ImportService {
    fn default() -> Self {
        Self {
            storage: None,
            bucket: String::new(),
            prefix: DEFAULT_PREFIX.into(),
            ttl: chrono::Duration::seconds(DEFAULT_TTL_SECS),
            parse_timeout: DEFAULT_PARSE_TIMEOUT,
            read_slots: Arc::new(Semaphore::new(MAX_PARALLEL_READS)),
            read_wait: READ_WAIT,
            temp_dir: std::env::temp_dir(),
            clock: None,
            parse_delay: None,
        }
    }
}

impl ImportService {
    /// An import service over `storage` in `bucket`, with the spec defaults.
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

    /// Object URI of an upload: `s3://<bucket>/<prefix>/<workspace>/<import id>`.
    pub fn object_uri(&self, workspace: Uuid, id: Uuid) -> String {
        format!("s3://{}/{}/{workspace}/{id}", self.bucket, self.prefix)
    }

    /// A turn to read a file, within [`ImportService::read_wait`]; `None`: too many are being
    /// read. The turn lasts until every clone is dropped, so it can cover both the reading thread
    /// (which outlives a request that timed out) and what the request does with the rows.
    pub async fn read_slot(&self) -> Option<Arc<OwnedSemaphorePermit>> {
        let turn = self.read_slots.clone().acquire_owned();
        let permit = tokio::time::timeout(self.read_wait, turn).await.ok()?;
        permit.ok().map(Arc::new)
    }

    /// The store, or `None` when imports are not configured on this server.
    pub fn storage(&self) -> Option<&Arc<dyn ObjectStore>> {
        self.storage.as_ref()
    }
}

/// One `sheets.import_uploads` row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Upload {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub workbook_id: Uuid,
    pub created_by: Uuid,
    pub object_key: String,
    pub format: String,
    pub bytes: i64,
    pub expires_at: DateTime<Utc>,
    /// The CSV reading of the last preview (`None` = detect).
    pub csv_encoding: Option<String>,
    pub csv_delimiter: Option<String>,
}

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

pub async fn insert(db: &Db, u: &Upload) -> Result<()> {
    sqlx::query(
        "INSERT INTO sheets.import_uploads \
           (id, workspace_id, workbook_id, created_by, object_key, format, bytes, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(u.id)
    .bind(u.workspace_id)
    .bind(u.workbook_id)
    .bind(u.created_by)
    .bind(&u.object_key)
    .bind(&u.format)
    .bind(u.bytes)
    .bind(u.expires_at)
    .execute(&db.pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// The upload `id` of workbook `workbook` in `workspace`, whoever uploaded it.
pub async fn get(db: &Db, workspace: Uuid, workbook: Uuid, id: Uuid) -> Result<Option<Upload>> {
    sqlx::query_as(
        "SELECT id, workspace_id, workbook_id, created_by, object_key, format, bytes, expires_at, \
                csv_encoding, csv_delimiter \
           FROM sheets.import_uploads \
          WHERE id = $1 AND workspace_id = $2 AND workbook_id = $3",
    )
    .bind(id)
    .bind(workspace)
    .bind(workbook)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_err)
}

/// Remember the CSV reading of a preview, for the commit.
pub async fn remember_csv(
    db: &Db,
    id: Uuid,
    encoding: Option<&str>,
    delimiter: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE sheets.import_uploads SET csv_encoding = $2, csv_delimiter = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(encoding)
    .bind(delimiter)
    .execute(&db.pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Delete an upload: its object, then its row. A missing object is not an error.
pub async fn remove(db: &Db, svc: &ImportService, u: &Upload) -> Result<()> {
    if let Some(storage) = svc.storage() {
        if let Err(e) = storage.delete(&u.object_key).await {
            // The row goes anyway; the object is left for the bucket lifecycle rule.
            tracing::warn!(error = %e, "sheets import: deleting an upload object failed");
        }
    }
    sqlx::query("DELETE FROM sheets.import_uploads WHERE id = $1")
        .bind(u.id)
        .execute(&db.pool)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Delete uploads past `expires_at`: their objects, then their rows. Returns how many.
pub async fn sweep_expired(db: &Db, svc: &ImportService) -> Result<u64> {
    let expired: Vec<Upload> = sqlx::query_as(
        "SELECT id, workspace_id, workbook_id, created_by, object_key, format, bytes, expires_at, \
                csv_encoding, csv_delimiter \
           FROM sheets.import_uploads WHERE expires_at <= $1 ORDER BY expires_at LIMIT 1000",
    )
    .bind(svc.now())
    .fetch_all(&db.pool)
    .await
    .map_err(db_err)?;
    let mut n = 0;
    for u in &expired {
        remove(db, svc, u).await?;
        n += 1;
    }
    Ok(n)
}

/// Run [`sweep_expired`] every [`SWEEP_EVERY`] until the process stops.
pub fn spawn_sweeper(db: Db, svc: ImportService) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            match sweep_expired(&db, &svc).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "sheets import: expired uploads swept"),
                Err(e) => {
                    tracing::warn!(error = %e, "sheets import: sweeping expired uploads failed")
                }
            }
        }
    })
}
