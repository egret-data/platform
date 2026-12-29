//! The checks of an extract and its read, both as the caller.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use egret_core::authz::require;
use egret_core::{ColumnMeta as EngineColumn, Error, WorkspaceContext};
use egret_query_api::{Engine, Limits, Param};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use super::values::{self, Conversion, Input};
use crate::calc::{self, CalcPlan};
use crate::doc::{resolve_source, SourceRef};
use crate::dto::{
    CellOp, CellRange, ExtractLink, ExtractMode, ExtractReport, SheetObject, SheetTab, TabKind,
    Workbook,
};
use crate::refresh::point;
use crate::routes_export::{rows_sql, visible_order};
use crate::routes_extract::ExtractRefused;
use crate::routes_workbook::{
    calc_lookups, calc_plan, data_source, describe, domain, scrubbed_engine_error, session_error,
    source_error, LookupPins, SheetsApiState, SheetsHttpError, SheetsResult,
};
use crate::settings::SheetsSettings;
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::source::{self, ResolvedSource};
use crate::tab::{self, ViewerExec};
use crate::{count, mask};

/// The rows of one extract must arrive within this.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// What the caller asks for, from the preview's request or the op.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    pub mode: ExtractMode,
    pub object: &'a str,
    pub session: Option<&'a str>,
    /// Where an extract goes; an explode goes where its table is.
    pub at: Option<(u32, u32)>,
    pub header: bool,
    /// The link of an update, whose table, place, header and columns are asked for.
    pub link: Option<&'a ExtractLink>,
}

impl<'a> Ask<'a> {
    pub fn update(link: &'a ExtractLink, session: Option<&'a str>) -> Self {
        Self {
            mode: ExtractMode::Update,
            object: &link.object,
            session,
            at: Some((link.range.r0, link.range.c0)),
            header: link.header,
            link: Some(link),
        }
    }

    /// The ask of an `extract` or `explode` op; `None` for the others.
    pub fn of(op: &'a CellOp) -> Option<Self> {
        match op {
            CellOp::Extract {
                object,
                source_session,
                at,
                header,
                ..
            } => Some(Self {
                mode: ExtractMode::Extract,
                object,
                session: source_session.as_deref(),
                at: Some((at.r, at.c)),
                header: *header,
                link: None,
            }),
            CellOp::Explode {
                object,
                source_session,
                header,
                ..
            } => Some(Self {
                mode: ExtractMode::Explode,
                object,
                session: source_session.as_deref(),
                at: None,
                header: *header,
                link: None,
            }),
            _ => None,
        }
    }
}

/// A visible column of the table.
#[derive(Debug, Clone)]
struct Column {
    id: String,
    label: String,
    ty: String,
    /// Its place in [`CalcPlan::row_cells`].
    index: usize,
    masked: Option<bool>,
}

/// An extract the caller may make, with what they have to review.
#[derive(Debug)]
pub struct Reviewed {
    src: ResolvedSource,
    calc: CalcPlan,
    sql: String,
    params: Vec<Param>,
    visible: Vec<Column>,
    /// The columns of the updated link in order, for `extract_update`: each keeps its place in the
    /// block, so that what reads the block never reads another column.
    block: Option<Vec<String>>,
    header: bool,
    /// The top-left cell.
    pub at: (u32, u32),
    /// The rows the caller sees, the table's filters applied.
    pub rows: u64,
    pub review: String,
}

impl Reviewed {
    fn ids(&self, flag: Option<bool>) -> Vec<String> {
        self.visible
            .iter()
            .filter(|c| c.masked == flag)
            .map(|c| c.id.clone())
            .collect()
    }

    pub fn masked(&self) -> Vec<String> {
        self.ids(Some(true))
    }

    pub fn unknown(&self) -> Vec<String> {
        self.ids(None)
    }

    /// Visible columns without the masked ones.
    pub fn columns(&self) -> usize {
        self.visible.len() - self.masked().len()
    }

