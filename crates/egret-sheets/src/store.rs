//! Workbook store (spec §4–§5): workbooks, versions, retention, autosave coalescing.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use egret_core::ids::{UserId, WorkspaceId};
use egret_core::{Error, Result};
use egret_metastore::Db;
use serde_json::Value;
use uuid::Uuid;

use crate::coedit::{log, MAX_EDITORS};
use crate::collab::comments::names_of;
use crate::collab::lease::{self, LeaseCheck, LeaseRow, WriteGuard};
use crate::collab::places;
use crate::doc;
use crate::dto::{
    CoeditSetting, SheetTab, TabKind, ValidationError, VersionAuthor, VersionSummary, Workbook,
    WorkbookDoc, WorkbookSummary, DELETED_USER,
};
use crate::settings;
use crate::sheet::content::{self, Grid, SheetContent};
use crate::sheet::shift;

/// Last versions kept per workbook, pruned inline at insert (spec §3 S1-3).
pub const VERSION_RETENTION: i64 = 200;

/// Autosave saves by the same user within this window update the same version row.
pub const AUTOSAVE_WINDOW_SECS: i64 = 60;

#[derive(Debug)]
pub enum UpdateOutcome {
    Updated(Workbook),
    NotFound,
    /// `current_rev` is the concurrency token (ETag), not the history version. `applied`: the
    /// refused write's `X-Egret-Sheet-Write` is the last accepted write (S5 §5.2).
    VersionConflict {
        current_rev: i64,
        applied: bool,
    },
    /// S5 §4.5: someone else holds the edit lease, or it is reserved for someone else.
    Locked(LeaseRow),
    /// S5 §4.5: the write sent a lease that is not the current one.
    Lost(LeaseRow),
    /// The sheet tabs of the saved document would hold more filled cells than `limit`.
    SheetTooLarge {
        limit: u64,
        would: u64,
    },
    /// A field of the saved document is over a workspace limit (a new sheet tab copying stored
    /// content past `sheets.max_sheet_rows`: `tabs[i].content`).
    Invalid(ValidationError),
    /// A new or moved table or pivot would cover filled cells (409 `object_overlap`).
    ObjectOverlap {
        /// The object's place in its sheet's `objects`.
        index: usize,
        message: String,
    },
    /// Co-editing: the workspace setting was turned off while the write was on its way.
    CoeditOff,
    /// Co-editing: the workbook already has [`MAX_EDITORS`] others writing.
    CoeditFull,
}

/// One sheet-tab content to store with a save (content-addressed per workbook).
#[derive(Debug, Clone)]
pub struct NewContent {
    pub hash: [u8; 32],
    pub content: SheetContent,
    /// Filled (non-empty input) cells.
    pub cells: u32,
}

impl NewContent {
    pub fn of(content: SheetContent, cells: u32) -> Self {
        Self {
            hash: content::hash(&content),
            content,
            cells,
        }
    }

    pub fn empty() -> Self {
        Self::of(SheetContent::default(), 0)
    }
}

#[derive(Debug)]
pub enum RestoreOutcome {
    Restored(Workbook),
    WorkbookNotFound,
    VersionNotFound,
    /// The restored document is over a workspace limit; nothing was written.
    Refused(LimitBreach),
    /// S5: a stale optional `If-Match`.
    VersionConflict {
        current_rev: i64,
        applied: bool,
    },
    /// S5 §4.5, as for [`UpdateOutcome::Locked`].
    Locked(LeaseRow),
    /// S5 §4.5, as for [`UpdateOutcome::Lost`].
    Lost(LeaseRow),
}

/// The answer of [`put_import_content`].
#[derive(Debug)]
pub enum ImportPut {
    /// Stored; the content ref for the new tab.
    Stored(String),
    NotFound,
    Locked(LeaseRow),
    Lost(LeaseRow),
}

#[derive(Debug)]
pub enum DuplicateOutcome {
    Created(Workbook),
    NotFound,
    /// The source document is over a workspace limit; no copy was made.
    Refused(LimitBreach),
}

/// The workspace limits a duplicate or a restore re-checks, as a PUT and cell ops do: a limit
/// lowered after a document was saved must not be bypassed by copying it back (S2 QA S3a).
#[derive(Debug, Clone, Copy)]
pub struct DocCaps {
    /// Tabs and calculated columns per data tab (`sheets.max_tabs`, `sheets.max_calc_columns`).
    pub doc: doc::Limits,
    /// Filled cells across the sheet tabs (`sheets.max_cells`, at most the server ceiling).
    pub max_filled_cells: u64,
    /// Rows a sheet tab may use (`sheets.max_sheet_rows`).
    pub max_sheet_rows: u32,
}

/// Why a document is over a [`DocCaps`] limit.
#[derive(Debug)]
pub enum LimitBreach {
    /// 413 `sheet_too_large` (`kind: filled`).
    SheetTooLarge { limit: u64, would: u64 },
    /// 400 `invalid_input` naming the field (`tabs[i].calculated`, `tabs[i].content`, `tabs`).
    Invalid(ValidationError),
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
    bookmarked: bool,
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
            bookmarked: r.bookmarked,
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
    layout_rev: i64,
    doc_rev: i64,
    deleted_at: Option<DateTime<Utc>>,
    doc: Value,
}

