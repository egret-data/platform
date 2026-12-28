//! The connected tables of a sheet in the sheet's file (spec
//! 2026-12-28-r5-sheets-export-tables-design.md): which ones it has to do with, how each is read,
//! and what stands in their place.
//!
//! A table is read as the person who exports, at the snapshots the sheet's formulas are evaluated
//! at, through the statement its own export runs. One they may not read leaves its name, which is
//! in the document they can open, and nothing else: no row, no column name, no count.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_query_api::{Engine, Param};
use futures_util::{StreamExt, TryStreamExt};
use serde_json::Value;
use uuid::Uuid;

use super::format::column_num_format;
use super::run::RowMap;
use super::xlsx::{safe_sheet_name, SHEET_NAME_MAX_UNITS};
use super::ExportColumn;
use crate::dto::{CellRange, ColumnType, SheetObject, SheetTab, Workbook};
use crate::refresh::point::snapshot_gone;
use crate::routes_workbook::{
    context_at, describe_unscrubbed, domain, scrubbed_engine_error, source_error, LookupPins,
    ReadAt, SheetsApiState, SheetsHttpError, SheetsResult,
};
use crate::sheet::objects::meets;
use crate::{dto, source};

/// Cells of tables one file holds in place, as many as a sheet has filled cells of its own: they
/// are in memory until the sheet is written.
pub const MAX_CELLS_IN_PLACE: usize = 200_000;
/// Tables whose columns are asked for at once.
const DESCRIBE_AT_ONCE: usize = 4;

/// A statement to stream, and what becomes of each row.
#[derive(Clone)]
pub struct RowQuery {
    pub sql: String,
    pub params: Vec<Param>,
    pub database_id: Uuid,
    pub map: RowMap,
}

/// A connected table on the exported part of a sheet.
pub struct SheetTable {
    pub name: String,
    /// Its place: a line for the name, one for the header, then its rows.
    pub place: CellRange,
    /// `None`: the person may not read it, or nobody can.
    pub read: Option<TableRead>,
}

#[derive(Clone)]
pub struct TableRead {
    /// The visible columns in their order.
    pub columns: Vec<ExportColumn>,
    /// Pixels, one per column.
    pub widths: Vec<u32>,
    pub query: RowQuery,
    /// Read at the latest data because the snapshot of the session or of the last refresh is no
    /// longer this person's to read.
    pub latest: bool,
}

/// Why a table is not in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOut {
    Forbidden,
    Engine,
    /// The source is gone, or the table's filters or columns do not fit it.
    Unreadable,
}

pub fn not_exported(name: &str, why: LeftOut) -> dto::ExportWarning {
    let why = match why {
        LeftOut::Forbidden => "you do not have access to its source",
        LeftOut::Engine => "Sheets cannot read tables of its engine in full",
        LeftOut::Unreadable => {
            "its source is gone or has changed. Open the sheet to see what is wrong with it"
        }
    };
    dto::ExportWarning {
        code: dto::ExportWarningCode::TableNotExported,
        message: format!("The rows of \"{name}\" are not in this file: {why}."),
        count: None,
    }
}

/// The file has `rows` rows of the table and more are not there, or `columns` of so many.
pub fn first_rows(name: &str, rows: u64, columns: Option<(usize, usize)>) -> dto::ExportWarning {
    let n = crate::routes_workbook::thousands;
    let all = |what: &str| {
        format!("For all {what}, export the sheet as Excel or download the table by itself.")
    };
    let message = match columns {
        Some((shown, of)) => format!(
            "The file has the first {shown} of {of} columns of \"{name}\". {}",
            all("columns")
        ),
        None if rows == 0 => format!(
            "The file has no rows of \"{name}\": there are too many cells of tables. {}",
            all("rows")
        ),
        None => format!(
            "The file has the first {} rows of \"{name}\". {}",
            n(rows),
            all("rows")
        ),
    };
    dto::ExportWarning {
        code: dto::ExportWarningCode::TableRowsNotExported,
        message,
        count: Some(rows),
    }
}