    /// The columns of the block that stay empty: masked, or no longer shown by the table.
    pub fn blank(&self) -> Vec<String> {
        let shown = |id: &&String| {
            let c = self.visible.iter().find(|c| c.id == **id);
            c.is_some_and(|c| c.masked != Some(true))
        };
        let block = self.block.iter().flatten();
        let named = block.filter(|id| !id.is_empty());
        named.filter(|id| !shown(id)).cloned().collect()
    }

    /// Where in the block the `i`-th written column goes.
    fn place(&self, i: usize, id: &str) -> usize {
        let block = self.block.iter().flatten();
        block.clone().position(|b| b == id).unwrap_or(i)
    }

    pub fn cells(&self, columns: usize) -> u64 {
        (self.rows + u64::from(self.header)).saturating_mul(columns as u64)
    }

    /// Where `columns` columns would go; `None` when that is no cell at all.
    pub fn range(&self, columns: usize) -> Option<CellRange> {
        let rows = self.rows + u64::from(self.header);
        match &self.block {
            // Without a row the block keeps one, empty, so that a later update finds it.
            Some(b) if columns > 0 => range_at(self.at, rows.max(1), b.len()),
            _ => range_at(self.at, rows, columns),
        }
    }

    /// The person accepted this: `review` stands for what is true now, every masked column is
    /// skipped and every one Egret cannot tell about is skipped or accepted. Answers with the
    /// columns to leave out.
    pub fn check_accepted<'o>(&self, op: &'o CellOp) -> Result<&'o [String], ExtractRefused> {
        let (CellOp::Extract {
            review,
            skip_columns,
            accept_unknown,
            ..
        }
        | CellOp::ExtractUpdate {
            review,
            skip_columns,
            accept_unknown,
            ..
        }
        | CellOp::Explode {
            review,
            skip_columns,
            accept_unknown,
            ..
        }) = op
        else {
            return Err(ExtractRefused::ReviewChanged);
        };
        let settled = self.visible.iter().all(|c| {
            let skipped = skip_columns.contains(&c.id);
            match c.masked {
                Some(true) => skipped,
                None => skipped || accept_unknown.contains(&c.id),
                Some(false) => true,
            }
        });
        if *review == self.review && settled {
            Ok(skip_columns)
        } else {
            Err(ExtractRefused::ReviewChanged)
        }
    }
}

/// `rows` × `columns` cells from `at`, as far as `u32` goes; `None` for no cell.
fn range_at(at: (u32, u32), rows: u64, columns: usize) -> Option<CellRange> {
    if rows == 0 || columns == 0 {
        return None;
    }
    let last = |from: u32, n: u64| {
        u32::try_from(u64::from(from).saturating_add(n - 1)).unwrap_or(u32::MAX)
    };
    Some(CellRange {
        r0: at.0,
        c0: at.1,
        r1: last(at.0, rows),
        c1: last(at.1, columns as u64),
    })
}

/// The cells of one extract, relative to its top-left cell.
#[derive(Debug, Clone)]
pub struct Extracted {
    pub cells: Vec<(u32, u32, Input)>,
    pub range: CellRange,
    /// The ids of the block's columns in order, the empty ones too.
    pub columns: Vec<String>,
    pub report: ExtractReport,
    /// Columns written although Egret cannot tell whether they are masked.
    pub unknown: usize,
    /// Of the inputs so far as JSON, at most [`super::MAX_BYTES`].
    bytes: usize,
}

/// `extract_forbidden` and `extract_blocked`: checks 2 and 3 of the plan's table. Edit access to
/// the workbook (check 1) is the route's, as for every op.
async fn may_copy_out(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    settings: &SheetsSettings,
) -> SheetsResult<()> {
    let action = egret_bi::shares::export_action("sheet").expect("sheets carry an export action");
    require(&*st.pdp, ctx, action).await.map_err(|e| match e {
        Error::Forbidden => domain(SheetsHttpError::Extract(ExtractRefused::Forbidden)),
        other => other.into(),
    })?;
    if !settings.paste_allowed() {
        return Err(domain(SheetsHttpError::Extract(ExtractRefused::Blocked)));
    }
    Ok(())
}

