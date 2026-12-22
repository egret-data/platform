//! Workbook store (spec §4–§5): workbooks, versions, retention, autosave coalescing.

use chrono::{DateTime, Utc};
use egret_core::ids::{UserId, WorkspaceId};
use egret_core::{Error, Result};
use egret_metastore::Db;
use serde_json::Value;
use uuid::Uuid;

use crate::dto::{VersionSummary, Workbook, WorkbookDoc, WorkbookSummary};

/// Last versions kept per workbook, pruned inline at insert (spec §3 S1-3).
pub const VERSION_RETENTION: i64 = 200;

/// Autosave saves by the same user within this window update the same version row.
pub const AUTOSAVE_WINDOW_SECS: i64 = 60;

#[derive(Debug)]
pub enum UpdateOutcome {
    Updated(Workbook),
    NotFound,
    /// `current_rev` is the concurrency token (ETag), not the history version.
    VersionConflict {
        current_rev: i64,
    },
}

#[derive(Debug)]
pub enum RestoreOutcome {
    Restored(Workbook),
    WorkbookNotFound,
    VersionNotFound,
}

#[derive(Debug)]
pub enum DeleteOutcome {
    Deleted,
    NotFound,
    NotTrashed,
}

#[derive(sqlx::FromRow)]
struct SummaryRow {
    id: Uuid,
    name: String,
    folder_id: Option<Uuid>,
    created_by: Uuid,
    created_by_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    version: i64,
    deleted_at: Option<DateTime<Utc>>,
}

impl From<SummaryRow> for WorkbookSummary {
    fn from(r: SummaryRow) -> Self {
        Self {
            id: r.id,
            name: r.name,
            folder_id: r.folder_id,
            created_by: r.created_by,
            created_by_name: r.created_by_name,
            created_at: r.created_at,
            updated_at: r.updated_at,
            version: r.version,
            deleted_at: r.deleted_at,
        }
    }
}

#[derive(sqlx::FromRow)]
struct WithDocRow {
    id: Uuid,
    name: String,
    folder_id: Option<Uuid>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    version: i64,
    rev: i64,
    deleted_at: Option<DateTime<Utc>>,
    doc: Value,
}