fn row_err(e: sqlx::Error) -> Error {
    if egret_metastore::folder_gone(&e) {
        return Error::NotFound("folder".into());
    }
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
                w.version, w.rev, w.layout_rev, w.doc_rev, w.deleted_at, v.doc \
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
            layout_rev: r.layout_rev,
            doc_rev: r.doc_rev,
            deleted_at: r.deleted_at,
            doc: doc_from_json(r.doc)?,
            // S4 B1: the contract only; B3 reads the last run from the refresh point.
            refresh_status: None,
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
    user: UserId,
    folder_id: Option<Uuid>,
    q: Option<&str>,
    trashed: bool,
) -> Result<Vec<WorkbookSummary>> {
    let rows: Vec<SummaryRow> = sqlx::query_as(
        "SELECT w.id, w.name, w.folder_id, w.created_by, \
                NULLIF(btrim(u.name), '') AS created_by_name, \
                w.created_at, w.updated_at, w.version, w.deleted_at, \
                EXISTS (SELECT 1 FROM analytics.bookmarks b \
                         WHERE b.user_id = $5 AND b.entity_type = 'sheet' \
                           AND b.entity_id = w.id) AS bookmarked \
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
    .bind(user.0)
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
                w.version, w.deleted_at, \
                EXISTS (SELECT 1 FROM analytics.bookmarks b \
                         WHERE b.user_id = $5 AND b.entity_type = 'sheet' \
                           AND b.entity_id = w.id) AS bookmarked \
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

/// Move a workbook into a folder (`Some`) or back to Uncategorized (`None`). Changes only
/// `folder_id`: never the document, its history version, its `rev`, or an edit lease.
pub async fn set_folder(
    db: &Db,
    ws: WorkspaceId,
    id: Uuid,
    folder_id: Option<Uuid>,
) -> Result<bool> {
    let res = sqlx::query(
        "UPDATE sheets.workbooks SET folder_id = $3 WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(ws.0)
    .bind(folder_id)
    .execute(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(res.rows_affected() > 0)
}

/// Bookmark a workbook for `user` (idempotent).
pub async fn add_bookmark(db: &Db, user: UserId, workbook_id: Uuid) -> Result<()> {
    sqlx::query(
        "INSERT INTO analytics.bookmarks (user_id, entity_type, entity_id) \
         VALUES ($1, 'sheet', $2) ON CONFLICT DO NOTHING",
    )
    .bind(user.0)
    .bind(workbook_id)
    .execute(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(())
}

/// Remove `user`'s bookmark from a workbook (idempotent).
pub async fn remove_bookmark(db: &Db, user: UserId, workbook_id: Uuid) -> Result<()> {
    sqlx::query(
        "DELETE FROM analytics.bookmarks \
          WHERE user_id = $1 AND entity_type = 'sheet' AND entity_id = $2",
    )
    .bind(user.0)
    .bind(workbook_id)
    .execute(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(())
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
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let id = insert_from(&mut tx, ws, owner, name, folder_id, doc, None).await?;
    tx.commit().await.map_err(row_err)?;
    created(db, ws, id).await
}

async fn created(db: &Db, ws: WorkspaceId, id: Uuid) -> Result<Workbook> {
    get(db, ws, id)
        .await?
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("created workbook {id} vanished")))
}

/// Insert a workbook in `conn`'s transaction; with `copy_from`, the sheet contents its doc
/// refers to are copied from that workbook (same workspace), so a duplicate keeps its sheet
/// tabs, and a content that is not there is an error, not an empty sheet. Without it, every
/// content ref becomes the empty sheet.
async fn insert_from(
    conn: &mut sqlx::PgConnection,
    ws: WorkspaceId,
    owner: UserId,
    name: &str,
    folder_id: Option<Uuid>,
    doc: &WorkbookDoc,
    copy_from: Option<Uuid>,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let mut doc = doc.clone();
    sqlx::query(
        "INSERT INTO sheets.workbooks (id, workspace_id, name, folder_id, created_by, version) \
         VALUES ($1, $2, $3, $4, $5, 1)",
    )
    .bind(id)
    .bind(ws.0)
    .bind(name)
    .bind(folder_id)
    .bind(owner.0)
    .execute(&mut *conn)
    .await
    .map_err(row_err)?;
    if let Some(source) = copy_from {
        let mut refs: Vec<Vec<u8>> = sheet_refs(&doc).into_iter().map(|h| h.to_vec()).collect();
        refs.sort();
        refs.dedup();
        let copied = sqlx::query(
            "INSERT INTO sheets.tab_contents (workbook_id, hash, content, cells) \
             SELECT $1, c.hash, c.content, c.cells FROM sheets.tab_contents c \
              WHERE c.workbook_id = $2 AND c.hash = ANY($3)",
        )
        .bind(id)
        .bind(source)
        .bind(&refs)
        .execute(&mut *conn)
        .await
        .map_err(row_err)?
        .rows_affected();
        if copied != refs.len() as u64 {
            return Err(Error::Internal(anyhow::anyhow!(
                "workbook {source}: a sheet tab's content is missing"
            )));
        }
    }
    settle_sheet_refs(&mut *conn, id, &mut doc, None).await?;
    let doc_json = doc_to_json(&doc)?;
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author, label) \
         VALUES ($1, 1, $2, $3, NULL)",
    )
    .bind(id)
    .bind(&doc_json)
    .bind(owner.0)
    .execute(&mut *conn)
    .await
    .map_err(row_err)?;
    Ok(id)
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
        .execute(&mut *conn)
        .await
        .map_err(row_err)?;
    // S5 B6: the places of pruned versions go; the oldest one still needed stays.
    places::prune(conn, workbook_id, oldest_kept).await
}

/// The content refs of a document's sheet tabs that parse as `sha256:` refs.
fn sheet_refs(doc: &WorkbookDoc) -> Vec<[u8; 32]> {
    doc.tabs
        .iter()
        .filter(|t| t.kind == TabKind::Sheet)
        .filter_map(|t| t.content.as_deref().and_then(content::parse_ref))
        .collect()
}

/// Store `c` for the workbook unless an identical content is already there.
async fn put_content(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    c: &NewContent,
) -> Result<()> {
    let json = serde_json::to_value(&c.content)
        .map_err(|e| Error::Internal(anyhow::anyhow!("sheet content serialise: {e}")))?;
    sqlx::query(
        "INSERT INTO sheets.tab_contents (workbook_id, hash, content, cells) \
         VALUES ($1, $2, $3, $4) ON CONFLICT (workbook_id, hash) DO NOTHING",
    )
    .bind(workbook_id)
    .bind(c.hash.as_slice())
    .bind(&json)
    .bind(c.cells as i32)
    .execute(conn)
    .await
    .map_err(row_err)?;
    Ok(())
}

/// The server owns sheet-tab content refs (S2 §6.1). A sheet tab that already exists in
/// `previous` keeps its stored ref whatever the client sent; a new sheet tab keeps the sent ref
/// only when that content is already stored for this workbook (duplicating a tab); every other
/// sheet tab gets the empty content.
async fn settle_sheet_refs(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    doc: &mut WorkbookDoc,
    previous: Option<&WorkbookDoc>,
) -> Result<()> {
    let sent: Vec<Vec<u8>> = sheet_refs(doc).into_iter().map(|h| h.to_vec()).collect();
    let stored: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT hash FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = ANY($2)",
    )
    .bind(workbook_id)
    .bind(&sent)
    .fetch_all(&mut *conn)
    .await
    .map_err(row_err)?;
    let empty = content::empty_ref();
    let mut needs_empty = false;
    for tab in doc.tabs.iter_mut().filter(|t| t.kind == TabKind::Sheet) {
        let kept = previous
            .and_then(|p| {
                p.tabs
                    .iter()
                    .find(|o| o.key == tab.key && o.kind == TabKind::Sheet)
            })
            .and_then(|o| o.content.clone());
        let resolved = kept.or_else(|| {
            tab.content
                .as_deref()
                .and_then(content::parse_ref)
                .filter(|h| stored.iter().any(|s| s.as_slice() == h.as_slice()))
                .map(|h| content::content_ref(&h))
        });
        let r = resolved.unwrap_or_else(|| empty.clone());
        needs_empty |= r == empty;
        tab.content = Some(r);
    }
    if needs_empty {
        put_content(conn, workbook_id, &NewContent::empty()).await?;
    }
    Ok(())
}

/// Tabs and tables `doc` renames from `previous` rewrite every sheet formula that names them
/// (S2 §6.3, G3 C4): changed contents are stored under their new hash and the tabs point at it.
/// A sheet tab's rename rewrites `Name!A1`; a data tab's or table object's rewrites `Name[Col]`.
/// The one place both saves (a PUT and an ops batch) call.
async fn rename_in_formulas(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    doc: &mut WorkbookDoc,
    previous: &WorkbookDoc,
) -> Result<()> {
    let mut sheets: Vec<(String, String)> = Vec::new();
    let mut renames: Vec<(String, String)> = Vec::new();
    for t in &doc.tabs {
        let Some(old) = previous.tabs.iter().find(|o| o.key == t.key) else {
            continue;
        };
        if old.name == t.name {
            continue;
        }
        let pair = (old.name.clone(), t.name.clone());
        if t.kind == TabKind::Sheet {
            sheets.push(pair);
        } else {
            renames.push(pair);
        }
    }
    // A table object is named like a data tab (`Orders[Col]`): its rename rewrites the same way.
    let tables = |d: &WorkbookDoc| -> Vec<(String, String)> {
        crate::doc::data_sources(d)
            .into_iter()
            .filter(|t| t.kind == TabKind::Data)
            .map(|t| (t.key, t.name))
            .collect()
    };
    let old_tables = tables(previous);
    for (key, name) in tables(doc) {
        let in_tabs = doc.tabs.iter().any(|t| t.key == key);
        if let Some((_, old)) = old_tables.iter().find(|(k, _)| *k == key) {
            if !in_tabs && *old != name {
                renames.push((old.clone(), name));
            }
        }
    }
    if renames.is_empty() && sheets.is_empty() {
        return Ok(());
    }
    let edit = shift::Edit::Rename {
        sheets: &sheets,
        tables: &renames,
    };
    let hashes = sheet_refs(doc);
    let mut moved: Vec<([u8; 32], String)> = Vec::new();
    for (hash, stored) in contents_by_hash(&mut *conn, workbook_id, &hashes).await? {
        let mut grid = Grid::from_content(&stored)
            .map_err(|e| Error::Internal(anyhow::anyhow!("stored sheet content: {e}")))?;
        let mut changed = false;
        for cell in grid.cells.values_mut() {
            if let Some(v) = shift::rewrite(&cell.input, "", &edit) {
                cell.input = v;
                changed = true;
            }
        }
        changed |= crate::sheet::cond_rules::rename(&mut grid.cond_formats, &edit);
        if changed {
            let c = NewContent::of(grid.to_content(), grid.filled());
            put_content(conn, workbook_id, &c).await?;
            moved.push((hash, content::content_ref(&c.hash)));
        }
    }
    for tab in doc.tabs.iter_mut().filter(|t| t.kind == TabKind::Sheet) {
        let now = tab.content.as_deref().and_then(content::parse_ref);
        if let Some((_, r)) = moved.iter().find(|(h, _)| Some(*h) == now) {
            tab.content = Some(r.clone());
        }
    }
    Ok(())
}

/// A new sheet tab that shares its content with another (a duplicated tab) has the values of a
/// linked extract without the link (G6): one link belongs to one block. A tab that comes back
/// after it was deleted keeps its own.
async fn drop_copied_links(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    doc: &mut WorkbookDoc,
    previous: &WorkbookDoc,
) -> Result<()> {
    let kept = |t: &SheetTab| {
        let mut old = previous.tabs.iter();
        old.any(|o| o.key == t.key && o.kind == TabKind::Sheet)
    };
    let hash_of = |t: &SheetTab| t.content.as_deref().and_then(content::parse_ref);
    let sheets = |d: &WorkbookDoc, new: bool| -> Vec<[u8; 32]> {
        let tabs = d.tabs.iter().filter(|t| t.kind == TabKind::Sheet);
        tabs.filter(|t| kept(t) != new)
            .filter_map(hash_of)
            .collect()
    };
    let linked = |c: &SheetContent| !c.extracts.is_empty();
    let mut copies = contents_by_hash(&mut *conn, workbook_id, &sheets(doc, true)).await?;
    copies.retain(|(_, c)| linked(c));
    if copies.is_empty() {
        return Ok(());
    }
    let others = contents_by_hash(&mut *conn, workbook_id, &sheets(doc, false)).await?;
    let mut taken: BTreeSet<String> = others
        .into_iter()
        .flat_map(|(_, c)| c.extracts)
        .map(|l| l.id)
        .collect();
    let new: Vec<usize> = (0..doc.tabs.len())
        .filter(|i| doc.tabs[*i].kind == TabKind::Sheet && !kept(&doc.tabs[*i]))
        .collect();
    for i in new {
        let hash = hash_of(&doc.tabs[i]);
        let Some((_, c)) = copies.iter().find(|(h, _)| Some(*h) == hash) else {
            continue;
        };
        let mut c = c.clone();
        let had = c.extracts.len();
        c.extracts.retain(|l| taken.insert(l.id.clone()));
        if c.extracts.len() == had {
            continue;
        }
        let filled = Grid::from_content(&c)
            .map_err(|e| Error::Internal(anyhow::anyhow!("stored sheet content: {e}")))?
            .filled();
        let c = NewContent::of(c, filled);
        put_content(conn, workbook_id, &c).await?;
        doc.tabs[i].content = Some(content::content_ref(&c.hash));
    }
    Ok(())
}

/// Every rename `doc` makes against `previous`: calculated-column formulas, then sheet formulas.
/// True when the document or any stored sheet content changed because of it.
async fn apply_renames(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    doc: &mut WorkbookDoc,
    previous: &WorkbookDoc,
) -> Result<bool> {
    let before = doc.clone();
    crate::calc::rename_in_calc_formulas(doc, previous);
    rename_in_formulas(conn, workbook_id, doc, previous).await?;
    Ok(*doc != before)
}

/// Filled cells across the document's sheet tabs (a tab sharing content counts again).
async fn sheet_cells(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    doc: &WorkbookDoc,
) -> Result<u64> {
    let refs = sheet_refs(doc);
    if refs.is_empty() {
        return Ok(0);
    }
    let keys: Vec<Vec<u8>> = refs.iter().map(|h| h.to_vec()).collect();
    let rows: Vec<(Vec<u8>, i32)> = sqlx::query_as(
        "SELECT hash, cells FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = ANY($2)",
    )
    .bind(workbook_id)
    .bind(&keys)
    .fetch_all(conn)
    .await
    .map_err(row_err)?;
    Ok(refs
        .iter()
        .map(|h| {
            rows.iter()
                .find(|(k, _)| k.as_slice() == h.as_slice())
                .map_or(0, |(_, n)| *n as u64)
        })
        .sum())
}

/// Filled cells across the sheet tabs of `doc`, a workbook's saved document (S4 import: the
/// room an imported sheet has under `max_cells`).
pub async fn doc_sheet_cells(db: &Db, workbook_id: Uuid, doc: &WorkbookDoc) -> Result<u64> {
    let mut conn = db.pool.acquire().await.map_err(row_err)?;
    sheet_cells(&mut conn, workbook_id, doc).await
}

/// Store an imported sheet's content for the workbook and return its ref (S4 import commit).
/// Not yet in the document: the client adds a tab with this ref in the next PUT, which keeps
/// it because the content is stored for this workbook. It is pinned for [`IMPORT_PIN`] from
/// now, even when the same content was stored before, so saves in between leave it.
pub async fn put_import_content(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
    guard: &WriteGuard,
    content: SheetContent,
    cells: u32,
) -> Result<ImportPut> {
    let c = NewContent::of(content, cells);
    let json = serde_json::to_value(&c.content)
        .map_err(|e| Error::Internal(anyhow::anyhow!("sheet content serialise: {e}")))?;
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let live: Option<bool> = sqlx::query_scalar(
        "SELECT deleted_at IS NULL FROM sheets.workbooks \
          WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(workbook_id)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    if live != Some(true) {
        return Ok(ImportPut::NotFound);
    }
    let check = lease::check_write(&mut tx, workbook_id, guard).await?;
    match check {
        LeaseCheck::Locked => {
            return Ok(ImportPut::Locked(
                lease::state_in(&mut tx, workbook_id).await?,
            ))
        }
        LeaseCheck::Lost => {
            return Ok(ImportPut::Lost(
                lease::state_in(&mut tx, workbook_id).await?,
            ))
        }
        LeaseCheck::Free | LeaseCheck::Held => {}
    }
    // The workbook `rev` does not move (the next PUT adds the tab), so `last_write_id` stays.
    lease::renew_held(&mut tx, workbook_id, guard, check).await?;
    sqlx::query(
        "INSERT INTO sheets.tab_contents (workbook_id, hash, content, cells, pinned_until) \
         VALUES ($1, $2, $3, $4, now() + $5::interval) \
         ON CONFLICT (workbook_id, hash) DO UPDATE SET pinned_until = EXCLUDED.pinned_until",
    )
    .bind(workbook_id)
    .bind(c.hash.as_slice())
    .bind(&json)
    .bind(c.cells as i32)
    .bind(IMPORT_PIN)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    tx.commit().await.map_err(row_err)?;
    Ok(ImportPut::Stored(content::content_ref(&c.hash)))
}

/// Check `doc` (whose sheet contents are stored under `workbook_id`) against `caps`.
/// `previous` is the document it replaces, for the calculated-column rule
/// ([`doc::check_calc_columns`]); `None` for a new workbook.
async fn check_caps(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    doc: &WorkbookDoc,
    previous: Option<&WorkbookDoc>,
    caps: &DocCaps,
) -> Result<Option<LimitBreach>> {
    let relaxed = doc::Limits {
        max_calc_columns: usize::MAX,
        ..caps.doc
    };
    if let Err(e) = doc::validate_with(doc, &relaxed)
        .and_then(|()| doc::check_calc_columns(doc, previous, caps.doc.max_calc_columns))
    {
        return Ok(Some(LimitBreach::Invalid(e)));
    }
    let would = sheet_cells(&mut *conn, workbook_id, doc).await?;
    if would > caps.max_filled_cells {
        return Ok(Some(LimitBreach::SheetTooLarge {
            limit: caps.max_filled_cells,
            would,
        }));
    }
    for (i, tab) in doc.tabs.iter().enumerate() {
        if tab.kind != TabKind::Sheet {
            continue;
        }
        if let Some(e) =
            tab_rows_breach(&mut *conn, workbook_id, i, tab, caps.max_sheet_rows).await?
        {
            return Ok(Some(LimitBreach::Invalid(e)));
        }
    }
    Ok(None)
}

/// `tabs[i].content` when sheet tab `i`'s stored content uses a row at or past `max_rows`.
async fn tab_rows_breach(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    i: usize,
    tab: &crate::dto::SheetTab,
    max_rows: u32,
) -> Result<Option<ValidationError>> {
    if max_rows >= content::MAX_ROWS {
        // Stored content never reaches past the hard ceiling.
        return Ok(None);
    }
    let Some(hash) = tab.content.as_deref().and_then(content::parse_ref) else {
        return Ok(None);
    };
    let found = contents_by_hash(&mut *conn, workbook_id, &[hash]).await?;
    let Some((_, c)) = found.into_iter().next() else {
        return Ok(None);
    };
    let grid = Grid::from_content(&c)
        .map_err(|e| Error::Internal(anyhow::anyhow!("stored sheet content: {e}")))?;
    Ok(grid.last_row().filter(|r| *r >= max_rows).map(|last| {
        ValidationError::new(
            format!("tabs[{i}].content"),
            format!(
                "this sheet tab uses row {}, past this workspace's limit of {max_rows} rows per \
                 sheet tab",
                last + 1
            ),
        )
    }))
}

/// The limits a PUT shares with the object ops (G3 B4), for each table or pivot that is new or
/// whose sheet or footprint changed since `previous`: its last row stays within `max_rows` (one
/// already past a lowered limit may only move up or shrink, on whichever sheet it lands), and it
/// covers no filled cell of its sheet. A chart that fills its sheet (G5) needs it empty too.
/// Objects left where they were are not re-checked, so an older document keeps saving.
async fn objects_breach(
    conn: &mut sqlx::PgConnection,
    workbook_id: Uuid,
    doc: &WorkbookDoc,
    previous: &WorkbookDoc,
    max_rows: u32,
) -> Result<Option<UpdateOutcome>> {
    use crate::sheet::objects::{fills_sheet, footprint};
    use crate::sheet::{content::MAX_COLS, content::MAX_ROWS};
    let limits = (MAX_ROWS, MAX_COLS);
    // Where the object stood: its host tab's key and its footprint.
    let was = |id: &str| {
        previous.tabs.iter().find_map(|t| {
            let o = t.objects.iter().find(|o| o.id() == id)?;
            Some((t.key.as_str(), footprint(o, limits)?))
        })
    };
    for (i, tab) in doc.tabs.iter().enumerate() {
        let mut grid: Option<Grid> = None;
        for (j, obj) in tab.objects.iter().enumerate() {
            // A floating chart has none.
            let Some(fp) = footprint(obj, limits) else {
                continue;
            };
            let was_here = was(obj.id());
            if was_here == Some((tab.key.as_str(), fp)) {
                continue;
            }
            let old = was_here.map(|(_, f)| f);
            if !fills_sheet(obj) && fp.r1 >= max_rows {
                let stays = old.is_some_and(|o| o.r1 >= max_rows && fp.r1 <= o.r1);
                if !stays {
                    return Ok(Some(UpdateOutcome::Invalid(ValidationError::new(
                        format!("tabs[{i}].objects[{j}].size"),
                        format!(
                            "row {} is past this workspace's limit of {max_rows} rows per sheet tab",
                            fp.r1 + 1
                        ),
                    ))));
                }
            }
            if grid.is_none() {
                let hash = tab.content.as_deref().and_then(content::parse_ref);
                let stored = match hash {
                    Some(h) => contents_by_hash(&mut *conn, workbook_id, &[h]).await?,
                    None => Vec::new(),
                };
                grid = Some(match stored.into_iter().next() {
                    Some((_, c)) => Grid::from_content(&c).map_err(|e| {
                        Error::Internal(anyhow::anyhow!("stored sheet content: {e}"))
                    })?,
                    None => Grid::default(),
                });
            }
            if grid
                .as_ref()
                .is_some_and(|g| crate::sheet::ops::filled_in(g, &fp))
            {
                if crate::sheet::charts::fills(obj) {
                    return Ok(Some(UpdateOutcome::Invalid(ValidationError::new(
                        format!("tabs[{i}].objects[{j}].fill_sheet"),
                        crate::sheet::charts::NEEDS_EMPTY_SHEET,
                    ))));
                }
                return Ok(Some(UpdateOutcome::ObjectOverlap {
                    index: j,
                    message: crate::sheet::ops::filled_message(&fp),
                }));
            }
        }
    }
    Ok(None)
}

/// How long an import commit pins its content: it is stored before the client's PUT adds the
/// tab, and a save in between must not prune it.
const IMPORT_PIN: &str = "10 minutes";

/// How long a coalesced save keeps the contents only the replaced document used, for a
/// request that read that document just before (it loads the contents in a second query).
const REPLACED_PIN: &str = "1 minute";

/// Delete the workbook's contents no remaining version refers to, unless an import commit
/// pinned them less than [`IMPORT_PIN`] ago.
async fn prune_contents(conn: &mut sqlx::PgConnection, workbook_id: Uuid) -> Result<()> {
    sqlx::query(
        "DELETE FROM sheets.tab_contents c \
          WHERE c.workbook_id = $1 \
            AND (c.pinned_until IS NULL OR c.pinned_until <= now()) AND NOT EXISTS ( \
                SELECT 1 FROM sheets.workbook_versions v, \
                       jsonb_array_elements(v.doc -> 'tabs') t \
                 WHERE v.workbook_id = $1 \
                   AND t ->> 'content' = 'sha256:' || encode(c.hash, 'hex'))",
    )
    .bind(workbook_id)
    .execute(conn)
    .await
    .map_err(row_err)?;
    Ok(())
}

/// Stored sheet contents of a workbook by hash (only the ones found).
pub async fn load_contents(
    db: &Db,
    workbook_id: Uuid,
    hashes: &[[u8; 32]],
) -> Result<Vec<([u8; 32], SheetContent)>> {
    contents_by_hash(&db.pool, workbook_id, hashes).await
}

async fn contents_by_hash<'e>(
    exec: impl sqlx::PgExecutor<'e>,
    workbook_id: Uuid,
    hashes: &[[u8; 32]],
) -> Result<Vec<([u8; 32], SheetContent)>> {
    let keys: Vec<Vec<u8>> = hashes.iter().map(|h| h.to_vec()).collect();
    let rows: Vec<(Vec<u8>, Value)> = sqlx::query_as(
        "SELECT hash, content FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = ANY($2)",
    )
    .bind(workbook_id)
    .bind(&keys)
    .fetch_all(exec)
    .await
    .map_err(row_err)?;
    rows.into_iter()
        .map(|(h, v)| {
            let hash: [u8; 32] = h
                .try_into()
                .map_err(|_| Error::Internal(anyhow::anyhow!("tab_contents hash length")))?;
            let c: SheetContent = serde_json::from_value(v)
                .map_err(|e| Error::Internal(anyhow::anyhow!("stored sheet content: {e}")))?;
            Ok((hash, c))
        })
        .collect()
}