/// The checks that cost no read of the source, again: the caller may still copy data out, and may
/// still read what `object` shows.
pub(crate) async fn still_allowed(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    object: &str,
    settings: &SheetsSettings,
) -> SheetsResult<()> {
    may_copy_out(st, ctx, settings).await?;
    let found = resolve_source(&wb.doc, object)
        .ok_or_else(|| domain(SheetsHttpError::Extract(ExtractRefused::SourceGone)))?;
    source::resolve(&st.db, &*st.pdp, ctx, data_source(&found.to_data_tab())?)
        .await
        .map_err(source_error)?;
    Ok(())
}

/// Every check of an extract to sheet `target`, as `ctx`, and what they would copy now.
pub async fn authorize(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    target: &SheetTab,
    ask: &Ask<'_>,
    settings: &SheetsSettings,
) -> SheetsResult<Reviewed> {
    may_copy_out(st, ctx, settings).await?;
    if target.kind != TabKind::Sheet {
        return Err(domain(SheetsHttpError::InvalidOp {
            index: 0,
            reason: "Cells can only be written to a sheet".into(),
        }));
    }
    let invalid = |reason: &str| {
        domain(SheetsHttpError::InvalidOp {
            index: 0,
            reason: reason.into(),
        })
    };
    let found = resolve_source(&wb.doc, ask.object).ok_or_else(|| match ask.link {
        Some(_) => domain(SheetsHttpError::Extract(ExtractRefused::SourceGone)),
        None => Error::NotFound("table".into()).into(),
    })?;
    let at = match (ask.mode, &found) {
        (ExtractMode::Explode, SourceRef::Table { host, obj }) if host.key == target.key => {
            // The table's own top-left cell; a table that fills the sheet starts at A1.
            crate::sheet::objects::footprint(obj, (MAX_ROWS, MAX_COLS))
                .map(|f| (f.r0, f.c0))
                .ok_or_else(|| invalid("This table has no place on the sheet"))?
        }
        (ExtractMode::Explode, _) => return Err(invalid("This table is not on this sheet")),
        _ => ask
            .at
            .ok_or_else(|| invalid("Choose a cell to extract to"))?,
    };
    let tab = found.to_data_tab();
    let now = chrono::Utc::now();
    let session = match ask.session {
        Some(token) => {
            let claims = st
                .signer
                .validate(token, wb.id, &tab.key, ctx.principal.user_id.0, now)
                .map_err(session_error)?;
            // The table shows other rows than the ones this session opened.
            if !claims.matches_tab(&tab) {
                return Err(domain(SheetsHttpError::SessionExpired));
            }
            Some(claims)
        }
        None => None,
    };
    let src = source::resolve(&st.db, &*st.pdp, ctx, data_source(&tab)?)
        .await
        .map_err(source_error)?;
    if src.engine != Engine::Trino {
        return Err(domain(SheetsHttpError::UnsupportedEngine));
    }
    // The refresh point is resolved again each time; without one the session's snapshots are
    // what the person looks at.
    let open_at = point::open_at(st, wb.id, false).await?;
    let (pins, columns) = match &session {
        Some(claims) if open_at.point.is_none() => {
            let columns = describe(st, ctx, &src, &claims.snaps).await?;
            (claims.snaps.clone(), columns)
        }
        _ => {
            let read = point::read_tab(st, ctx, &wb.doc, &tab, &src, &open_at).await?;
            (read.pins, read.columns)
        }
    };
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let masked = mask::flags(&st.db.pool, ctx, &src, &names).await;
    let lookup_pins = if pins.is_empty() {
        LookupPins::Live
    } else {
        LookupPins::Session(&pins)
    };
    let lookups = calc_lookups(st, ctx, &wb.doc, &tab, true, lookup_pins).await;
    let opened = session.as_ref().map(|c| c.issued_at());
    let calc = calc_plan(
        &tab,
        &src,
        &pins,
        &columns,
        &lookups,
        calc::now_for(opened, now),
        settings.max_calc_columns,
    );
    // The same key as the window, so the rows come in the order the person sees.
    let key = st
        .windows
        .tie_key(
            &st.exec,
            ctx.workspace_id.0,
            src.database_id,
            ctx.principal.user_id,
            &src.from_clause(&pins),
            &columns,
        )
        .await;
    let plan = tab::plan_tab(&tab, &calc, &columns, key.as_deref())?;
    let calc_masked = calc::masked_flags(&tab, &columns, &masked, &lookups);
    let mut visible = visible_columns(&tab, &calc, &columns, &masked, &calc_masked);
    if let Some(link) = ask.link {
        // The link's columns alone; a new one does not join.
        let shown = |id: &String| visible.iter().find(|c| c.id == *id).cloned();
        visible = link.columns.iter().filter_map(shown).collect();
    }
    let exec = ViewerExec {
        exec: st.exec.clone(),
        ws: ctx.workspace_id.0,
        database_id: src.database_id,
        viewer: ctx.principal.user_id,
    };
    let rows = count::count(&plan.resolved, &exec)
        .await
        .map_err(|e| crate::routes_workbook::tab_error(e, &src))?
        .total;
    let place = (target.key.as_str(), at, ask.header, ask.link);
    let review = fingerprint(
        ctx, wb, ask.mode, place, &tab, &pins, &columns, &visible, rows,
    );
    Ok(Reviewed {
        sql: rows_sql(&calc, &plan.resolved),
        params: plan.resolved.filters.params,
        src,
        calc,
        visible,
        block: ask.link.map(|l| l.columns.clone()),
        header: ask.header,
        at,
        rows,
        review,
    })
}

