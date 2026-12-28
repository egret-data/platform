//! The running part of a sheet tab's export: its connected tables are streamed one after another,
//! each as the person who exports, then the sheet itself is written around them. In a CSV, which has
//! one grid, one table may run on below its place.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egret_query_api::port::{RowStream, Truncation};
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::run::{
    self, engine_stop, factory, open_rows, progress, pump, write_failed, write_stop, JobInput, Stop,
};
use super::styled::{BookWriter, StyledSheet};
use super::tables::{
    caption, cells_in_place, first_rows, not_exported, LeftOut, PlacedCell, SheetNames, SheetTable,
    TableRead, Told, MAX_CELLS_IN_PLACE,
};
use super::xlsx::own_sheet_name;
use super::{rules, ExportColumn, Written, XLSX_MAX_DATA_ROWS};
use crate::dto::{self, CellRange, ColumnType, ExportFormat};
use crate::routes_workbook::SheetsApiState;
use crate::sheet::objects::meets;

/// What a sheet's file holds, once it is written.
pub(super) struct SheetFile {
    pub file: Written,
    pub truncated: bool,
    /// Rows of tables among `file.rows`.
    pub table_rows: u64,
    /// Notices that only the reading could give.
    pub notices: Vec<dto::ExportWarning>,
    pub columns: usize,
}

/// The first rows of a table, and what is left to read.
struct Head {
    /// Mapped. More than asked for when there are more; they come in batches.
    rows: Vec<Vec<Value>>,
    /// `None`: `rows` are all there are.
    rest: Option<RowStream>,
    cut: Truncation,
}

/// Start `read` and take rows until there are more than `want`, or no more. At most `max` rows are
/// asked for. `None`: the engine refused the person.
async fn head(
    st: &SheetsApiState,
    input: &JobInput,
    read: &TableRead,
    want: u64,
    max: u64,
) -> Result<Option<Head>, Stop> {
    let started = match open_rows(st, &input.job, &read.query, max).await {
        Ok(s) => s,
        Err(egret_core::Error::Forbidden) => return Ok(None),
        Err(e) => return Err(engine_stop(&e)),
    };
    let mut out = Head {
        rows: Vec::new(),
        rest: None,
        cut: started.truncated,
    };
    let mut stream = started.rows;
    while let Some(batch) = stream.next().await {
        let batch = match batch {
            Ok(b) => b,
            // Nothing of the table is in the file yet.
            Err(egret_core::Error::Forbidden) => return Ok(None),
            Err(e) => return Err(engine_stop(&e)),
        };
        out.rows.extend(batch.iter().map(|r| (read.query.map)(r)));
        if out.rows.len() as u64 > want {
            out.rest = Some(stream);
            break;
        }
    }
    Ok(Some(out))
}

/// For the thread that writes the XLSX file.
enum Msg {
    Table {
        name: String,
        columns: Vec<ExportColumn>,
        widths: Vec<u32>,
    },
    Rows(Vec<Vec<Value>>),
    /// The cells of the tables on the sheet, by row, and how many rows of tables the file has.
    Finish(Vec<PlacedCell>, u64),
}

/// The part of a sheet a file is made of.
#[derive(Clone, Copy)]
pub(super) struct Part {
    pub selection: Option<CellRange>,
    /// Rows of the sheet's own cells.
    pub rows: u64,
    /// The row limit cut them.
    pub cut: bool,
}

impl Part {
    /// The cells tables may fill: what is selected, down to the row limit.
    fn cells(&self) -> Option<CellRange> {
        self.selection.map(|s| CellRange {
            r1: s
                .r0
                .saturating_add(u32::try_from(self.rows.max(1) - 1).unwrap_or(u32::MAX)),
            ..s
        })
    }

    /// Rows of `t` in its place that the file can have, from the first one on.
    fn wanted(&self, t: &SheetTable) -> u64 {
        let first = t.place.r0 + 2;
        let last = self.cells().map_or(t.place.r1, |s| t.place.r1.min(s.r1));
        u64::from((last + 1).saturating_sub(first))
    }
}

