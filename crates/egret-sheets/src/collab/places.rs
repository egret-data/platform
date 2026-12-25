//! S5 B6: comments follow their cells (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §7.1, §7.5). The pure shift is here; the store calls the DB part in the write's transaction.

use std::collections::{BTreeMap, HashMap};

use egret_core::{Error, Result};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::collab::dto::PlaceDetached;
use crate::collab::hub::{self, LiveKind};
use crate::dto::{CellOp, CellRange, CommentAttachItem, SheetObject, TabKind, WorkbookDoc};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::{merges, ops};

/// Where a thread sits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub thread: Uuid,
    pub tab: String,
    pub r: Option<u32>,
    pub c: Option<u32>,
    pub detached: Option<PlaceDetached>,
}

/// Shift `places` through `ops` in order, as `sheet::ops::apply` moves the cells (§7.1).
/// Detached threads and table-row threads (`r` null) never move; a thread whose line is
/// deleted or pushed past the sheet, or whose cell a move overwrites, detaches at its last
/// place. A thread on a merge's hidden cell goes to the merge's top-left cell.
pub fn shift_places(
    places: &[Place],
    ops: &[CellOp],
    default_tab: &str,
    dims: (u32, u32),
) -> Vec<Place> {
    let mut out = places.to_vec();
    for op in ops {
        let tab = ops::op_tab(op, default_tab);
        for p in out.iter_mut() {
            shift_one(p, op, tab, dims);
        }
    }
    out
}

fn shift_one(p: &mut Place, op: &CellOp, tab: &str, dims: (u32, u32)) {
    if let CellOp::CommentAttach { items, .. } = op {
        if let Some(it) = items.iter().find(|i| i.thread == p.thread) {
            // A table-row thread has no cell; a row thread stays a row thread.
            if p.r.is_some() && p.c.is_some() == it.c.is_some() {
                p.tab = tab.to_string();
                p.r = Some(it.r);
                p.c = it.c;
                p.detached = None;
            }
        }
        return;
    }
    let Some(r) = p.r else { return };
    if p.detached.is_some() {
        return;
    }
    match op {
        CellOp::InsertRows { at, count, .. } if p.tab == tab && r >= *at => {
            match r.checked_add(*count).filter(|n| *n < dims.0) {
                Some(n) => p.r = Some(n),
                None => p.detached = Some(PlaceDetached::LineDeleted),
            }
        }
        CellOp::InsertCols { at, count, .. } if p.tab == tab => {
            if let Some(c) = p.c.filter(|c| c >= at) {
                match c.checked_add(*count).filter(|n| *n < dims.1) {
                    Some(n) => p.c = Some(n),
                    None => p.detached = Some(PlaceDetached::LineDeleted),
                }
            }
        }
        CellOp::DeleteRows { at, count, .. } if p.tab == tab => {
            p.r = Some(delete_line(r, *at, *count, &mut p.detached));
        }
        CellOp::DeleteCols { at, count, .. } if p.tab == tab => {
            if let Some(c) = p.c {
                p.c = Some(delete_line(c, *at, *count, &mut p.detached));
            }
        }
        CellOp::Move { src, dst, .. } => {
            let Some(c) = p.c else { return };
            let s = &src.range;
            let (dr, dc) = (
                i64::from(dst.r) - i64::from(s.r0),
                i64::from(dst.c) - i64::from(s.c0),
            );
            if src.tab == tab && dr == 0 && dc == 0 {
                return;
            }
            let to = CellRange {
                r0: dst.r,
                c0: dst.c,
                r1: dst.r.saturating_add(s.r1 - s.r0),
                c1: dst.c.saturating_add(s.c1 - s.c0),
            };
            if p.tab == src.tab && inside(s, r, c) {
                p.tab = tab.to_string();
                p.r = Some((i64::from(r) + dr) as u32);
                p.c = Some((i64::from(c) + dc) as u32);
            } else if p.tab == tab && inside(&to, r, c) {
                p.detached = Some(PlaceDetached::Overwritten);
            }
        }
        CellOp::Merge { range, mode, .. } if p.tab == tab => {
            let Some(c) = p.c else { return };
            if let Some(a) = merges::areas(range, *mode)
                .into_iter()
                .find(|a| inside(a, r, c))
            {
                p.r = Some(a.r0);
                p.c = Some(a.c0);
            }
        }
        _ => {}
    }
}

fn delete_line(n: u32, at: u32, count: u32, detached: &mut Option<PlaceDetached>) -> u32 {
    if n < at {
        n
    } else if n - at < count {
        *detached = Some(PlaceDetached::LineDeleted);
        n
    } else {
        n - count
    }
}