/// The table's visible columns in order. A flag that is missing is unknown, never "not masked".
fn visible_columns(
    tab: &SheetTab,
    calc: &CalcPlan,
    columns: &[EngineColumn],
    masked: &[Option<bool>],
    calc_masked: &[Option<bool>],
) -> Vec<Column> {
    let label = |id: &str| {
        let meta = tab.columns.iter().find(|m| m.id == id);
        meta.and_then(|m| m.label.clone())
    };
    let source = columns.iter().enumerate().map(|(i, c)| Column {
        id: c.name.clone(),
        label: label(&c.name).unwrap_or_else(|| c.name.clone()),
        ty: c.ty.clone(),
        index: i,
        masked: masked.get(i).copied().flatten(),
    });
    let calculated = calc.calcs.iter().enumerate().map(|(i, c)| Column {
        id: c.id.clone(),
        label: c.name.clone(),
        ty: c.engine_ty.clone(),
        index: columns.len() + i,
        masked: tab
            .calculated
            .iter()
            .position(|t| t.id == c.id)
            .and_then(|p| calc_masked.get(p).copied().flatten()),
    });
    let all: Vec<Column> = source.chain(calculated).collect();
    let ids: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
    visible_order(tab, &ids)
        .into_iter()
        .map(|i| all[i].clone())
        .collect()
}