/// What the tables have used up so far.
struct Tally {
    /// Rows tables may still have.
    left: u64,
    rows: u64,
    in_place: usize,
    truncated: bool,
    notices: Vec<dto::ExportWarning>,
    placed: Vec<PlacedCell>,
}

impl Tally {
    fn new(cap: u64, part: &Part) -> Self {
        Self {
            left: cap.saturating_sub(part.rows),
            rows: 0,
            in_place: 0,
            truncated: part.cut,
            notices: Vec::new(),
            placed: Vec::new(),
        }
    }

    /// Whether `rows` rows of `columns` columns still fit in memory; they are counted then.
    fn takes(&mut self, rows: usize, columns: usize) -> bool {
        let fits = self.in_place + rows * columns <= MAX_CELLS_IN_PLACE;
        if fits {
            self.in_place += rows * columns;
        }
        fits
    }

    /// Only the name of `t` is left in its place.
    fn refuse(&mut self, t: &SheetTable, part: &Part) {
        self.notices.push(not_exported(&t.name, LeftOut::Forbidden));
        self.name_only(t, part);
    }

    fn name_only(&mut self, t: &SheetTable, part: &Part) {
        let name = t.name.clone();
        cells_in_place(t, name, None, 0, &[], part.cells(), &mut self.placed);
    }
}

/// Columns of `read` that fit the place of `t`.
fn columns_in_place(t: &SheetTable, read: &TableRead) -> usize {
    read.columns
        .len()
        .min((t.place.c1 - t.place.c0 + 1) as usize)
}