/// Whether a PUT of `doc` over `previous` moves `layout_rev`: the ordered tab keys changed, or
/// a name a formula can refer to changed (S5 F3a).
///
/// This widens spec §5.3, which moved `layout_rev` for row and column moves only: an unsent
/// formula such as `=Orders!A1` replayed after a rename would point at another tab, because
/// [`rename_in_formulas`] rewrites stored content only. So a tab name (any kind), a data tab's
/// calculated column id or name, and a data column's label move it too, and the client's
/// `canReapply` refuses the replay. Compared per key, so swapping two names in one PUT counts.
/// A pure format or value change (widths, formats, freezes, sort, filters, the active tab, a
/// first resize that adds an unlabelled column entry) leaves it alone.
///
/// Schema 2 (G2 join): a sheet tab's ordered object keys, and a table object's name,
/// calculated columns, column labels, size, `fill_sheet`, column order and hidden columns
/// (G3 A5: its footprint and what it shows), count the same way: `Orders[Amount]` is a formula
/// name like a data tab's. Pivot and chart names are not, and their other settings are plain
/// updates.
fn moves_layout(previous: &WorkbookDoc, doc: &WorkbookDoc) -> bool {
    use std::collections::BTreeSet;
    type Pairs<'a> = BTreeSet<(&'a str, &'a str)>;
    /// (key, name, calculated (id, name), column (id, label), shape).
    type Named<'a> = (&'a str, &'a str, Pairs<'a>, Pairs<'a>, String);
    fn named<'a>(
        key: &'a str,
        name: &'a str,
        calc: &'a [crate::dto::CalcColumn],
        columns: &'a [crate::dto::TabColumn],
    ) -> Named<'a> {
        let calc = calc
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        let labels = columns
            .iter()
            .filter_map(|c| Some((c.id.as_str(), c.label.as_deref()?)))
            .collect();
        (key, name, calc, labels, String::new())
    }
    fn names(d: &WorkbookDoc) -> Vec<(Named<'_>, Vec<Named<'_>>)> {
        d.tabs
            .iter()
            .map(|t| {
                let tab = match t.kind {
                    TabKind::Data => named(&t.key, &t.name, &t.calculated, &t.columns),
                    _ => named(&t.key, &t.name, &[], &[]),
                };
                let objects = t
                    .objects
                    .iter()
                    .map(|o| match o {
                        crate::dto::SheetObject::Table {
                            id,
                            name,
                            calculated,
                            columns,
                            size,
                            fill_sheet,
                            order,
                            ..
                        } => {
                            let mut n = named(id, name, calculated, columns);
                            // The footprint and the columns it shows (A5): an unsent op that
                            // assumed the old ones must not be replayed.
                            let hidden: Vec<&str> = columns
                                .iter()
                                .filter(|c| c.hidden)
                                .map(|c| c.id.as_str())
                                .collect();
                            n.4 = format!(
                                "{}x{}|{fill_sheet}|{order:?}|{hidden:?}",
                                size.rows, size.cols
                            );
                            n
                        }
                        other => named(other.id(), "", &[], &[]),
                    })
                    .collect();
                (tab, objects)
            })
            .collect()
    }
    names(previous) != names(doc)
}