pub fn latest_data(name: &str) -> dto::ExportWarning {
    dto::ExportWarning {
        code: dto::ExportWarningCode::TableLatestData,
        message: format!(
            "\"{name}\" has the latest data in this file: its data of when you opened the sheet, or of the last refresh, can no longer be read."
        ),
        count: None,
    }
}

/// The place of a table: its stored size, also when it fills its sheet.
fn place(o: &SheetObject) -> Option<CellRange> {
    let SheetObject::Table { anchor, size, .. } = o else {
        return None;
    };
    Some(CellRange {
        r0: anchor.r,
        c0: anchor.c,
        r1: anchor.r.saturating_add(size.rows.saturating_add(1)),
        c1: anchor.c.saturating_add(size.cols.saturating_sub(1)),
    })
}

/// The snapshots a sheet's formulas are evaluated at.
pub struct SheetRead<'a> {
    pub pins: &'a BTreeMap<String, i64>,
    /// The tables whose own snapshot was refused ([`crate::lift_engine::read_pins_told`]).
    pub moved: &'a BTreeSet<String>,
    /// The read has a session, or a refresh point.
    pub pinned: bool,
    /// `NOW()` of the formulas.
    pub now: chrono::DateTime<chrono::Utc>,
}

/// The tables of `tab` on `selection` (`None`: the whole sheet) in the order they stand, compiled
/// for the caller, and a notice for each one that is left out or not read as it was opened.
pub(crate) async fn plan(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    selection: Option<CellRange>,
    at: SheetRead<'_>,
    max_calc_columns: usize,
) -> SheetsResult<(Vec<SheetTable>, Vec<dto::ExportWarning>)> {
    let mut on: Vec<(&SheetObject, CellRange)> = tab
        .objects
        .iter()
        .filter_map(|o| Some((o, place(o)?)))
        .filter(|(_, p)| selection.is_none_or(|s| meets(p, &s)))
        .collect();
    on.sort_by_key(|(_, p)| (p.r0, p.c0));
    let at = &at;
    let read = |(o, place): (&SheetObject, CellRange)| {
        let (id, name) = (o.id().to_string(), o.name().to_string());
        async move {
            let read = read_of(st, ctx, wb, &id, at, max_calc_columns).await?;
            Ok::<_, ApiError<SheetsHttpError>>((name, place, read))
        }
    };
    let futures: Vec<_> = on.into_iter().map(read).collect();
    let found: Vec<_> = futures_util::stream::iter(futures)
        .buffered(DESCRIBE_AT_ONCE)
        .try_collect()
        .await?;
    let mut notices = Vec::new();
    let mut tables = Vec::with_capacity(found.len());
    for (name, place, read) in found {
        match &read {
            Err(why) => notices.push(not_exported(&name, *why)),
            Ok(r) if r.latest => notices.push(latest_data(&name)),
            Ok(_) => {}
        }
        tables.push(SheetTable {
            name,
            place,
            read: read.ok(),
        });
    }
    Ok((tables, notices))
}