fn inside(a: &CellRange, r: u32, c: u32) -> bool {
    (a.r0..=a.r1).contains(&r) && (a.c0..=a.c1).contains(&c)
}

/// The `comment_attach` ops that put every thread that was attached in `before` and is
/// elsewhere in `after` back where it was: one op per tab it was on, at most
/// [`MAX_ATTACH`] items each. Appended to an undo after the structural inverse.
pub fn attach_ops(before: &[Place], after: &[Place]) -> Vec<CellOp> {
    let now: HashMap<Uuid, &Place> = after.iter().map(|p| (p.thread, p)).collect();
    let mut by_tab: BTreeMap<&str, Vec<CommentAttachItem>> = BTreeMap::new();
    for b in before {
        let Some(r) = b.r else { continue };
        if b.detached.is_some() || now.get(&b.thread).is_none_or(|a| *a == b) {
            continue;
        }
        by_tab.entry(&b.tab).or_default().push(CommentAttachItem {
            thread: b.thread,
            r,
            c: b.c,
        });
    }
    let mut out = Vec::new();
    for (tab, items) in by_tab {
        for chunk in items.chunks(MAX_ATTACH) {
            out.push(CellOp::CommentAttach {
                tab: Some(tab.to_string()),
                items: chunk.to_vec(),
            });
        }
    }
    out
}

/// Items per `comment_attach` op.
pub const MAX_ATTACH: usize = 1000;

/// Shape checks of a client's `comment_attach`; whose threads they are is the store's check.
pub(crate) fn check_attach(items: &[CommentAttachItem]) -> std::result::Result<(), String> {
    if items.len() > MAX_ATTACH {
        return Err(format!("comment_attach takes at most {MAX_ATTACH} items."));
    }
    if items
        .iter()
        .any(|i| i.r >= MAX_ROWS || i.c.is_some_and(|c| c >= MAX_COLS))
    {
        return Err("comment_attach puts a thread outside the sheet.".into());
    }
    Ok(())
}

// ── In the write's transaction (store.rs) ───────────────────────────────────────────────────

/// What a save asks of the places: the ops it applied (none for a PUT) on default tab `tab`,
/// and back the `comment_attach` ops that end its inverse.
#[derive(Debug, Default)]
pub struct Job<'a> {
    pub ops: &'a [CellOp],
    pub tab: &'a str,
    pub attach: Vec<CellOp>,
}

/// Whether `op` can move a thread.
fn moves_places(op: &CellOp) -> bool {
    matches!(
        op,
        CellOp::InsertRows { .. }
            | CellOp::DeleteRows { .. }
            | CellOp::InsertCols { .. }
            | CellOp::DeleteCols { .. }
            | CellOp::Move { .. }
            | CellOp::Merge { .. }
            | CellOp::CommentAttach { .. }
    )
}

/// The places threads hang on in `doc`: sheet tabs (key → content ref) and connected tables
/// (id → hash of the source), the data-tab key before G2 and the object id after.
#[derive(Debug, Default, PartialEq, Eq)]
struct Homes {
    sheets: BTreeMap<String, Option<String>>,
    tables: BTreeMap<String, String>,
}

/// The ref a connected table's source is known by in `detached_ref` and in a row thread's key.
pub fn source_ref(source: &impl serde::Serialize) -> String {
    let json = serde_json::to_vec(source).unwrap_or_default();
    format!("src:{}", hex::encode(Sha256::digest(&json)))
}

fn homes(doc: &WorkbookDoc) -> Homes {
    let mut h = Homes::default();
    for t in &doc.tabs {
        match t.kind {
            TabKind::Sheet => {
                h.sheets.insert(t.key.clone(), t.content.clone());
                for o in &t.objects {
                    if let SheetObject::Table { id, source, .. } = o {
                        h.tables.insert(id.clone(), source_ref(source));
                    }
                }
            }
            TabKind::Data => {
                if let Some(s) = &t.source {
                    h.tables.insert(t.key.clone(), source_ref(s));
                }
            }
            _ => {}
        }
    }
    h
}

impl Homes {
    /// Where a thread of `kind` on `tab` can sit, and the ref to attach it again by.
    fn get(&self, kind: &str, tab: &str) -> Option<Option<&str>> {
        if kind == "table_row" {
            self.tables.get(tab).map(|s| Some(s.as_str()))
        } else {
            self.sheets.get(tab).map(|s| s.as_deref())
        }
    }
    /// Whether a thread can lose or find its home between `self` and `now`: a sheet tab or table
    /// came or went, or a table has another source.
    fn moved(&self, now: &Self) -> bool {
        !self.sheets.keys().eq(now.sheets.keys()) || self.tables != now.tables
    }
}