/// Whether a table has other conditional formatting rules in `doc` than in `previous` (G7b). The
/// tables that came or went move the layout.
fn changes_table_rules(previous: &WorkbookDoc, doc: &WorkbookDoc) -> bool {
    fn rules(d: &WorkbookDoc) -> impl Iterator<Item = (&str, &[crate::dto::CondRule])> {
        let objects = d.tabs.iter().flat_map(|t| &t.objects);
        objects.filter_map(|o| match o {
            crate::dto::SheetObject::Table {
                id, cond_formats, ..
            } => Some((id.as_str(), cond_formats.as_slice())),
            _ => None,
        })
    }
    let before: std::collections::BTreeMap<_, _> = rules(previous).collect();
    let mut now = rules(doc);
    now.any(|(id, list)| before.get(id).is_some_and(|old| *old != list))
}

/// Whether an object of `previous` is another one in `doc`: a table sorted or filtered, its
/// columns or look, a pivot's fields. Objects that came or went move the layout.
fn changes_objects(previous: &WorkbookDoc, doc: &WorkbookDoc) -> bool {
    fn objects(d: &WorkbookDoc) -> impl Iterator<Item = &crate::dto::SheetObject> {
        d.tabs.iter().flat_map(|t| &t.objects)
    }
    let before: std::collections::BTreeMap<_, _> = objects(previous).map(|o| (o.id(), o)).collect();
    objects(doc).any(|o| before.get(o.id()).is_some_and(|old| *old != o))
}

/// What a save writes besides the document.
enum Save<'a> {
    /// A client PUT: content refs are settled against the stored document.
    Put {
        max_filled_cells: u64,
        max_sheet_rows: u32,
        /// Edited together: the save gets a log row of its own, with no steps.
        logged: bool,
    },
    /// A cell-ops save: the server built the refs and brings the new contents. `layout`: the
    /// ops inserted or deleted rows or columns (S5 `layout_rev`). `rules`: a sheet's rules or
    /// alternating colours changed (`doc_rev`, as other readers must open the tab again; so does
    /// a changed object, which the save finds itself).
    Ops {
        contents: &'a [NewContent],
        layout: bool,
        rules: bool,
    },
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
    let limit = crate::sheet::MAX_FILLED_CELLS;
    let rows = content::MAX_ROWS;
    let guard = WriteGuard::none(author);
    update_doc(
        db,
        ws,
        id,
        &guard,
        name,
        doc,
        expected_rev,
        limit,
        rows,
        false,
    )
    .await
}