fn row_err(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

fn doc_from_json(value: Value) -> Result<WorkbookDoc> {
    serde_json::from_value(value)
        .map_err(|e| Error::Internal(anyhow::anyhow!("stored workbook doc: {e}")))
}

fn doc_to_json(doc: &WorkbookDoc) -> Result<Value> {
    serde_json::to_value(doc)
        .map_err(|e| Error::Internal(anyhow::anyhow!("workbook doc serialise: {e}")))
}

/// Load a workbook in `ws`, including trashed ones, on the given connection (or transaction).
async fn load(
    conn: &mut sqlx::PgConnection,
    ws: WorkspaceId,
    id: Uuid,
) -> Result<Option<Workbook>> {
    let row: Option<WithDocRow> = sqlx::query_as(
        "SELECT w.id, w.name, w.folder_id, w.created_by, w.created_at, w.updated_at, \
                w.version, w.rev, w.deleted_at, v.doc \
           FROM sheets.workbooks w \
           JOIN sheets.workbook_versions v ON v.workbook_id = w.id AND v.version = w.version \
          WHERE w.id = $1 AND w.workspace_id = $2",
    )
    .bind(id)
    .bind(ws.0)
    .fetch_optional(conn)
    .await
    .map_err(row_err)?;
    row.map(|r| -> Result<Workbook> {
        Ok(Workbook {
            id: r.id,
            name: r.name,
            folder_id: r.folder_id,
            created_by: r.created_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
            version: r.version,
            rev: r.rev,
            deleted_at: r.deleted_at,
            doc: doc_from_json(r.doc)?,
        })
    })
    .transpose()
}

/// Load a workbook in `ws`, including trashed ones.
pub async fn get(db: &Db, ws: WorkspaceId, id: Uuid) -> Result<Option<Workbook>> {
    let mut conn = db.pool.acquire().await.map_err(row_err)?;
    load(&mut conn, ws, id).await
}

/// Live (or trashed, when `trashed`) workbooks in `ws`, newest update first.
/// Both list queries take the creator's name from one `LEFT JOIN users`.
pub async fn list(
    db: &Db,
    ws: WorkspaceId,
    folder_id: Option<Uuid>,
    q: Option<&str>,
    trashed: bool,
) -> Result<Vec<WorkbookSummary>> {
    let rows: Vec<SummaryRow> = sqlx::query_as(
        "SELECT w.id, w.name, w.folder_id, w.created_by, \
                NULLIF(btrim(u.name), '') AS created_by_name, \
                w.created_at, w.updated_at, w.version, w.deleted_at \
           FROM sheets.workbooks w \
           LEFT JOIN users u ON u.id = w.created_by \
          WHERE w.workspace_id = $1 \
            AND (w.deleted_at IS NOT NULL) = $2 \
            AND ($3::uuid IS NULL OR w.folder_id = $3) \
            AND ($4::text IS NULL OR w.name ILIKE '%' || $4 || '%') \
          ORDER BY w.updated_at DESC, w.id DESC",
    )
    .bind(ws.0)
    .bind(trashed)
    .bind(folder_id)
    .bind(q)
    .fetch_all(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(rows.into_iter().map(WorkbookSummary::from).collect())
}

/// Candidate workbooks for a caller without workspace `sheet:read`: their own, anything in a
/// folder (a folder share cascades), and anything an object grant names. The handler still asks
/// the PDP per row, so a deny or an expired grant never leaks.
pub async fn list_candidates_for_guest(
    db: &Db,
    ws: WorkspaceId,
    user: UserId,
    folder_id: Option<Uuid>,
    q: Option<&str>,
    trashed: bool,
) -> Result<Vec<WorkbookSummary>> {
    let rows: Vec<SummaryRow> = sqlx::query_as(
        "SELECT w.id, w.name, w.folder_id, w.created_by, \
                NULLIF(btrim(cu.name), '') AS created_by_name, w.created_at, w.updated_at, \
                w.version, w.deleted_at \
           FROM sheets.workbooks w \
           LEFT JOIN users cu ON cu.id = w.created_by \
          WHERE w.workspace_id = $1 \
            AND (w.deleted_at IS NOT NULL) = $2 \
            AND ($3::uuid IS NULL OR w.folder_id = $3) \
            AND ($4::text IS NULL OR w.name ILIKE '%' || $4 || '%') \
            AND (w.created_by = $5 OR w.folder_id IS NOT NULL OR EXISTS ( \
                  SELECT 1 FROM access_grants ag \
                   WHERE ag.scope_type = 'object' AND ag.object_type = 'sheet' \
                     AND ag.scope_id = w.id AND ag.effect = 'allow' \
                     AND (ag.expires_at IS NULL OR ag.expires_at > now()) \
                     AND ( (ag.principal_type = 'user' AND ag.principal_id = $5) \
                        OR (ag.principal_type = 'group' AND ag.principal_id IN \
                              (SELECT group_id FROM user_groups WHERE user_id = $5)) ) )) \
          ORDER BY w.updated_at DESC, w.id DESC",
    )
    .bind(ws.0)
    .bind(trashed)
    .bind(folder_id)
    .bind(q)
    .bind(user.0)
    .fetch_all(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(rows.into_iter().map(WorkbookSummary::from).collect())
}

/// Insert a workbook with its initial version 1.
pub async fn create(
    db: &Db,
    ws: WorkspaceId,
    owner: UserId,
    name: &str,
    folder_id: Option<Uuid>,
    doc: &WorkbookDoc,
) -> Result<Workbook> {
    let id = Uuid::new_v4();
    let doc_json = doc_to_json(doc)?;
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    sqlx::query(
        "INSERT INTO sheets.workbooks (id, workspace_id, name, folder_id, created_by, version) \
         VALUES ($1, $2, $3, $4, $5, 1)",
    )
    .bind(id)
    .bind(ws.0)
    .bind(name)
    .bind(folder_id)
    .bind(owner.0)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author, label) \
         VALUES ($1, 1, $2, $3, NULL)",
    )
    .bind(id)
    .bind(&doc_json)
    .bind(owner.0)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    tx.commit().await.map_err(row_err)?;
    get(db, ws, id)
        .await?
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("created workbook {id} vanished")))
}

async fn prune_versions(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    newest: i64,
) -> Result<()> {
    let oldest_kept = newest - VERSION_RETENTION + 1;
    sqlx::query("DELETE FROM sheets.workbook_versions WHERE workbook_id = $1 AND version < $2")
        .bind(workbook_id)
        .bind(oldest_kept)
        .execute(conn)
        .await
        .map_err(row_err)?;
    Ok(())
}