/// A thread as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    kind: String,
    place: Place,
    detached_ref: Option<String>,
    /// `table_row`: the ref of the source its row is in (B8).
    source: Option<String>,
}

fn detached_str(d: Option<PlaceDetached>) -> Option<&'static str> {
    d.map(|d| match d {
        PlaceDetached::LineDeleted => "line_deleted",
        PlaceDetached::Overwritten => "overwritten",
        PlaceDetached::TabDeleted => "tab_deleted",
        PlaceDetached::Restored => "restored",
    })
}

fn detached_of(s: Option<&str>) -> Option<PlaceDetached> {
    match s? {
        "line_deleted" => Some(PlaceDetached::LineDeleted),
        "overwritten" => Some(PlaceDetached::Overwritten),
        "tab_deleted" => Some(PlaceDetached::TabDeleted),
        "restored" => Some(PlaceDetached::Restored),
        _ => None,
    }
}

type ThreadRow = (
    Uuid,
    String,
    String,
    Option<i32>,
    Option<i32>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Every thread of the workbook, locked: a delete of one waits for this write.
async fn load_rows(conn: &mut PgConnection, wb: Uuid) -> Result<Vec<Row>> {
    let rows: Vec<ThreadRow> = sqlx::query_as(
        "SELECT id, kind, tab, r, c, detached, detached_ref, row_key->>'source' FROM sheets.comment_threads \
          WHERE workbook_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(wb)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .map(
            |(thread, kind, tab, r, c, detached, detached_ref, source)| {
                let cell = kind != "table_row";
                Row {
                    place: Place {
                        thread,
                        tab,
                        // A table-row thread has no cell to follow.
                        r: r.filter(|_| cell).map(|r| r as u32),
                        c: c.filter(|_| cell).map(|c| c as u32),
                        detached: detached_of(detached.as_deref()),
                    },
                    kind,
                    detached_ref,
                    source,
                }
            },
        )
        .collect())
}

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// Write the rows of `after` that differ from `before`, and their places from the workbook's
/// current version (a coalesced save updates that version's place). Returns whether any did.
async fn write_rows(
    conn: &mut PgConnection,
    wb: Uuid,
    before: &[Row],
    after: &[Row],
    from_version: Option<i64>,
) -> Result<bool> {
    let changed: Vec<&Row> = before
        .iter()
        .zip(after)
        .filter(|(b, a)| b != a)
        .map(|(_, a)| a)
        .collect();
    if changed.is_empty() {
        return Ok(false);
    }
    let version = match from_version {
        Some(v) => v,
        None => sqlx::query_scalar("SELECT version FROM sheets.workbooks WHERE id = $1")
            .bind(wb)
            .fetch_one(&mut *conn)
            .await
            .map_err(db_err)?,
    };
    let ids: Vec<Uuid> = changed.iter().map(|w| w.place.thread).collect();
    let tabs: Vec<&str> = changed.iter().map(|w| w.place.tab.as_str()).collect();
    let rs: Vec<Option<i32>> = changed
        .iter()
        .map(|w| w.place.r.map(|r| r as i32))
        .collect();
    let cs: Vec<Option<i32>> = changed
        .iter()
        .map(|w| w.place.c.map(|c| c as i32))
        .collect();
    let ds: Vec<Option<&str>> = changed
        .iter()
        .map(|w| detached_str(w.place.detached))
        .collect();
    let refs: Vec<Option<&str>> = changed.iter().map(|w| w.detached_ref.as_deref()).collect();
    // A table-row thread keeps its stored r and c (null): only its tab, state and ref change.
    sqlx::query(
        "UPDATE sheets.comment_threads t \
            SET tab = u.tab, r = CASE WHEN t.kind = 'table_row' THEN t.r ELSE u.r END, \
                c = CASE WHEN t.kind = 'table_row' THEN t.c ELSE u.c END, \
                detached = u.detached, detached_ref = u.ref \
           FROM unnest($2::uuid[], $3::text[], $4::int4[], $5::int4[], $6::text[], $7::text[]) \
                AS u(id, tab, r, c, detached, ref) \
          WHERE t.id = u.id AND t.workbook_id = $1",
    )
    .bind(wb)
    .bind(&ids)
    .bind(&tabs)
    .bind(&rs)
    .bind(&cs)
    .bind(&ds)
    .bind(&refs)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    sqlx::query(
        "INSERT INTO sheets.comment_places (thread_id, from_version, tab, r, c, detached) \
         SELECT t.id, $2, t.tab, t.r, t.c, t.detached FROM sheets.comment_threads t \
          WHERE t.workbook_id = $1 AND t.id = ANY($3) \
         ON CONFLICT (thread_id, from_version) DO UPDATE \
            SET tab = EXCLUDED.tab, r = EXCLUDED.r, c = EXCLUDED.c, detached = EXCLUDED.detached",
    )
    .bind(wb)
    .bind(version)
    .bind(&ids)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    hub::notify(conn, wb, LiveKind::Comments).await?;
    Ok(true)
}