/// Stands for everything the person reviewed. It grants nothing: each check runs again.
#[allow(clippy::too_many_arguments)]
fn fingerprint(
    ctx: &WorkspaceContext,
    wb: &Workbook,
    mode: ExtractMode,
    place: (&str, (u32, u32), bool, Option<&ExtractLink>),
    tab: &SheetTab,
    pins: &BTreeMap<String, i64>,
    columns: &[EngineColumn],
    visible: &[Column],
    rows: u64,
) -> String {
    let columns: Vec<(&str, &str)> = columns
        .iter()
        .map(|c| (c.name.as_str(), c.ty.as_str()))
        .collect();
    let masks: Vec<(&str, Option<bool>)> =
        visible.iter().map(|c| (c.id.as_str(), c.masked)).collect();
    let bytes = serde_json::to_vec(&(
        (ctx.principal.user_id.0, wb.id, mode, place),
        (tab, pins, columns),
        (masks, rows),
    ))
    .expect("review parts serialise");
    hex::encode(Sha256::digest(bytes))
}

/// The cells of an extract the person accepted, read as `ctx`.
pub async fn read(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    r: &Reviewed,
    skip: &[String],
) -> SheetsResult<Extracted> {
    let skip: BTreeSet<&str> = skip.iter().map(String::as_str).collect();
    let (skipped, picked): (Vec<&Column>, Vec<&Column>) =
        r.visible.iter().partition(|c| skip.contains(c.id.as_str()));
    let refuse = |e| domain(SheetsHttpError::Extract(e));
    let range = r.range(picked.len()).ok_or_else(|| {
        domain(SheetsHttpError::InvalidOp {
            index: 0,
            reason: "There is nothing to copy: no column or no row is left".into(),
        })
    })?;
    let limit = super::max_cells(st);
    let cells = r.cells(picked.len());
    if cells > limit {
        return Err(refuse(ExtractRefused::TooLarge { cells, limit }));
    }
    // Skipped by the person, or not shown by the table any more.
    let mut left_out: Vec<String> = skipped.iter().map(|c| c.id.clone()).collect();
    for id in r.blank() {
        if !left_out.contains(&id) {
            left_out.push(id);
        }
    }
    let places: Vec<usize> = picked
        .iter()
        .enumerate()
        .map(|(i, c)| r.place(i, &c.id))
        .collect();
    let mut out = Extracted {
        cells: Vec::with_capacity(cells as usize),
        range,
        report: ExtractReport {
            rows: r.rows,
            columns: picked.len() as u32,
            skipped: left_out,
            long_numbers: 0,
            truncated: 0,
        },
        unknown: picked.iter().filter(|c| c.masked.is_none()).count(),
        columns: match &r.block {
            Some(b) => b.clone(),
            None => picked.iter().map(|c| c.id.clone()).collect(),
        },
        bytes: 0,
    };
    let mut at = 0u32;
    if r.header {
        for (c, col) in places.iter().zip(&picked) {
            out.put(0, *c, values::text(&col.label))?;
        }
        at = 1;
    }
    if r.rows == 0 {
        return Ok(out);
    }
    let engine = |e| scrubbed_engine_error(e, &r.src);
    // One row more than reviewed tells that rows were added.
    let start = st
        .exec
        .execute_stream_as(
            ctx.workspace_id.0,
            r.src.database_id,
            ctx.principal.user_id,
            &format!("{}\nLIMIT {}", r.sql, r.rows + 1),
            &r.params,
            Limits {
                max_rows: r.rows as usize + 1,
                timeout: READ_TIMEOUT,
            },
        )
        .await
        .map_err(engine)?;
    let deadline = tokio::time::Instant::now() + READ_TIMEOUT;
    let mut rows = start.rows;
    let mut read = 0u64;
    while let Some(batch) = tokio::time::timeout_at(deadline, rows.next())
        .await
        .map_err(|_| Error::DependencyUnavailable("the table took too long to read".into()))?
    {
        for row in batch.map_err(engine)? {
            read += 1;
            if read > r.rows {
                return Err(refuse(ExtractRefused::ReviewChanged));
            }
            let values = r.calc.row_cells(&row);
            for (c, col) in places.iter().zip(&picked) {
                if let Some(v) = values.get(col.index) {
                    out.put(at, *c, values::to_input(v, &col.ty))?;
                }
            }
            at += 1;
        }
    }
    if read != r.rows || start.truncated.is_truncated() {
        return Err(refuse(ExtractRefused::ReviewChanged));
    }
    Ok(out)
}