/// Write the XLSX file of `sheet` with its `tables` to `path`. Whatever ends it early, the writing
/// thread is done with the file when this returns.
#[allow(clippy::too_many_arguments)]
pub(super) async fn write_book(
    st: &SheetsApiState,
    input: &JobInput,
    sheet: &Arc<StyledSheet>,
    tables: &[SheetTable],
    selection: Option<CellRange>,
    path: &Path,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Result<SheetFile, Stop> {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel(4);
    let mut writer = {
        let (sheet, name) = (sheet.clone(), input.sheet_name.clone());
        let (path, stop) = (path.to_path_buf(), stop.clone());
        tokio::task::spawn_blocking(move || write_messages(&path, &name, &sheet, rx, &stop))
    };
    let part = Part {
        selection,
        rows: sheet.rows,
        cut: sheet.truncated,
    };
    let work = async {
        let mut tally = book_tables(st, input, tables, &part, &tx).await?;
        tally.placed.sort_by_key(|p| p.r);
        let placed = std::mem::take(&mut tally.placed);
        tx.send(Msg::Finish(placed, tally.rows))
            .await
            .map_err(|_| write_failed())?;
        Ok::<_, Stop>(tally)
    };
    let mut told = None;
    let stopped = tokio::select! {
        biased;
        _ = cancel.cancelled() => Stop::Cancelled,
        _ = tokio::time::sleep_until(deadline) => Stop::Timeout,
        r = async {
            told = Some(work.await);
            match &told {
                // The writer waits for messages: it ends when the sender is dropped.
                Some(Err(_)) => None,
                _ => Some((&mut writer).await),
            }
        } => match (r, told.take()) {
            (Some(written), Some(Ok(tally))) => return match written {
                Ok(Ok(Some(file))) => Ok(SheetFile {
                    file,
                    truncated: tally.truncated,
                    table_rows: tally.rows,
                    notices: tally.notices,
                    columns: input.columns.len(),
                }),
                Ok(Err(e)) => Err(write_stop(&e)),
                Ok(Ok(None)) | Err(_) => Err(write_failed()),
            },
            (_, Some(Err(stop))) => stop,
            _ => write_failed(),
        },
    };
    stop.store(true, Ordering::Relaxed);
    drop(tx);
    // The caller deletes the file: the thread must be done with it. Its own error says more than
    // that nobody took the rows.
    match (writer.await, stopped) {
        (Ok(Err(e)), Stop::Failed { .. }) => Err(write_stop(&e)),
        (_, stopped) => Err(stopped),
    }
}

/// Blocking: the XLSX file from the messages. `Ok(None)`: the sender went away, or `stop`.
fn write_messages(
    path: &Path,
    name: &str,
    sheet: &StyledSheet,
    mut rx: mpsc::Receiver<Msg>,
    stop: &AtomicBool,
) -> super::Result<Option<Written>> {
    let mut book = BookWriter::new(path, name)?;
    while let Some(msg) = rx.blocking_recv() {
        match msg {
            Msg::Table {
                name,
                columns,
                widths,
            } => book.table(&name, &columns, &widths)?,
            Msg::Rows(rows) => book.rows(&rows)?,
            Msg::Finish(placed, rows) => return book.finish(sheet, &placed, rows, stop),
        }
    }
    Ok(None)
}

/// Read the tables one after another: what fits its place is placed, and one that is larger goes
/// to the writer as a worksheet with all its rows.
async fn book_tables(
    st: &SheetsApiState,
    input: &JobInput,
    tables: &[SheetTable],
    part: &Part,
    tx: &mpsc::Sender<Msg>,
) -> Result<Tally, Stop> {
    let mut names = SheetNames::new(&own_sheet_name(&input.sheet_name));
    let mut tally = Tally::new(input.cap, part);
    for t in tables {
        let Some(read) = &t.read else {
            tally.name_only(t, part);
            continue;
        };
        let whole = part.selection.is_none();
        let shown_columns = columns_in_place(t, read);
        let wanted = part.wanted(t);
        // A selection has the rows in it, which its own rows are counted with.
        let may = if whole {
            tally.left.min(XLSX_MAX_DATA_ROWS)
        } else {
            wanted
        };
        let mut told = Told {
            shown_columns,
            columns: read.columns.len(),
            latest: read.latest,
            ..Told::default()
        };
        if wanted == 0 || read.columns.is_empty() {
            let name = caption(&t.name, told);
            let on = part.cells();
            cells_in_place(
                t,
                name,
                Some(read),
                shown_columns,
                &[],
                on,
                &mut tally.placed,
            );
            continue;
        }
        // One row past what may leave tells a full table from a cut one.
        let max = if whole { may + 1 } else { may };
        let Some(mut first) = head(st, input, read, wanted.min(may), max).await? else {
            tally.refuse(t, part);
            continue;
        };
        let longer = first.rows.len() as u64 > wanted || first.rest.is_some();
        let over = first.rows.len() as u64 > may;
        first
            .rows
            .truncate(usize::try_from(may).unwrap_or(usize::MAX));
        told.rows = first.rows.len() as u64;
        told.cut = whole && over;
        let mut shown = first.rows.len().min(wanted as usize);
        let fits = tally.takes(shown, shown_columns);
        if !fits {
            shown = 0;
        }
        let wider = shown_columns < read.columns.len();
        let mut in_place: Vec<Vec<Value>> = first.rows[..shown].to_vec();
        in_place.iter_mut().for_each(|r| r.truncate(shown_columns));
        let mut worksheet = None;
        if whole && told.rows > 0 && (longer && told.rows > wanted || wider || !fits) {
            let name = names.take(&t.name);
            send(
                tx,
                Msg::Table {
                    name: name.clone(),
                    columns: read.columns.clone(),
                    widths: read.widths.clone(),
                },
            )
            .await?;
            worksheet = Some(name);
            let before = tally.rows;
            send(tx, Msg::Rows(std::mem::take(&mut first.rows))).await?;
            progress(st, input.job.id, before, before + told.rows).await?;
            if let Some(mut rest) = first.rest.take().filter(|_| !told.cut) {
                while let Some(batch) = rest.next().await {
                    let batch = batch.map_err(|e| engine_stop(&e))?;
                    let room = usize::try_from(may - told.rows).unwrap_or(usize::MAX);
                    told.cut = batch.len() > room;
                    let take = batch.len().min(room);
                    let rows: Vec<_> = batch[..take].iter().map(|r| (read.query.map)(r)).collect();
                    if !rows.is_empty() {
                        send(tx, Msg::Rows(rows)).await?;
                    }
                    let before = tally.rows + told.rows;
                    told.rows += take as u64;
                    progress(st, input.job.id, before, before + take as u64).await?;
                    if told.cut {
                        break;
                    }
                }
            }
        }
        // Dropping the rest stops the engine's query.
        drop(first.rest);
        told.cut |= whole && first.cut.is_truncated();
        told.shown = shown as u64;
        told.worksheet = worksheet.as_deref();
        if whole {
            tally.left -= told.rows;
            tally.rows += told.rows;
            tally.truncated |= told.cut;
        } else if !fits {
            told.partial = true;
            tally.notices.push(first_rows(&t.name, 0, None));
        }
        let name = caption(&t.name, told);
        cells_in_place(
            t,
            name,
            Some(read),
            shown_columns,
            &in_place,
            part.cells(),
            &mut tally.placed,
        );
    }
    Ok(tally)
}

async fn send(tx: &mpsc::Sender<Msg>, msg: Msg) -> Result<(), Stop> {
    tx.send(msg).await.map_err(|_| write_failed())
}

// ── CSV ─────────────────────────────────────────────────────────────────────

/// A filled cell of a CSV file: its row and column from the file's first cell on.
#[derive(Debug, Clone, PartialEq)]
pub struct LineCell {
    pub r: u32,
    pub c: u32,
    pub v: Value,
    pub ty: ColumnType,
}

/// The sheet's own part of a CSV file.
#[derive(Clone, Copy)]
pub(super) struct Lines<'a> {
    /// By row, then column.
    pub cells: &'a [LineCell],
    pub rows: u64,
    pub width: usize,
    /// Where its pivots stand: one without a result to show has no cell.
    pub pivots: &'a [CellRange],
    pub selection: Option<CellRange>,
}