/// Tabs and tables `prev` had and `doc` lacks detach their threads with the ref they had;
/// one that comes back under the same key with the same ref (content hash, table source)
/// attaches them again. Keys are reused, so another ref never attaches.
fn follow_homes(rows: &mut [Row], prev: &Homes, now: &Homes) {
    for row in rows {
        if follow_source(row, now) {
            continue;
        }
        let p = &mut row.place;
        match (prev.get(&row.kind, &p.tab), now.get(&row.kind, &p.tab)) {
            (Some(had), None) if p.detached.is_none() => {
                p.detached = Some(PlaceDetached::TabDeleted);
                row.detached_ref = had.map(str::to_string);
            }
            (None, Some(back))
                if p.detached == Some(PlaceDetached::TabDeleted)
                    && back.is_some()
                    && back == row.detached_ref.as_deref() =>
            {
                p.detached = None;
                row.detached_ref = None;
            }
            _ => {}
        }
    }
}

/// A row thread belongs to its table over the source it was made on, whatever was under that id
/// in between: with another source, or none, it is detached; with its own it is attached. False
/// for a thread that names no source, which this says nothing about.
fn follow_source(row: &mut Row, now: &Homes) -> bool {
    let Some(source) = &row.source else {
        return false;
    };
    let p = &mut row.place;
    if now.tables.get(&p.tab) == Some(source) {
        p.detached = None;
        row.detached_ref = None;
    } else if p.detached.is_none() {
        p.detached = Some(PlaceDetached::TabDeleted);
        row.detached_ref = Some(source.clone());
    }
    true
}

/// The [`source_ref`] of table `object` in a stored document.
pub(crate) fn table_ref(doc: &serde_json::Value, object: &str) -> Option<String> {
    let doc: WorkbookDoc = serde_json::from_value(doc.clone()).ok()?;
    homes(&doc).tables.remove(object)
}

/// A save, after the lease and rev checks and the version write, before `lease::accept`:
/// shift the threads through `job.ops`, follow removed and re-added tabs and tables, and
/// fill `job.attach`. No query unless something can move.
pub async fn on_save(
    conn: &mut PgConnection,
    wb: Uuid,
    prev: Option<&WorkbookDoc>,
    doc: &WorkbookDoc,
    job: &mut Job<'_>,
) -> Result<()> {
    let moves = job.ops.iter().any(moves_places);
    let (before_h, now_h) = match prev {
        Some(p) => (homes(p), homes(doc)),
        None => return Ok(()),
    };
    let rehomed = before_h.moved(&now_h);
    if !moves && !rehomed {
        return Ok(());
    }
    let before = load_rows(conn, wb).await?;
    if before.is_empty() {
        return Ok(());
    }
    let mut after = before.clone();
    if moves {
        let places: Vec<Place> = before.iter().map(|r| r.place.clone()).collect();
        let shifted = shift_places(&places, job.ops, job.tab, (MAX_ROWS, MAX_COLS));
        job.attach = attach_ops(&places, &shifted);
        for (row, p) in after.iter_mut().zip(shifted) {
            if row.place.detached.is_some() && p.detached.is_none() {
                row.detached_ref = None;
            }
            row.place = p;
        }
    }
    if rehomed {
        follow_homes(&mut after, &before_h, &now_h);
    }
    write_rows(conn, wb, &before, &after, None).await?;
    Ok(())
}

/// A place row: thread, tab, r, c, detached.
type PlaceRow = (Uuid, String, Option<i32>, Option<i32>, Option<String>);