/// Table object `id` for the caller. An error is one a retry can mend; what stays is a reason.
async fn read_of(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    id: &str,
    at: &SheetRead<'_>,
    max_calc_columns: usize,
) -> SheetsResult<Result<TableRead, LeftOut>> {
    let Some(tab) = crate::doc::resolve_tab(&wb.doc, id) else {
        return Ok(Err(LeftOut::Unreadable));
    };
    let Some(spec) = &tab.source else {
        return Ok(Err(LeftOut::Unreadable));
    };
    let src = match source::resolve(&st.db, &*st.pdp, ctx, spec).await {
        Ok(src) => src,
        Err(e) => return left_out(source_error(e)),
    };
    if src.engine != Engine::Trino {
        return Ok(Err(LeftOut::Engine));
    }
    if let Some((_, snap)) = crate::pin_guard::pinned(&src, at.pins) {
        // Chosen for the caller a moment ago: only a change since then ends up here.
        if !crate::pin_guard::holds(st, ctx, &src, snap).await {
            return Err(domain(SheetsHttpError::SessionExpired));
        }
    }
    let columns = match describe_unscrubbed(st, ctx, &src, at.pins).await {
        Ok(columns) => columns,
        Err(e) if snapshot_gone(&e) => return Err(domain(SheetsHttpError::SessionExpired)),
        Err(Error::NotFound(_) | Error::InvalidInput(_)) => return Ok(Err(LeftOut::Unreadable)),
        Err(e) => return left_out(scrubbed_engine_error(e, &src)),
    };
    let latest = src.pin_key().is_some_and(|k| at.moved.contains(&k));
    let read_at = ReadAt {
        pins: at.pins,
        lookup_pins: if at.pinned {
            LookupPins::Session(at.pins)
        } else {
            LookupPins::Current
        },
        now: at.now,
    };
    let compiled = context_at(
        st,
        ctx,
        wb.id,
        &wb.doc,
        &tab,
        src,
        &columns,
        read_at,
        max_calc_columns,
    )
    .await;
    let tc = match compiled {
        Ok(tc) => tc,
        Err(e) => return left_out(e),
    };
    let visible = crate::routes_export::visible_columns(&tab, &tc.calc);
    let map = crate::routes_export::row_map(&tc.calc, visible.iter().map(|c| c.at).collect());
    let widths = visible.iter().map(|c| c.width).collect();
    let columns = visible.into_iter().map(|c| c.column).collect();
    Ok(Ok(TableRead {
        columns,
        widths,
        query: RowQuery {
            sql: crate::routes_export::rows_sql(&tc.calc, &tc.plan.resolved),
            params: tc.plan.resolved.filters.params.clone(),
            database_id: tc.src.database_id,
            map,
        },
        latest,
    }))
}

/// The reason in `e`, or `e` itself when trying again can help.
fn left_out(e: ApiError<SheetsHttpError>) -> SheetsResult<Result<TableRead, LeftOut>> {
    match e {
        ApiError::Domain(SheetsHttpError::SourceForbidden { .. })
        | ApiError::Auth(Error::Forbidden) => Ok(Err(LeftOut::Forbidden)),
        ApiError::Domain(SheetsHttpError::UnsupportedEngine) => Ok(Err(LeftOut::Engine)),
        ApiError::Domain(
            SheetsHttpError::Validation(_) | SheetsHttpError::SourceMissing { .. },
        )
        | ApiError::Auth(Error::NotFound(_) | Error::InvalidInput(_)) => {
            Ok(Err(LeftOut::Unreadable))
        }
        e => Err(e),
    }
}

// ── in place ────────────────────────────────────────────────────────────────

/// How a cell of a table looks in an XLSX file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Look {
    Caption,
    Header,
    /// With the number format of its column.
    Body(Option<Arc<str>>),
}

/// A cell of a table in its place on the sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedCell {
    pub r: u32,
    pub c: u32,
    pub v: Value,
    pub ty: ColumnType,
    pub look: Look,
}

/// The cells of `t` in its place, as far as they are on `part`: `caption`, and for a table that is
/// read the header of its first `width` columns and `rows`.
pub fn cells_in_place(
    t: &SheetTable,
    caption: String,
    read: Option<&TableRead>,
    width: usize,
    rows: &[Vec<Value>],
    part: Option<CellRange>,
    out: &mut Vec<PlacedCell>,
) {
    let p = &t.place;
    let mut put = |r: u32, c: u32, v: Value, ty: ColumnType, look: Look| {
        let on = |s: CellRange| s.r0 <= r && r <= s.r1 && s.c0 <= c && c <= s.c1;
        if v != Value::Null && part.is_none_or(on) {
            out.push(PlacedCell { r, c, v, ty, look });
        }
    };
    put(
        p.r0,
        p.c0,
        Value::String(caption),
        ColumnType::S,
        Look::Caption,
    );
    let Some(read) = read else { return };
    let columns = || (p.c0..).zip(&read.columns).take(width);
    for (c, col) in columns() {
        let label = Value::String(col.label.clone());
        put(p.r0 + 1, c, label, ColumnType::S, Look::Header);
    }
    let looks: Vec<Look> = columns()
        .map(|(_, col)| {
            Look::Body(column_num_format(col.ty, col.format.as_ref()).map(|f| f.as_str().into()))
        })
        .collect();
    for (r, row) in (p.r0 + 2..=p.r1).zip(rows) {
        for (((c, col), look), v) in columns().zip(&looks).zip(row) {
            put(r, c, v.clone(), col.ty, look.clone());
        }
    }
}