/// [`update`] with the workspace's filled-cell and row limits for the sheet tabs.
///
/// Over a lowered `max_filled_cells`, a save that does not add filled cells (a rename, say)
/// still passes. A new sheet tab that copies stored content is held to both limits.
#[allow(clippy::too_many_arguments)]
pub async fn update_doc(
    db: &Db,
    ws: WorkspaceId,
    id: Uuid,
    guard: &WriteGuard,
    name: Option<&str>,
    doc: &WorkbookDoc,
    expected_rev: i64,
    max_filled_cells: u64,
    max_sheet_rows: u32,
    logged: bool,
) -> Result<UpdateOutcome> {
    let save = Save::Put {
        max_filled_cells,
        max_sheet_rows,
        logged,
    };
    let mut rewrote = false;
    save_doc_flagged(
        db,
        ws,
        id,
        guard,
        name,
        doc,
        expected_rev,
        save,
        &mut rewrote,
        &mut places::Job::default(),
        None,
    )
    .await
}

/// [`lease::applied`] outside a transaction: for a route that sees a stale `If-Match` before it
/// opens one.
pub async fn write_applied(db: &Db, workbook_id: Uuid, guard: &WriteGuard) -> Result<bool> {
    let mut conn = db.pool.acquire().await.map_err(row_err)?;
    lease::applied(&mut conn, workbook_id, guard).await
}

/// Save a cell-ops result: `doc` already names the new contents, which are stored in the same
/// transaction (coalescing and retention as for [`update`]). The flag is true when a rename in
/// `doc` rewrote formulas (so the caller's cached model and change list are stale).
#[allow(clippy::too_many_arguments)]
pub async fn update_contents(
    db: &Db,
    ws: WorkspaceId,
    id: Uuid,
    guard: &WriteGuard,
    doc: &WorkbookDoc,
    expected_rev: i64,
    contents: &[NewContent],
    layout: bool,
) -> Result<(UpdateOutcome, bool)> {
    let (out, rewrote, _) = update_contents_placed(
        db,
        ws,
        id,
        guard,
        doc,
        expected_rev,
        contents,
        layout,
        false,
        &[],
        "",
        None,
    )
    .await?;
    Ok((out, rewrote))
}

/// [`update_contents`] that also moves the comment threads through `ops` (default tab `tab`)
/// in the same transaction (S5 B6), and returns the `comment_attach` ops that end the inverse.
#[allow(clippy::too_many_arguments)]
pub async fn update_contents_placed(
    db: &Db,
    ws: WorkspaceId,
    id: Uuid,
    guard: &WriteGuard,
    doc: &WorkbookDoc,
    expected_rev: i64,
    contents: &[NewContent],
    layout: bool,
    rules: bool,
    ops: &[crate::dto::CellOp],
    tab: &str,
    together: Option<&log::Write>,
) -> Result<(UpdateOutcome, bool, Vec<crate::dto::CellOp>)> {
    let save = Save::Ops {
        contents,
        layout,
        rules,
    };
    let mut rewrote = false;
    let mut job = places::Job {
        ops,
        tab,
        attach: Vec::new(),
    };
    let out = save_doc_flagged(
        db,
        ws,
        id,
        guard,
        None,
        doc,
        expected_rev,
        save,
        &mut rewrote,
        &mut job,
        together,
    )
    .await?;
    Ok((out, rewrote, job.attach))
}

/// Why a co-edited write may not be stored, read under the workbook's row lock: the setting was
/// turned off since the request began, or [`MAX_EDITORS`] others are editing.
async fn together_refusal(
    tx: &mut sqlx::PgConnection,
    ws: WorkspaceId,
    id: Uuid,
    author: Uuid,
) -> Result<Option<UpdateOutcome>> {
    if settings::load_in(tx, ws).await?.coedit != CoeditSetting::On {
        return Ok(Some(UpdateOutcome::CoeditOff));
    }
    let others = log::other_editors(tx, id, author).await?;
    Ok((others >= i64::from(MAX_EDITORS)).then_some(UpdateOutcome::CoeditFull))
}

#[allow(clippy::too_many_arguments)]
async fn save_doc_flagged(
    db: &Db,
    ws: WorkspaceId,
    id: Uuid,
    guard: &WriteGuard,
    name: Option<&str>,
    doc: &WorkbookDoc,
    expected_rev: i64,
    save: Save<'_>,
    rewrote: &mut bool,
    job: &mut places::Job<'_>,
    together: Option<&log::Write>,
) -> Result<UpdateOutcome> {
    let author = guard.user;
    let logged = matches!(save, Save::Put { logged: true, .. });
    let mut doc = doc.clone();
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
    // S5 §4.5: the lease, right after the workbook lock (lock order: workbook, then lease).
    // Where people edit together there is no lease: the row stays as it is.
    let check = match together {
        Some(_) => {
            if let Some(refused) = together_refusal(&mut tx, ws, id, guard.user.0).await? {
                return Ok(refused);
            }
            LeaseCheck::Free
        }
        None => lease::check_write(&mut tx, id, guard).await?,
    };
    match check {
        LeaseCheck::Locked => {
            return Ok(UpdateOutcome::Locked(lease::state_in(&mut tx, id).await?))
        }
        LeaseCheck::Lost => return Ok(UpdateOutcome::Lost(lease::state_in(&mut tx, id).await?)),
        LeaseCheck::Free | LeaseCheck::Held => {}
    }
    if rev != expected_rev {
        let applied = lease::applied(&mut tx, id, guard).await?;
        return Ok(UpdateOutcome::VersionConflict {
            current_rev: rev,
            applied,
        });
    }
    let mut prev_doc = None; // S5 B6: for the places, after the version write
    let (doc_write, layout) = match save {
        Save::Put {
            max_filled_cells,
            max_sheet_rows,
            ..
        } => {
            let previous = load(&mut tx, ws, id).await?.map(|w| w.doc);
            settle_sheet_refs(&mut tx, id, &mut doc, previous.as_ref()).await?;
            if let Some(previous) = &previous {
                drop_copied_links(&mut tx, id, &mut doc, previous).await?;
                *rewrote = apply_renames(&mut tx, id, &mut doc, previous).await?;
            }
            let would = sheet_cells(&mut tx, id, &doc).await?;
            if would > max_filled_cells {
                // Over a lowered limit, only a save that adds filled cells is refused.
                let had = match &previous {
                    Some(p) => sheet_cells(&mut tx, id, p).await?,
                    None => 0,
                };
                if would > had {
                    return Ok(UpdateOutcome::SheetTooLarge {
                        limit: max_filled_cells,
                        would,
                    });
                }
            }
            if let Some(previous) = &previous {
                if let Some(out) =
                    objects_breach(&mut tx, id, &doc, previous, max_sheet_rows).await?
                {
                    return Ok(out);
                }
            }
            // A sheet tab that keeps its stored content may stay past a lowered row limit; a
            // new one copying stored content (a duplicated tab) may not.
            for (i, tab) in doc.tabs.iter().enumerate() {
                let kept = previous.as_ref().is_some_and(|p| {
                    p.tabs
                        .iter()
                        .any(|o| o.key == tab.key && o.kind == TabKind::Sheet)
                });
                if tab.kind != TabKind::Sheet || kept {
                    continue;
                }
                if let Some(e) = tab_rows_breach(&mut tx, id, i, tab, max_sheet_rows).await? {
                    return Ok(UpdateOutcome::Invalid(e));
                }
            }
            prev_doc.clone_from(&previous);
            (
                true,
                previous.as_ref().is_none_or(|p| moves_layout(p, &doc)),
            )
        }
        Save::Ops {
            contents,
            layout,
            rules,
        } => {
            for c in contents {
                put_content(&mut tx, id, c).await?;
            }
            // A renamed table reaches formulas on every sheet, not only the ones this batch
            // touched; the stored contents (just written) are rewritten in this transaction.
            let previous = load(&mut tx, ws, id).await?.map(|w| w.doc);
            if let Some(previous) = &previous {
                *rewrote = apply_renames(&mut tx, id, &mut doc, previous).await?;
            }
            // An `object_update` that renames a table moves it like the same PUT would.
            let renamed = previous.as_ref().is_some_and(|p| moves_layout(p, &doc));
            let layout = layout || renamed;
            // Either number makes the others open the tab again. A moved object has the layout's.
            let reopen = rules
                || previous.as_ref().is_some_and(|p| {
                    changes_table_rules(p, &doc) || (!layout && changes_objects(p, &doc))
                });
            prev_doc = previous;
            (reopen, layout)
        }
    };
    let doc_json = doc_to_json(&doc)?;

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
                && (together.is_some() || *author_id == author.0)
                && label.is_none()
                && now.signed_duration_since(*created_at).num_seconds() < AUTOSAVE_WINDOW_SECS
        });

    if coalesce {
        // The row's document is replaced in place: a request that read it a moment ago may
        // still load its contents, so the ones only it used are kept a little (S5 B3).
        sqlx::query(
            "UPDATE sheets.tab_contents c \
                SET pinned_until = GREATEST(c.pinned_until, now() + $4::interval) \
              WHERE c.workbook_id = $1 \
                AND (c.pinned_until IS NULL OR c.pinned_until < now() + $4::interval) \
                AND EXISTS (SELECT 1 FROM sheets.workbook_versions v, \
                                   jsonb_array_elements(v.doc -> 'tabs') t \
                             WHERE v.workbook_id = $1 AND v.version = $3 \
                               AND t ->> 'content' = 'sha256:' || encode(c.hash, 'hex')) \
                AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements($2::jsonb -> 'tabs') n \
                                 WHERE n ->> 'content' = 'sha256:' || encode(c.hash, 'hex'))",
        )
        .bind(id)
        .bind(&doc_json)
        .bind(current)
        .bind(REPLACED_PIN)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
        // `$4`: who else wrote in this version; null where one person edits at a time.
        sqlx::query(
            "UPDATE sheets.workbook_versions \
                SET doc = $2, \
                    authors = CASE \
                        WHEN $4::uuid IS NULL OR $4 = ANY(COALESCE(authors, ARRAY[author])) \
                        THEN authors ELSE COALESCE(authors, ARRAY[author]) || $4 END \
              WHERE workbook_id = $1 AND version = $3",
        )
        .bind(id)
        .bind(&doc_json)
        .bind(current)
        .bind(together.map(|_| author.0))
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
    // Both branches can orphan contents: the coalesced row's old doc, or pruned versions.
    prune_contents(&mut tx, id).await?;
    places::on_save(&mut tx, id, prev_doc.as_ref(), &doc, job).await?;
    lease::accept(&mut tx, id, guard, check, doc_write, layout).await?;

    // Read the state back inside the same transaction: what we return is what we committed.
    let wb = load(&mut tx, ws, id)
        .await?
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("workbook {id} vanished mid-update")))?;
    if let Some(write) = together {
        let mut write = write.clone();
        write.inverse.extend(job.attach.iter().cloned());
        log::append(&mut tx, id, wb.rev, author.0, wb.version, &write).await?;
    } else if logged {
        // Where people edit together every rev has its row: a hole reads as a lost write.
        let bare = log::Write {
            client: Uuid::nil(),
            write_id: Uuid::new_v4(),
            steps: Vec::new(),
            inverse: Vec::new(),
            undoes: Vec::new(),
            rows: 0,
            cols: 0,
        };
        log::append(&mut tx, id, wb.rev, author.0, wb.version, &bare).await?;
    }
    tx.commit().await.map_err(row_err)?;
    Ok(UpdateOutcome::Updated(wb))
}