/// The bytes of `text` in a JSON body: redo sends all the values back in one.
fn in_json(text: &str) -> usize {
    let of = |b: u8| match b {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
        0..=0x1f => 6,
        _ => 1,
    };
    text.bytes().map(of).sum()
}

impl Extracted {
    /// An extract made of cells already read, without a source (fixture and unit tests).
    pub fn from_cells(
        cells: Vec<(u32, u32, Input)>,
        range: CellRange,
        columns: Vec<String>,
        report: ExtractReport,
        unknown: usize,
    ) -> Self {
        Self {
            cells,
            range,
            columns,
            report,
            unknown,
            bytes: 0,
        }
    }

    /// A value with nothing to show stores no cell. Stops the read at [`super::MAX_BYTES`].
    fn put(&mut self, r: u32, c: usize, v: Input) -> SheetsResult<()> {
        match v.how {
            Conversion::LongNumber => self.report.long_numbers += 1,
            Conversion::Truncated => self.report.truncated += 1,
            Conversion::Exact => {}
        }
        self.bytes += in_json(&v.text);
        if self.bytes > super::MAX_BYTES {
            return Err(domain(SheetsHttpError::Extract(
                ExtractRefused::TooMuchText {
                    max_bytes: super::MAX_BYTES,
                },
            )));
        }
        if !v.text.is_empty() {
            self.cells.push((r, c as u32, v));
        }
        Ok(())
    }
}

/// What reads table `id` and stops working without it, at most 20: pivots and charts, other
/// tables' calculated columns, then formula cells.
pub fn used_by(
    wb: &Workbook,
    grids: &[(String, String, crate::sheet::content::Grid)],
    id: &str,
) -> Vec<String> {
    use crate::dto::VizSource;
    const MOST: usize = 20;
    let Some(table) = resolve_source(&wb.doc, id).map(|s| s.to_data_tab()) else {
        return Vec::new();
    };
    let reads = |v: &crate::dto::SheetViz| matches!(&v.source, VizSource::Tab(k) if k == id);
    let mut out = Vec::new();
    for t in &wb.doc.tabs {
        if t.viz.as_ref().is_some_and(reads) {
            out.push(t.name.clone());
        }
        for o in &t.objects {
            if let SheetObject::Pivot { viz, .. } | SheetObject::Chart { viz, .. } = o {
                if reads(viz) {
                    out.push(o.name().to_string());
                }
            }
        }
    }
    let sources = crate::doc::data_sources(&wb.doc);
    for t in sources.iter().filter(|t| t.key != id) {
        if calc::lookup_tab_names(t, &sources)
            .iter()
            .any(|l| l.key == id)
        {
            out.push(t.name.clone());
        }
    }
    let name = table.name.trim().to_lowercase();
    for (_, tab, grid) in grids {
        for (&(r, c), cell) in &grid.cells {
            if out.len() >= MOST {
                break;
            }
            let named = crate::sheet::lift::tables_named(&cell.input);
            if named.iter().any(|n| n.trim().to_lowercase() == name) {
                out.push(format!("{tab}!{}", crate::sheet::merges::a1_cell(r, c)));
            }
        }
    }
    out.truncate(MOST);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_is_measured_as_json_has_it() {
        let all: String = (0..=0x7fu8).map(char::from).collect();
        for t in [
            "",
            "plain",
            "\"\\\"",
            "é漢😀",
            "\u{1}\u{1f}\n\t\r\u{8}\u{c}",
            all.as_str(),
        ] {
            let json = serde_json::to_string(t).unwrap();
            assert_eq!(super::in_json(t) + 2, json.len(), "{json}");
        }
    }
}