/// What is said where a table stands.
#[derive(Debug, Clone, Copy, Default)]
pub struct Told<'a> {
    /// Rows in place, and rows in the file.
    pub shown: u64,
    pub rows: u64,
    /// Columns in place, and columns of the table.
    pub shown_columns: usize,
    pub columns: usize,
    /// The row limit cut the table.
    pub cut: bool,
    /// More is not in the file, and not for the row limit.
    pub partial: bool,
    /// The worksheet that has all of it.
    pub worksheet: Option<&'a str>,
    pub latest: bool,
}

/// The line above a table: its name, and where the rest of it is.
pub fn caption(name: &str, t: Told<'_>) -> String {
    let n = crate::routes_workbook::thousands;
    let what = match (t.worksheet, t.cut) {
        (_, true) if t.rows == 0 => Some("no rows, the row limit is reached.".to_string()),
        (Some(ws), cut) => {
            let on = format!("on the sheet \"{ws}\".");
            Some(if t.shown == 0 && t.rows > 0 && cut {
                format!("the first {} rows are {on}", n(t.rows))
            } else if t.shown == 0 && t.rows > 0 {
                format!("all {} rows are {on}", n(t.rows))
            } else if cut {
                let shown = n(t.shown);
                format!(
                    "first {shown} of the first {} rows. They are {on}",
                    n(t.rows)
                )
            } else if t.shown < t.rows {
                let shown = n(t.shown);
                format!("first {shown} of {} rows. All rows are {on}", n(t.rows))
            } else {
                let (shown, all) = (t.shown_columns, t.columns);
                format!("first {shown} of {all} columns. All columns are {on}")
            })
        }
        (None, true) => Some(format!(
            "only the first {} rows, by the row limit.",
            n(t.rows)
        )),
        (None, false) if t.partial && t.shown < t.rows => Some("rows not in this file".into()),
        (None, false) if t.partial && t.shown_columns < t.columns => Some(format!(
            "first {} of {} columns",
            t.shown_columns, t.columns
        )),
        (None, false) if t.partial => Some(format!("first {} rows", n(t.shown))),
        (None, false) => None,
    };
    let latest = if t.latest {
        " (latest data, not the data of when the sheet was opened)"
    } else {
        ""
    };
    match what {
        Some(what) => format!("{name}{latest}: {what}"),
        None => format!("{name}{latest}"),
    }
}

// ── worksheet names ─────────────────────────────────────────────────────────

/// The worksheet names of one file: each only once, whatever the case.
pub struct SheetNames(HashSet<String>);

impl SheetNames {
    /// With the name of the sheet's own worksheet.
    pub fn new(own: &str) -> Self {
        Self(HashSet::from([own.to_lowercase()]))
    }

    /// A name Excel takes for the worksheet of table `name`.
    pub fn take(&mut self, name: &str) -> String {
        let mut base = safe_sheet_name(name);
        // Excel keeps this one for itself.
        if base.eq_ignore_ascii_case("history") {
            base.push('_');
        }
        let mut out = fit(&base, "");
        for n in 2.. {
            if self.0.insert(out.to_lowercase()) {
                break;
            }
            out = fit(&base, &format!(" ({n})"));
        }
        out
    }
}

/// `base` cut so that it and `end` are at most [`SHEET_NAME_MAX_UNITS`] long.
fn fit(base: &str, end: &str) -> String {
    let mut room = SHEET_NAME_MAX_UNITS - end.encode_utf16().count();
    let kept: String = base
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= room;
            room = room.saturating_sub(c.len_utf16());
            fits
        })
        .collect();
    format!("{}{end}", kept.trim_end())
}