impl Lines<'_> {
    /// Whether a cell of the sheet, a pivot or a table other than `t` is in one of `cells`.
    fn filled(&self, tables: &[SheetTable], t: &SheetTable, cells: &CellRange) -> bool {
        self.cells.iter().any(|x| rules::holds(cells, (x.r, x.c)))
            || self.pivots.iter().any(|p| meets(p, cells))
            || tables
                .iter()
                .any(|o| o.place != t.place && meets(&o.place, cells))
    }

    /// Whether `t` can run on: the file is the whole sheet and nothing stands below the table.
    fn free_below(&self, tables: &[SheetTable], t: &SheetTable) -> bool {
        let below = CellRange {
            r0: t.place.r1.saturating_add(1),
            r1: u32::MAX,
            ..t.place
        };
        self.selection.is_none() && !self.filled(tables, t, &below)
    }

    /// The columns of `t` in the file: those of its place, or all when nothing is beside its rows,
    /// which run on (`long`) or end with its place.
    fn columns(
        &self,
        tables: &[SheetTable],
        t: &SheetTable,
        read: &TableRead,
        long: bool,
    ) -> usize {
        let fit = columns_in_place(t, read);
        let beside = CellRange {
            c0: t.place.c1.saturating_add(1),
            c1: u32::MAX,
            r0: t.place.r0,
            r1: if long { u32::MAX } else { t.place.r1 },
        };
        let all = fit == read.columns.len()
            || self.selection.is_none() && !self.filled(tables, t, &beside);
        if all {
            read.columns.len()
        } else {
            fit
        }
    }
}

/// A table that runs on below its place.
struct RunOn<'a> {
    name: &'a str,
    read: &'a TableRead,
    head: Head,
    /// Where its first row goes.
    r: u32,
    c: u32,
    columns: usize,
    /// Rows it may have.
    may: u64,
}

