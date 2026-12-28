//! The running part of a sheet tab's export: its connected tables are streamed one after another,
//! each as the person who exports, then the sheet itself is written around them.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egret_query_api::port::{RowStream, Truncation};
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::run::{engine_stop, open_rows, progress, write_failed, write_stop, JobInput, Stop};
use super::styled::{BookWriter, StyledSheet};
use super::tables::{
    caption, cells_in_place, not_exported, LeftOut, PlacedCell, SheetNames, SheetTable, TableRead,
    Told, MAX_CELLS_IN_PLACE,
};
use super::xlsx::own_sheet_name;
use super::{ExportColumn, Written, XLSX_MAX_DATA_ROWS};
use crate::dto::{self, CellRange};
use crate::routes_workbook::SheetsApiState;

/// What a sheet's file holds, once it is written.
pub(super) struct SheetFile {
    pub file: Written,
    pub truncated: bool,
    /// Rows of tables among `file.rows`.
    pub table_rows: u64,
    /// Notices that only the reading could give.
    pub notices: Vec<dto::ExportWarning>,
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
        cells_in_place(t, name, None, &[], part.cells(), &mut self.placed);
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
            cells_in_place(t, name, Some(read), &[], part.cells(), &mut tally.placed);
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
        }
        let name = caption(&t.name, told);
        cells_in_place(
            t,
            name,
            Some(read),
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