/// A restore of `from_version` as version `next`: each thread goes to its place as of that
/// version; a thread made after it stays if its tab or table is in the restored document,
/// else detaches (`restored`).
pub async fn on_restore(
    conn: &mut PgConnection,
    wb: Uuid,
    from_version: i64,
    restored: &WorkbookDoc,
    next: i64,
) -> Result<()> {
    let before = load_rows(conn, wb).await?;
    if before.is_empty() {
        return Ok(());
    }
    let then: Vec<PlaceRow> = sqlx::query_as(
        "SELECT DISTINCT ON (p.thread_id) p.thread_id, p.tab, p.r, p.c, p.detached \
           FROM sheets.comment_places p \
           JOIN sheets.comment_threads t ON t.id = p.thread_id \
          WHERE t.workbook_id = $1 AND p.from_version <= $2 \
          ORDER BY p.thread_id, p.from_version DESC",
    )
    .bind(wb)
    .bind(from_version)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let then: HashMap<Uuid, _> = then
        .into_iter()
        .map(|(id, tab, r, c, d)| (id, (tab, r, c, d)))
        .collect();
    let h = homes(restored);
    let mut after = before.clone();
    for row in &mut after {
        let p = &mut row.place;
        if let Some((tab, r, c, d)) = then.get(&p.thread) {
            let cell = row.kind != "table_row";
            p.tab = tab.clone();
            p.r = r.filter(|_| cell).map(|r| r as u32);
            p.c = c.filter(|_| cell).map(|c| c as u32);
            p.detached = detached_of(d.as_deref());
        } else if p.detached.is_none() && h.get(&row.kind, &p.tab).is_none() {
            p.detached = Some(PlaceDetached::Restored);
        }
        follow_source(row, &h);
    }
    write_rows(conn, wb, &before, &after, Some(next)).await?;
    Ok(())
}

/// Versions below `oldest_kept` were pruned: their places go, but each thread keeps the newest
/// one at or below it, which is its place in the oldest kept version (§7.5).
pub async fn prune(conn: &mut PgConnection, wb: Uuid, oldest_kept: i64) -> Result<()> {
    sqlx::query(
        "DELETE FROM sheets.comment_places p USING sheets.comment_threads t \
          WHERE t.id = p.thread_id AND t.workbook_id = $1 AND p.from_version < $2 \
            AND EXISTS (SELECT 1 FROM sheets.comment_places q \
                         WHERE q.thread_id = p.thread_id \
                           AND q.from_version > p.from_version AND q.from_version <= $2)",
    )
    .bind(wb)
    .bind(oldest_kept)
    .execute(conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

// ── Where a new thread goes (comments.rs `create`) ──────────────────────────────────────────

/// Where a new `cell` or `row` thread sits.
#[derive(Debug, PartialEq, Eq)]
pub enum Anchored {
    At(u32, Option<u32>),
    /// On cells a connected table covers: the place for it is a `table_row` thread (§7.1).
    UnderTable,
}

/// A cell inside a merge goes to the merge's top-left cell, where the merge shows (§7.1 says
/// nothing of merges; a merge keeps only that cell). A cell or row under a connected table is
/// refused.
pub fn anchor_in(
    doc: &WorkbookDoc,
    merges: &[CellRange],
    tab: &str,
    r: u32,
    c: Option<u32>,
) -> Anchored {
    let objects = doc
        .tabs
        .iter()
        .find(|t| t.key == tab)
        .map_or(&[][..], |t| t.objects.as_slice());
    for o in objects {
        if !matches!(o, SheetObject::Table { .. }) {
            continue;
        }
        let Some(fp) = crate::sheet::objects::footprint(o, (MAX_ROWS, MAX_COLS)) else {
            continue;
        };
        let hit = match c {
            Some(c) => inside(&fp, r, c),
            None => (fp.r0..=fp.r1).contains(&r),
        };
        if hit {
            return Anchored::UnderTable;
        }
    }
    match c {
        Some(c) => match merges.iter().find(|m| inside(m, r, c)) {
            Some(m) => Anchored::At(m.r0, Some(m.c0)),
            None => Anchored::At(r, Some(c)),
        },
        None => Anchored::At(r, None),
    }
}

/// [`anchor_in`] with the tab's merges read from its stored content.
pub async fn settle_anchor(
    db: &egret_metastore::Db,
    wb: Uuid,
    doc: &serde_json::Value,
    tab: &str,
    r: u32,
    c: Option<u32>,
) -> Result<Anchored> {
    let doc: WorkbookDoc = serde_json::from_value(doc.clone())
        .map_err(|e| Error::Internal(anyhow::anyhow!("stored document: {e}")))?;
    let hash = doc
        .tabs
        .iter()
        .find(|t| t.key == tab)
        .and_then(|t| t.content.as_deref())
        .and_then(crate::sheet::content::parse_ref);
    let mut merges = Vec::new();
    if let (Some(h), Some(_)) = (hash, c) {
        for (_, content) in crate::store::load_contents(db, wb, &[h]).await? {
            merges.extend(content.merges.iter().map(|m| CellRange {
                r0: m[0],
                c0: m[1],
                r1: m[2],
                c1: m[3],
            }));
        }
    }
    Ok(anchor_in(&doc, &merges, tab, r, c))
}