/// Write the CSV file of a sheet with its `tables` to `path`.
pub(super) async fn write_lines(
    st: &SheetsApiState,
    input: &JobInput,
    own: Lines<'_>,
    tables: &[SheetTable],
    path: &Path,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Result<SheetFile, Stop> {
    let take = own.rows.min(input.cap);
    let part = Part {
        selection: own.selection,
        rows: take,
        cut: own.rows > take,
    };
    let read = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Stop::Cancelled),
        r = tokio::time::timeout_at(deadline, line_tables(st, input, own, tables, &part)) => {
            r.unwrap_or(Err(Stop::Timeout))
        }
    };
    let (mut tally, run_on) = read?;
    let (r0, c0) = own.selection.map_or((0, 0), |s| (s.r0, s.c0));
    let placed = std::mem::take(&mut tally.placed)
        .into_iter()
        .map(|p| LineCell {
            r: p.r - r0,
            c: p.c - c0,
            v: p.v,
            ty: p.ty,
        });
    let kept = own.cells.iter().filter(|c| u64::from(c.r) < take).cloned();
    let mut cells: Vec<LineCell> = kept.chain(placed).collect();
    cells.sort_by_key(|x| (x.r, x.c));
    let end = cells.last().map_or(0, |x| u64::from(x.r) + 1).max(take);
    let last_column = cells.iter().map(|x| x.c as usize + 1).max().unwrap_or(0);
    let run_columns = run_on.as_ref().map_or(0, |r| r.c as usize + r.columns);
    let narrow = run_on.as_ref().and_then(|r| {
        let all = r.read.columns.len();
        (r.columns < all).then(|| (r.name.to_string(), (r.columns, all)))
    });
    let width = own.width.max(last_column).max(run_columns);
    let columns = crate::routes_export::letter_columns(c0..c0 + width as u32);
    let make = factory(ExportFormat::Csv, String::new());
    let lines = LineCells {
        cells: cells.into_iter().peekable(),
        width,
    };
    let send = |tx: mpsc::Sender<run::Msg>| async move {
        let ran = send_lines(st, input, lines, end, run_on, &tx).await?;
        tx.send(run::Msg::Finish)
            .await
            .map_err(|_| write_failed())?;
        Ok(ran)
    };
    let ((ran, cut), mut file) = pump(make, columns, path, deadline, cancel, send).await?;
    if let Some((name, of)) = narrow {
        tally.notices.push(first_rows(&name, ran, Some(of)));
    }
    let table_rows = tally.rows + ran;
    file.rows = take + table_rows;
    Ok(SheetFile {
        file,
        truncated: tally.truncated || cut,
        table_rows,
        notices: tally.notices,
        columns: width,
    })
}

/// What reading the first rows of a table found.
enum Found {
    Refused,
    First(First),
}

/// The first rows of a table, as much of them as its place shows.
#[derive(Default)]
struct First {
    /// Empty when they do not fit in memory with those of the tables read before it.
    rows: Vec<Vec<Value>>,
    fits: bool,
    /// How many there are, also when they do not fit.
    there: u64,
    /// The table has more than its place holds.
    more: bool,
}

impl First {
    /// Of `rows` those of `t` in its place, cut to their first `columns`, when `tally` has room for
    /// them. What is cut off is given back: up to 500 wide rows of 50 tables would add up.
    fn of(mut rows: Vec<Vec<Value>>, wanted: u64, columns: usize, tally: &mut Tally) -> Self {
        rows.truncate(usize::try_from(wanted).unwrap_or(usize::MAX));
        let there = rows.len() as u64;
        let fits = tally.takes(rows.len(), columns);
        if fits {
            for r in &mut rows {
                r.truncate(columns);
                r.shrink_to_fit();
            }
            rows.shrink_to_fit();
        } else {
            rows = Vec::new();
        }
        Self {
            rows,
            fits,
            there,
            more: false,
        }
    }
}