/// Save a new document under optimistic concurrency.
///
/// Autosave coalescing (spec §3 S1-3): when the latest version row belongs to the same author,
/// carries no label, has existed for less than [`AUTOSAVE_WINDOW_SECS`], and is not the initial
/// version 1, the row's document is updated in place and the workbook version stays the same.
/// Any other save inserts a new version and prunes retention to the last [`VERSION_RETENTION`].
pub async fn update(
    db: &Db,
    ws: WorkspaceId,
    id: Uuid,
    author: UserId,
    name: Option<&str>,
    doc: &WorkbookDoc,
    expected_rev: i64,
) -> Result<UpdateOutcome> {
    let doc_json = doc_to_json(doc)?;
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    // The row lock serialises concurrent saves; `rev` is the token the caller read.
    let locked: Option<(i64, i64, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT version, rev, deleted_at FROM sheets.workbooks \
          WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some((current, rev, deleted_at)) = locked else {
        return Ok(UpdateOutcome::NotFound);
    };
    if deleted_at.is_some() {
        // A trashed workbook is read-only.
        return Ok(UpdateOutcome::NotFound);
    }
    if rev != expected_rev {
        return Ok(UpdateOutcome::VersionConflict { current_rev: rev });
    }

    let latest: Option<(i64, Uuid, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT version, author, label, created_at FROM sheets.workbook_versions \
          WHERE workbook_id = $1 ORDER BY version DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let now = Utc::now();
    let coalesce = latest
        .as_ref()
        .is_some_and(|(v, author_id, label, created_at)| {
            *v == current
                && *v > 1
                && *author_id == author.0
                && label.is_none()
                && now.signed_duration_since(*created_at).num_seconds() < AUTOSAVE_WINDOW_SECS
        });

    if coalesce {
        sqlx::query(
            "UPDATE sheets.workbook_versions SET doc = $2 WHERE workbook_id = $1 AND version = $3",
        )
        .bind(id)
        .bind(&doc_json)
        .bind(current)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
        sqlx::query(
            "UPDATE sheets.workbooks \
                SET name = COALESCE($2::text, name), updated_at = now(), rev = rev + 1 \
              WHERE id = $1 AND workspace_id = $3",
        )
        .bind(id)
        .bind(name)
        .bind(ws.0)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    } else {
        let next = current + 1;
        sqlx::query(
            "UPDATE sheets.workbooks \
                SET version = $2, name = COALESCE($3::text, name), updated_at = now(), \
                    rev = rev + 1 \
              WHERE id = $1 AND workspace_id = $4",
        )
        .bind(id)
        .bind(next)
        .bind(name)
        .bind(ws.0)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
        sqlx::query(
            "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author, label) \
             VALUES ($1, $2, $3, $4, NULL)",
        )
        .bind(id)
        .bind(next)
        .bind(&doc_json)
        .bind(author.0)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
        prune_versions(&mut tx, id, next).await?;
    }

    // Read the state back inside the same transaction: what we return is what we committed.
    let wb = load(&mut tx, ws, id)
        .await?
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("workbook {id} vanished mid-update")))?;
    tx.commit().await.map_err(row_err)?;
    Ok(UpdateOutcome::Updated(wb))
}

/// Copy the current document of `source_id` into a new workbook owned by `caller`.
pub async fn duplicate(
    db: &Db,
    ws: WorkspaceId,
    caller: UserId,
    source_id: Uuid,
    name: &str,
) -> Result<Option<Workbook>> {
    let Some(source) = get(db, ws, source_id).await? else {
        return Ok(None);
    };
    if source.deleted_at.is_some() {
        // A trashed workbook is read-only: it cannot be copied either.
        return Ok(None);
    }
    let wb = create(db, ws, caller, name, source.folder_id, &source.doc).await?;
    Ok(Some(wb))
}