/// Copy the current document of `source_id` into a new workbook owned by `caller`, unless it is
/// over one of the workspace's `caps`.
pub async fn duplicate(
    db: &Db,
    ws: WorkspaceId,
    caller: UserId,
    source_id: Uuid,
    name: &str,
    folder_id: Option<Uuid>,
    caps: &DocCaps,
) -> Result<DuplicateOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    // A save holds this row FOR UPDATE while it replaces and prunes contents: the share lock
    // keeps the document read here and the contents copied below one state until we commit.
    let locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sheets.workbooks WHERE id = $1 AND workspace_id = $2 FOR SHARE",
    )
    .bind(source_id)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    if locked.is_none() {
        return Ok(DuplicateOutcome::NotFound);
    }
    let Some(source) = load(&mut tx, ws, source_id).await? else {
        return Ok(DuplicateOutcome::NotFound);
    };
    if source.deleted_at.is_some() {
        // A trashed workbook is read-only: it cannot be copied either.
        return Ok(DuplicateOutcome::NotFound);
    }
    if let Some(breach) = check_caps(&mut tx, source.id, &source.doc, None, caps).await? {
        return Ok(DuplicateOutcome::Refused(breach));
    }
    let id = insert_from(
        &mut tx,
        ws,
        caller,
        name,
        folder_id,
        &source.doc,
        Some(source.id),
    )
    .await?;
    tx.commit().await.map_err(row_err)?;
    Ok(DuplicateOutcome::Created(created(db, ws, id).await?))
}

type VersionRow = (i64, Uuid, Option<Vec<Uuid>>, DateTime<Utc>, Option<String>);