/// Read the first rows of every table and place them. The one that runs on is left open: when it
/// is the only one longer than its place, and nothing stands below it.
///
/// The first rows of all tables count before the rest of the one that runs on, so the row limit
/// cuts that one and no small table goes missing for it. Each table is cut and counted as soon as it
/// is read: when their cells are too many, those read last have no rows.
async fn line_tables<'a>(
    st: &SheetsApiState,
    input: &JobInput,
    own: Lines<'_>,
    tables: &'a [SheetTable],
    part: &Part,
) -> Result<(Tally, Option<RunOn<'a>>), Stop> {
    let whole = own.selection.is_none();
    let mut tally = Tally::new(input.cap, part);
    let free: Vec<bool> = tables.iter().map(|t| own.free_below(tables, t)).collect();
    // Those that cannot run on first: a query is left open only for one that may.
    let mut order: Vec<usize> = (0..tables.len()).collect();
    order.sort_by_key(|&i| free[i]);
    let mut found: Vec<Option<Found>> = tables.iter().map(|_| None).collect();
    let mut open: Option<(usize, Head)> = None;
    let mut longer = 0;
    for i in order {
        let t = &tables[i];
        let Some(read) = &t.read else { continue };
        let wanted = part.wanted(t);
        if wanted == 0 || read.columns.is_empty() {
            found[i] = Some(Found::First(First {
                fits: true,
                ..First::default()
            }));
            continue;
        }
        let max = match (whole, free[i]) {
            (true, true) => tally.left + 1,
            (true, false) => wanted + 1,
            (false, _) => wanted,
        };
        let Some(head) = head(st, input, read, wanted.min(max - 1), max).await? else {
            found[i] = Some(Found::Refused);
            continue;
        };
        let more = head.rows.len() as u64 > wanted || head.rest.is_some();
        longer += usize::from(more);
        if more && free[i] && longer == 1 {
            open = Some((i, head));
            continue;
        }
        let mut in_place = |i: usize, head: Head, more: bool| {
            let t = &tables[i];
            let columns = t
                .read
                .as_ref()
                .map_or(0, |read| own.columns(tables, t, read, false));
            let first = First::of(head.rows, part.wanted(t), columns, &mut tally);
            Some(Found::First(First { more, ..first }))
        };
        // Two are longer than their place: neither runs on.
        if let Some((o, head)) = open.take_if(|_| longer > 1) {
            found[o] = in_place(o, head, true);
        }
        found[i] = in_place(i, head, more);
    }
    for (t, found) in tables.iter().zip(found) {
        let Some(read) = &t.read else {
            tally.name_only(t, part);
            continue;
        };
        let First {
            mut rows,
            fits,
            there,
            more,
        } = match found {
            Some(Found::First(first)) => first,
            Some(Found::Refused) => {
                tally.refuse(t, part);
                continue;
            }
            // It runs on.
            None => continue,
        };
        let columns = own.columns(tables, t, read, false);
        let cut = whole && tally.left < there;
        if cut {
            rows.truncate(usize::try_from(tally.left).unwrap_or(usize::MAX));
        }
        let shown = rows.len();
        let narrow = whole && columns < read.columns.len();
        let partial = whole && more || !fits || narrow;
        let told = Told {
            shown: shown as u64,
            rows: if fits { shown as u64 } else { there },
            shown_columns: if narrow && !more && fits {
                columns
            } else {
                read.columns.len()
            },
            columns: read.columns.len(),
            cut: cut && fits,
            partial,
            worksheet: None,
            latest: read.latest,
        };
        if partial {
            let of = (narrow && !more && fits).then_some((columns, read.columns.len()));
            tally.notices.push(first_rows(&t.name, shown as u64, of));
        }
        if whole {
            tally.left -= shown as u64;
            tally.rows += shown as u64;
            tally.truncated |= cut;
        }
        let name = caption(&t.name, told);
        let on = part.cells();
        cells_in_place(t, name, Some(read), columns, &rows, on, &mut tally.placed);
    }
    let Some((i, head)) = open else {
        return Ok((tally, None));
    };
    let t = &tables[i];
    let read = t.read.as_ref().expect("only a table that is read is open");
    let columns = own.columns(tables, t, read, true);
    let narrow = columns < read.columns.len();
    let told = Told {
        shown_columns: columns,
        columns: read.columns.len(),
        partial: narrow,
        latest: read.latest,
        ..Told::default()
    };
    let name = caption(&t.name, told);
    cells_in_place(t, name, Some(read), columns, &[], None, &mut tally.placed);
    let run_on = RunOn {
        name: &t.name,
        read,
        head,
        r: t.place.r0 + 2,
        c: t.place.c0,
        columns,
        may: tally.left,
    };
    Ok((tally, Some(run_on)))
}