/// All versions of a workbook, newest first.
pub async fn list_versions(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
) -> Result<Vec<VersionSummary>> {
    let rows: Vec<(i64, Uuid, DateTime<Utc>, Option<String>)> = sqlx::query_as(
        "SELECT v.version, v.author, v.created_at, v.label \
           FROM sheets.workbook_versions v \
           JOIN sheets.workbooks w ON w.id = v.workbook_id \
          WHERE w.id = $1 AND w.workspace_id = $2 \
          ORDER BY v.version DESC",
    )
    .bind(workbook_id)
    .bind(ws.0)
    .fetch_all(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(rows
        .into_iter()
        .map(|(version, author, created_at, label)| VersionSummary {
            version,
            author,
            created_at,
            label,
        })
        .collect())
}

/// One version's document, scoped to its workbook and workspace.
pub async fn get_version(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
    version: i64,
) -> Result<Option<WorkbookDoc>> {
    let doc: Option<Value> = sqlx::query_scalar(
        "SELECT v.doc FROM sheets.workbook_versions v \
           JOIN sheets.workbooks w ON w.id = v.workbook_id \
          WHERE w.id = $1 AND w.workspace_id = $2 AND v.version = $3",
    )
    .bind(workbook_id)
    .bind(ws.0)
    .bind(version)
    .fetch_optional(&db.pool)
    .await
    .map_err(row_err)?;
    doc.map(doc_from_json).transpose()
}

/// Restore `from_version`'s document as a new version labelled "Restored from v{v}" (spec §3 S1-2).
pub async fn restore_version(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
    author: UserId,
    from_version: i64,
) -> Result<RestoreOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let locked: Option<(i64, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT version, deleted_at FROM sheets.workbooks \
          WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(workbook_id)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some((current, deleted_at)) = locked else {
        return Ok(RestoreOutcome::WorkbookNotFound);
    };
    if deleted_at.is_some() {
        // A trashed workbook is read-only.
        return Ok(RestoreOutcome::WorkbookNotFound);
    }
    let doc: Option<Value> = sqlx::query_scalar(
        "SELECT doc FROM sheets.workbook_versions WHERE workbook_id = $1 AND version = $2",
    )
    .bind(workbook_id)
    .bind(from_version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some(doc) = doc else {
        return Ok(RestoreOutcome::VersionNotFound);
    };
    let next = current + 1;
    let label = format!("Restored from v{from_version}");
    sqlx::query(
        "UPDATE sheets.workbooks SET version = $2, updated_at = now(), rev = rev + 1 \
          WHERE id = $1 AND workspace_id = $3",
    )
    .bind(workbook_id)
    .bind(next)
    .bind(ws.0)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author, label) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(workbook_id)
    .bind(next)
    .bind(&doc)
    .bind(author.0)
    .bind(&label)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    prune_versions(&mut tx, workbook_id, next).await?;
    let wb = load(&mut tx, ws, workbook_id).await?.ok_or_else(|| {
        Error::Internal(anyhow::anyhow!(
            "workbook {workbook_id} vanished mid-restore"
        ))
    })?;
    tx.commit().await.map_err(row_err)?;
    Ok(RestoreOutcome::Restored(wb))
}

/// Move a workbook to or out of the trash. `false` when it does not exist in `ws`.
pub async fn set_trashed(db: &Db, ws: WorkspaceId, id: Uuid, trashed: bool) -> Result<bool> {
    let res = sqlx::query(
        "UPDATE sheets.workbooks \
            SET deleted_at = CASE WHEN $3 THEN COALESCE(deleted_at, now()) ELSE NULL END, \
                updated_at = now() \
          WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(ws.0)
    .bind(trashed)
    .execute(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(res.rows_affected() > 0)
}

/// Permanently delete a TRASHED workbook (versions and boundary index cascade).
pub async fn delete(db: &Db, ws: WorkspaceId, id: Uuid) -> Result<DeleteOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let deleted_at: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        "SELECT deleted_at FROM sheets.workbooks \
          WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some(deleted_at) = deleted_at else {
        return Ok(DeleteOutcome::NotFound);
    };
    if deleted_at.is_none() {
        return Ok(DeleteOutcome::NotTrashed);
    }
    sqlx::query(
        "DELETE FROM access_grants \
          WHERE scope_type = 'object' AND object_type = 'sheet' AND scope_id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    sqlx::query("DELETE FROM tag_assignments WHERE object_type = 'sheet' AND object_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    sqlx::query("DELETE FROM sheets.workbooks WHERE id = $1 AND workspace_id = $2")
        .bind(id)
        .bind(ws.0)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    tx.commit().await.map_err(row_err)?;
    Ok(DeleteOutcome::Deleted)
}