/// All versions of a workbook, newest first. One query for the versions and one for everyone
/// named in the page, however many versions there are.
pub async fn list_versions(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
) -> Result<Vec<VersionSummary>> {
    let mut conn = db.pool.acquire().await.map_err(row_err)?;
    let rows: Vec<VersionRow> = sqlx::query_as(
        "SELECT v.version, v.author, v.authors, v.created_at, v.label \
           FROM sheets.workbook_versions v \
           JOIN sheets.workbooks w ON w.id = v.workbook_id \
          WHERE w.id = $1 AND w.workspace_id = $2 \
          ORDER BY v.version DESC",
    )
    .bind(workbook_id)
    .bind(ws.0)
    .fetch_all(&mut *conn)
    .await
    .map_err(row_err)?;
    let mut ids: Vec<Uuid> = Vec::new();
    for (_, author, authors, _, _) in &rows {
        if !ids.contains(author) {
            ids.push(*author);
        }
        if let Some(more) = authors {
            for id in more {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
        }
    }
    let names = if ids.is_empty() {
        HashMap::new()
    } else {
        names_of(&mut conn, ws.0, ids, false)
            .await
            .map_err(row_err)?
    };
    let named = |id: Uuid| VersionAuthor {
        id,
        display_name: names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| DELETED_USER.into()),
    };
    Ok(rows
        .into_iter()
        .map(|(version, author, authors, created_at, label)| {
            let mut who = vec![author];
            if let Some(more) = authors {
                for id in more {
                    if !who.contains(&id) {
                        who.push(id);
                    }
                }
            }
            VersionSummary {
                version,
                author,
                authors: who.into_iter().map(named).collect(),
                created_at,
                label,
            }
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

/// Restore `from_version`'s document as a new version labelled "Restored from v{v}" (spec §3 S1-2),
/// unless it is over one of the workspace's `caps`.
/// S5: guarded by the edit lease; `expected_rev` is the optional `If-Match`. `checked_rev` is
/// the rev the caller checked the version against (G2: SQL authoring); a save since is a conflict.
#[allow(clippy::too_many_arguments)]
pub async fn restore_version(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
    guard: &WriteGuard,
    expected_rev: Option<i64>,
    from_version: i64,
    caps: &DocCaps,
    checked_rev: i64,
) -> Result<RestoreOutcome> {
    restore_version_in(
        db,
        ws,
        workbook_id,
        guard,
        expected_rev,
        from_version,
        caps,
        checked_rev,
        false,
    )
    .await
}

/// [`restore_version`] that also writes the `Reset` step of the op log when the workspace edits
/// together (`can_coedit`), so a late write on an older rev is refused as too old. The setting is
/// read under the workbook row lock, so turning co-editing off cannot let a restore slide past a
/// one-editor lock taken in between.
#[allow(clippy::too_many_arguments)]
pub async fn restore_version_logged(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
    guard: &WriteGuard,
    expected_rev: Option<i64>,
    from_version: i64,
    caps: &DocCaps,
    checked_rev: i64,
    can_coedit: bool,
) -> Result<RestoreOutcome> {
    restore_version_in(
        db,
        ws,
        workbook_id,
        guard,
        expected_rev,
        from_version,
        caps,
        checked_rev,
        can_coedit,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn restore_version_in(
    db: &Db,
    ws: WorkspaceId,
    workbook_id: Uuid,
    guard: &WriteGuard,
    expected_rev: Option<i64>,
    from_version: i64,
    caps: &DocCaps,
    checked_rev: i64,
    can_coedit: bool,
) -> Result<RestoreOutcome> {
    let author = guard.user;
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let locked: Option<(i64, i64, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT version, rev, deleted_at FROM sheets.workbooks \
          WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(workbook_id)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some((current, rev, deleted_at)) = locked else {
        return Ok(RestoreOutcome::WorkbookNotFound);
    };
    if deleted_at.is_some() {
        // A trashed workbook is read-only.
        return Ok(RestoreOutcome::WorkbookNotFound);
    }
    let reset = if can_coedit {
        let stored: Option<Option<Value>> = sqlx::query_scalar(
            "SELECT settings -> 'sheets' FROM workspaces WHERE id = $1 FOR SHARE",
        )
        .bind(ws.0)
        .fetch_optional(&mut *tx)
        .await
        .map_err(row_err)?;
        let settings = settings::SheetsSettings::from_stored(stored.flatten().as_ref());
        crate::coedit::mode(&settings, true, 2) == crate::collab::dto::EditMode::Coedit
    } else {
        false
    };
    // Where people edit together there is no lease: a left-over one-editor lock is not asked for.
    let check = if reset {
        LeaseCheck::Free
    } else {
        lease::check_write(&mut tx, workbook_id, guard).await?
    };
    match check {
        LeaseCheck::Locked => {
            return Ok(RestoreOutcome::Locked(
                lease::state_in(&mut tx, workbook_id).await?,
            ))
        }
        LeaseCheck::Lost => {
            return Ok(RestoreOutcome::Lost(
                lease::state_in(&mut tx, workbook_id).await?,
            ))
        }
        LeaseCheck::Free | LeaseCheck::Held => {}
    }
    // A stale `If-Match`, or a save since the caller checked the version (G2: SQL authoring).
    if expected_rev.is_some_and(|e| e != rev) || rev != checked_rev {
        let applied = lease::applied(&mut tx, workbook_id, guard).await?;
        return Ok(RestoreOutcome::VersionConflict {
            current_rev: rev,
            applied,
        });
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
    let restored = doc_from_json(doc.clone())?;
    let previous = load(&mut tx, ws, workbook_id).await?.map(|w| w.doc);
    if let Some(breach) =
        check_caps(&mut tx, workbook_id, &restored, previous.as_ref(), caps).await?
    {
        return Ok(RestoreOutcome::Refused(breach));
    }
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
    places::on_restore(&mut tx, workbook_id, from_version, &restored, next).await?;
    prune_versions(&mut tx, workbook_id, next).await?;
    prune_contents(&mut tx, workbook_id).await?;
    lease::accept(&mut tx, workbook_id, guard, check, true, true).await?;
    if reset {
        let steps = serde_json::json!([{ "step": "reset" }]);
        let write_id = guard.write_id.unwrap_or_else(Uuid::new_v4);
        sqlx::query(
            "INSERT INTO sheets.workbook_ops (workbook_id, seq, author, client, write_id, steps) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(workbook_id)
        .bind(rev + 1)
        .bind(author.0)
        .bind(Uuid::nil())
        .bind(write_id)
        .bind(&steps)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    }
    let wb = load(&mut tx, ws, workbook_id).await?.ok_or_else(|| {
        Error::Internal(anyhow::anyhow!(
            "workbook {workbook_id} vanished mid-restore"
        ))
    })?;
    tx.commit().await.map_err(row_err)?;
    Ok(RestoreOutcome::Restored(wb))
}

/// Move a workbook to or out of the trash. `false` when it does not exist in `ws`.
/// Moving to the trash ends the edit lease in the same transaction (S5 §4.5).
pub async fn set_trashed(db: &Db, ws: WorkspaceId, id: Uuid, trashed: bool) -> Result<bool> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let res = sqlx::query(
        "UPDATE sheets.workbooks \
            SET deleted_at = CASE WHEN $3 THEN COALESCE(deleted_at, now()) ELSE NULL END, \
                updated_at = now() \
          WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(ws.0)
    .bind(trashed)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    if trashed && res.rows_affected() > 0 {
        lease::end(&mut tx, id).await?;
        // Streams of this workbook say `trashed` and end (S5 §9.3).
        crate::collab::hub::notify(&mut tx, id, crate::collab::hub::LiveKind::Trashed).await?;
    }
    tx.commit().await.map_err(row_err)?;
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
    sqlx::query("DELETE FROM analytics.bookmarks WHERE entity_type = 'sheet' AND entity_id = $1")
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

// ── S4 refresh policy (spec §4, §7.6) ───────────────────────────────────────

/// One `sheets.refresh_policies` row as stored: JSON columns still raw.
pub struct PolicyRecord {
    pub mode: String,
    pub schedule: Option<Value>,
    pub enabled: bool,
    pub point: Option<Value>,
    pub point_at: Option<DateTime<Utc>>,
    pub status: Option<Value>,
}

type PolicyRowTuple = (
    String,
    Option<Value>,
    bool,
    Option<Value>,
    Option<DateTime<Utc>>,
    Option<Value>,
);

fn policy_record(row: Option<PolicyRowTuple>) -> Option<PolicyRecord> {
    row.map(
        |(mode, schedule, enabled, point, point_at, status)| PolicyRecord {
            mode,
            schedule,
            enabled,
            point,
            point_at,
            status,
        },
    )
}

const POLICY_SELECT: &str = "SELECT mode, schedule, enabled, point, point_at, status \
                               FROM sheets.refresh_policies WHERE workbook_id = $1";
const POLICY_SELECT_LOCKED: &str = "SELECT mode, schedule, enabled, point, point_at, status \
                               FROM sheets.refresh_policies WHERE workbook_id = $1 FOR UPDATE";
const POLICY_SELECT_LOCKED_SKIP: &str = "SELECT mode, schedule, enabled, point, point_at, status \
                               FROM sheets.refresh_policies WHERE workbook_id = $1 \
                               FOR UPDATE SKIP LOCKED";

/// One scheduled workbook of a workspace, for the admin list.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ScheduledRecord {
    pub workbook_id: Uuid,
    pub workbook_name: String,
    pub owner_id: Uuid,
    /// `None` when the owner's user row is gone.
    pub owner_name: Option<String>,
    pub schedule: Value,
    pub enabled: bool,
    pub status: Option<Value>,
}

/// Every live (not trashed) workbook of `workspace` whose mode is `scheduled`, paused ones
/// included, by name. Only this workspace's workbooks: the filter is on the workbook row.
pub async fn scheduled_in_workspace(db: &Db, workspace: Uuid) -> Result<Vec<ScheduledRecord>> {
    sqlx::query_as(
        "SELECT w.id AS workbook_id, w.name AS workbook_name, w.created_by AS owner_id, \
                COALESCE(NULLIF(u.name, ''), u.email::text) AS owner_name, \
                p.schedule, p.enabled, p.status \
           FROM sheets.refresh_policies p \
           JOIN sheets.workbooks w ON w.id = p.workbook_id \
           LEFT JOIN users u ON u.id = w.created_by \
          WHERE w.workspace_id = $1 AND w.deleted_at IS NULL AND p.mode = 'scheduled' \
          ORDER BY lower(w.name), w.id",
    )
    .bind(workspace)
    .fetch_all(&db.pool)
    .await
    .map_err(row_err)
}

/// A workbook's policy row; `None` = `on_open` (never configured, or switched back).
pub async fn policy_get<'e, E>(db: E, workbook: Uuid) -> Result<Option<PolicyRecord>>
where
    E: sqlx::PgExecutor<'e>,
{
    let row: Option<PolicyRowTuple> = sqlx::query_as(POLICY_SELECT)
        .bind(workbook)
        .fetch_optional(db)
        .await
        .map_err(row_err)?;
    Ok(policy_record(row))
}

/// [`policy_get`] with `FOR UPDATE`: the row stays locked to the end of the transaction, so a
/// change made on what was read cannot overwrite another change made since.
pub async fn policy_get_locked(
    conn: &mut sqlx::PgConnection,
    workbook: Uuid,
) -> Result<Option<PolicyRecord>> {
    let row: Option<PolicyRowTuple> = sqlx::query_as(POLICY_SELECT_LOCKED)
        .bind(workbook)
        .fetch_optional(conn)
        .await
        .map_err(row_err)?;
    Ok(policy_record(row))
}

/// [`policy_get_locked`] with `SKIP LOCKED`: `None` when another transaction (a save) holds
/// the row, so the repair loop skips it instead of overwriting a change in flight.
pub async fn policy_get_locked_skip(
    conn: &mut sqlx::PgConnection,
    workbook: Uuid,
) -> Result<Option<PolicyRecord>> {
    let row: Option<PolicyRowTuple> = sqlx::query_as(POLICY_SELECT_LOCKED_SKIP)
        .bind(workbook)
        .fetch_optional(conn)
        .await
        .map_err(row_err)?;
    Ok(policy_record(row))
}

/// Create or change the policy's mode, schedule and pause flag. The point and last status stay:
/// a later run moves them.
pub async fn policy_put(
    conn: &mut sqlx::PgConnection,
    workbook: Uuid,
    mode: &str,
    schedule: Option<&Value>,
    enabled: bool,
    by: Uuid,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO sheets.refresh_policies (workbook_id, mode, schedule, enabled, updated_by) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (workbook_id) DO UPDATE SET mode = $2, schedule = $3, enabled = $4, \
             updated_by = $5, updated_at = now()",
    )
    .bind(workbook)
    .bind(mode)
    .bind(schedule)
    .bind(enabled)
    .bind(by)
    .execute(conn)
    .await
    .map_err(row_err)?;
    Ok(())
}

/// `on_open` again: the policy, its point and last status go.
pub async fn policy_delete(conn: &mut sqlx::PgConnection, workbook: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM sheets.refresh_policies WHERE workbook_id = $1")
        .bind(workbook)
        .execute(conn)
        .await
        .map_err(row_err)?;
    Ok(())
}

/// Store a run's result: the new point (`Some`) with its time, or only the status (a failed
/// run keeps the old point). Returns whether a policy row existed.
pub async fn policy_record_run(
    conn: &mut sqlx::PgConnection,
    workbook: Uuid,
    point: Option<(&Value, DateTime<Utc>)>,
    status: &Value,
) -> Result<bool> {
    let done = match point {
        Some((point, at)) => {
            sqlx::query(
                "UPDATE sheets.refresh_policies SET point = $2, point_at = $3, status = $4 \
                  WHERE workbook_id = $1",
            )
            .bind(workbook)
            .bind(point)
            .bind(at)
            .bind(status)
            .execute(conn)
            .await
        }
        None => {
            sqlx::query("UPDATE sheets.refresh_policies SET status = $2 WHERE workbook_id = $1")
                .bind(workbook)
                .bind(status)
                .execute(conn)
                .await
        }
    }
    .map_err(row_err)?;
    Ok(done.rows_affected() > 0)
}

// ── Co-editing T8: sheet ops on the document ────────────────────────────────

/// How long `tab_delete` keeps a deleted sheet's content for `tab_restore`.
const DELETED_PIN: &str = "24 hours";

/// Deleted-tab records kept in `sheets.workbook_ops` for `tab_restore`.
pub async fn load_deleted_tabs(
    db: &Db,
    workbook_id: Uuid,
    seqs: &[i64],
) -> Result<std::collections::BTreeMap<i64, Vec<crate::sheet::tab_ops::DeletedTabRecord>>> {
    let mut out = std::collections::BTreeMap::new();
    if seqs.is_empty() {
        return Ok(out);
    }
    let rows: Vec<(i64, Value)> = sqlx::query_as(
        "SELECT seq, steps FROM sheets.workbook_ops \
          WHERE workbook_id = $1 AND seq = ANY($2) \
            AND created_at > now() - interval '24 hours'",
    )
    .bind(workbook_id)
    .bind(seqs)
    .fetch_all(&db.pool)
    .await
    .map_err(row_err)?;
    for (seq, steps) in rows {
        let list: Vec<crate::sheet::tab_ops::DeletedTabRecord> = steps
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|step| {
                if step.get("step").and_then(Value::as_str) != Some("tab") {
                    return None;
                }
                serde_json::from_value(step.get("deleted")?.clone()).ok()
            })
            .collect();
        if !list.is_empty() {
            out.insert(seq, list);
        }
    }
    Ok(out)
}

/// Which of `refs` name content stored for this workbook.
pub async fn stored_content_refs(
    db: &Db,
    workbook_id: Uuid,
    refs: &[String],
) -> Result<BTreeSet<String>> {
    let hashes: Vec<[u8; 32]> = refs.iter().filter_map(|r| content::parse_ref(r)).collect();
    if hashes.is_empty() {
        return Ok(BTreeSet::new());
    }
    let keys: Vec<Vec<u8>> = hashes.iter().map(|h| h.to_vec()).collect();
    let found: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT hash FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = ANY($2)",
    )
    .bind(workbook_id)
    .bind(&keys)
    .fetch_all(&db.pool)
    .await
    .map_err(row_err)?;
    let mut out = BTreeSet::new();
    for h in found {
        if let Ok(h) = <[u8; 32]>::try_from(h.as_slice()) {
            out.insert(content::content_ref(&h));
        }
    }
    Ok(out)
}

/// Save a document changed by sheet ops (T8): the same checks and coalescing as a PUT, a
/// deleted sheet's content pinned for a day, and its record in `sheets.workbook_ops` so
/// `tab_restore` can put it back.
#[allow(clippy::too_many_arguments)]
pub async fn save_tab_ops(
    db: &Db,
    ws: WorkspaceId,
    id: Uuid,
    guard: &WriteGuard,
    doc: &WorkbookDoc,
    expected_rev: i64,
    max_filled_cells: u64,
    max_sheet_rows: u32,
    deleted: &[crate::sheet::tab_ops::DeletedTabRecord],
    client: Option<Uuid>,
    together: Option<&log::Write>,
) -> Result<UpdateOutcome> {
    let author = guard.user;
    let mut doc = doc.clone();
    let mut tx = db.pool.begin().await.map_err(row_err)?;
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
        return Ok(UpdateOutcome::NotFound);
    }
    let check = match together {
        Some(_) => {
            if let Some(refused) = together_refusal(&mut tx, ws, id, guard.user.0).await? {
                return Ok(refused);
            }
            LeaseCheck::Free
        }
        None => lease::check_write(&mut tx, id, guard).await?,
    };
    match check {
        LeaseCheck::Locked => {
            return Ok(UpdateOutcome::Locked(lease::state_in(&mut tx, id).await?))
        }
        LeaseCheck::Lost => return Ok(UpdateOutcome::Lost(lease::state_in(&mut tx, id).await?)),
        LeaseCheck::Free | LeaseCheck::Held => {}
    }
    if rev != expected_rev {
        let applied = lease::applied(&mut tx, id, guard).await?;
        return Ok(UpdateOutcome::VersionConflict {
            current_rev: rev,
            applied,
        });
    }
    let previous = load(&mut tx, ws, id).await?.map(|w| w.doc);
    settle_sheet_refs(&mut tx, id, &mut doc, previous.as_ref()).await?;
    if let Some(previous) = &previous {
        drop_copied_links(&mut tx, id, &mut doc, previous).await?;
        let _rewrote = apply_renames(&mut tx, id, &mut doc, previous).await?;
    }
    let would = sheet_cells(&mut tx, id, &doc).await?;
    if would > max_filled_cells {
        let had = match &previous {
            Some(p) => sheet_cells(&mut tx, id, p).await?,
            None => 0,
        };
        if would > had {
            return Ok(UpdateOutcome::SheetTooLarge {
                limit: max_filled_cells,
                would,
            });
        }
    }
    if let Some(previous) = &previous {
        if let Some(out) = objects_breach(&mut tx, id, &doc, previous, max_sheet_rows).await? {
            return Ok(out);
        }
    }
    for (i, tab) in doc.tabs.iter().enumerate() {
        let kept = previous.as_ref().is_some_and(|p| {
            p.tabs
                .iter()
                .any(|o| o.key == tab.key && o.kind == TabKind::Sheet)
        });
        if tab.kind != TabKind::Sheet || kept {
            continue;
        }
        if let Some(e) = tab_rows_breach(&mut tx, id, i, tab, max_sheet_rows).await? {
            return Ok(UpdateOutcome::Invalid(e));
        }
    }
    let layout = previous.as_ref().is_none_or(|p| moves_layout(p, &doc));
    let doc_json = doc_to_json(&doc)?;
    let new_rev = rev + 1;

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
            "UPDATE sheets.tab_contents c \
                SET pinned_until = GREATEST(c.pinned_until, now() + $4::interval) \
              WHERE c.workbook_id = $1 \
                AND (c.pinned_until IS NULL OR c.pinned_until < now() + $4::interval) \
                AND EXISTS (SELECT 1 FROM sheets.workbook_versions v, \
                                   jsonb_array_elements(v.doc -> 'tabs') t \
                             WHERE v.workbook_id = $1 AND v.version = $3 \
                               AND t ->> 'content' = 'sha256:' || encode(c.hash, 'hex')) \
                AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements($2::jsonb -> 'tabs') n \
                                 WHERE n ->> 'content' = 'sha256:' || encode(c.hash, 'hex'))",
        )
        .bind(id)
        .bind(&doc_json)
        .bind(current)
        .bind(REPLACED_PIN)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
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
            "UPDATE sheets.workbooks SET updated_at = now(), rev = rev + 1 \
              WHERE id = $1 AND workspace_id = $2",
        )
        .bind(id)
        .bind(ws.0)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    } else {
        let next = current + 1;
        sqlx::query(
            "UPDATE sheets.workbooks \
                SET version = $2, updated_at = now(), rev = rev + 1 \
              WHERE id = $1 AND workspace_id = $3",
        )
        .bind(id)
        .bind(next)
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
    // Pin the content of every sheet tab that went, so a restore works after the old versions
    // are gone.
    let new_keys: BTreeSet<&str> = doc.tabs.iter().map(|t| t.key.as_str()).collect();
    let mut removed: Vec<Vec<u8>> = Vec::new();
    if let Some(prev) = &previous {
        for tab in &prev.tabs {
            if tab.kind == TabKind::Sheet && !new_keys.contains(tab.key.as_str()) {
                if let Some(h) = tab.content.as_deref().and_then(content::parse_ref) {
                    removed.push(h.to_vec());
                }
            }
        }
    }
    if !removed.is_empty() {
        sqlx::query(
            "UPDATE sheets.tab_contents \
                SET pinned_until = GREATEST(pinned_until, now() + $2::interval) \
              WHERE workbook_id = $1 AND hash = ANY($3)",
        )
        .bind(id)
        .bind(DELETED_PIN)
        .bind(&removed)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    }
    // A co-edited write has one row, whose steps already hold what was deleted.
    if together.is_none() && !deleted.is_empty() {
        let steps = Value::Array(
            deleted
                .iter()
                .map(|record| serde_json::json!({ "step": "tab", "deleted": record }))
                .collect(),
        );
        let write_id = guard.write_id.unwrap_or_else(Uuid::new_v4);
        sqlx::query(
            "INSERT INTO sheets.workbook_ops \
             (workbook_id, seq, author, client, write_id, steps) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(new_rev)
        .bind(author.0)
        .bind(client.unwrap_or_else(Uuid::nil))
        .bind(write_id)
        .bind(&steps)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    }
    prune_contents(&mut tx, id).await?;
    places::on_save(
        &mut tx,
        id,
        previous.as_ref(),
        &doc,
        &mut places::Job::default(),
    )
    .await?;
    lease::accept(&mut tx, id, guard, check, true, layout).await?;
    let wb = load(&mut tx, ws, id)
        .await?
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("workbook {id} vanished mid-update")))?;
    if let Some(write) = together {
        let mut write = write.clone();
        for op in &mut write.inverse {
            if let crate::dto::CellOp::TabRestore { seq, .. } = op {
                if *seq == 0 {
                    *seq = wb.rev;
                }
            }
        }
        log::append(&mut tx, id, wb.rev, author.0, wb.version, &write).await?;
    }
    tx.commit().await.map_err(row_err)?;
    Ok(UpdateOutcome::Updated(wb))
}