/// The lines of the file from its filled cells.
struct LineCells {
    cells: std::iter::Peekable<std::vec::IntoIter<LineCell>>,
    width: usize,
}

impl LineCells {
    fn lines(&mut self, from: u64, to: u64) -> Vec<Vec<(Value, ColumnType)>> {
        let blank = vec![(Value::Null, ColumnType::S); self.width];
        let mut out = vec![blank; (to - from) as usize];
        while let Some(x) = self.cells.next_if(|x| u64::from(x.r) < to) {
            out[(u64::from(x.r) - from) as usize][x.c as usize] = (x.v, x.ty);
        }
        out
    }
}

/// Send the lines down to `end` and further with the table that runs on. Returns how many rows
/// that one has, and whether the row limit cut it.
async fn send_lines(
    st: &SheetsApiState,
    input: &JobInput,
    mut lines: LineCells,
    end: u64,
    run_on: Option<RunOn<'_>>,
    tx: &mpsc::Sender<run::Msg>,
) -> Result<(u64, bool), Stop> {
    let job = input.job.id;
    // About 64k cells per batch, whatever the width.
    let step = (run::SHEET_BATCH_CELLS / lines.width.max(1)).max(1);
    let mut at = 0u64;
    let send = |batch| async move {
        let sent = tx.send(run::Msg::Cells(batch)).await;
        sent.map_err(|_| write_failed())
    };
    let first = run_on.as_ref().map_or(end, |t| u64::from(t.r));
    while at < first {
        let to = (at + step as u64).min(first);
        send(lines.lines(at, to)).await?;
        progress(st, job, at, to).await?;
        at = to;
    }
    let (mut ran, mut cut) = (0u64, false);
    if let Some(mut t) = run_on {
        let mut batch = std::mem::take(&mut t.head.rows);
        loop {
            let room = usize::try_from(t.may - ran).unwrap_or(usize::MAX);
            cut = batch.len() > room;
            batch.truncate(room);
            ran += batch.len() as u64;
            let mut rows = batch.into_iter().peekable();
            while rows.peek().is_some() {
                let some: Vec<Vec<Value>> = rows.by_ref().take(step).collect();
                let to = at + some.len() as u64;
                let mut out = lines.lines(at, to);
                for (line, row) in out.iter_mut().zip(some) {
                    let there = line[t.c as usize..].iter_mut();
                    let cells = row.into_iter().zip(&t.read.columns).take(t.columns);
                    for (cell, (v, col)) in there.zip(cells) {
                        *cell = (v, col.ty);
                    }
                }
                send(out).await?;
                progress(st, job, at, to).await?;
                at = to;
            }
            let Some(rest) = t.head.rest.as_mut().filter(|_| !cut) else {
                break;
            };
            let Some(next) = rest.next().await else { break };
            let next = next.map_err(|e| engine_stop(&e))?;
            batch = next.iter().map(|r| (t.read.query.map)(r)).collect();
        }
        cut |= t.head.cut.is_truncated();
        // Dropping the table here stops the engine's query.
    }
    while at < end {
        let to = (at + step as u64).min(end);
        send(lines.lines(at, to)).await?;
        progress(st, job, at, to).await?;
        at = to;
    }
    Ok((ran, cut))
}
