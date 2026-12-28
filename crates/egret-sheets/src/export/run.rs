//! The export job runner (spec 2026-12-23-r5-sheets-s4-design.md §6.2): rows from the engine
//! stream (data tabs), the evaluated sheet model (sheet tabs) or the flat viz result
//! (pivot/chart tabs) go through a B8 writer on a blocking thread into a local file, which is
//! uploaded to the object store and then removed.
//!
//! The local file never outlives the job: a writer error, a failed `finish` (the XLSX `save`),
//! a cancel, a timeout or an upload error all delete it (QA S4 on B8, note a), and the object is
//! deleted too unless the job ends `done`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egret_core::WorkspaceContext;
use egret_query_api::port::StreamStart;
use egret_query_api::{ExecFailure, ExecFailureKind, Limits};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::job::{self, JobRow, PROGRESS_EVERY, TIMEOUT_MESSAGE};
use super::sheet_run::{self, LineCell, Lines, SheetFile};
use super::styled::{formats_not_in_csv, rules_not_exported, StyledSheet};
use super::tables::{RowQuery, SheetTable};
use super::{
    csv_writer, xlsx_writer, ExportColumn, ExportWarning, TableWriter, WriteError, Written,
};
use crate::dto::{CellRange, ColumnType, ExportFormat};
use crate::routes_workbook::SheetsApiState;

/// Maps one engine row (source columns, then the calc triples) to the exported cells.
pub type RowMap = Arc<dyn Fn(&[Value]) -> Vec<Value> + Send + Sync>;

/// Where a job's rows come from.
pub enum ExportPlan {
    /// A data tab: the compiled SQL of the tab at the session's pins (filters, total sort order,
    /// calc columns), run as the viewer through the streaming port.
    Data {
        query: RowQuery,
        /// Conditional formatting rules of the table, which no file has.
        rules: u64,
    },
    /// A sheet tab as CSV: the viewer's evaluated values of the range and its connected tables.
    /// Only the filled cells are kept (relative to the range, sorted by row then column); the
    /// rows, blank ones included, are built a chunk at a time while writing, so memory follows
    /// the filled cells and the row limit, never the size of the rectangle.
    Sheet {
        cells: Vec<LineCell>,
        /// Rows and columns of the sheet's own cells, or of the selection.
        n_rows: u64,
        width: usize,
        tables: Vec<SheetTable>,
        /// Where its pivots stand.
        pivots: Vec<CellRange>,
        selection: Option<CellRange>,
        /// The range has formats, which a CSV cannot hold.
        formatted: bool,
        /// Rules and alternating colours on the range, which no file has.
        rules: u64,
    },
    /// A sheet tab as XLSX, formats and addresses kept (G7b B7), with its connected tables. The row
    /// cap is already applied to the sheet's own rows.
    Styled {
        sheet: Arc<StyledSheet>,
        tables: Vec<SheetTable>,
        selection: Option<CellRange>,
    },
    /// A pivot or chart tab: the flat viz result, rollup rows labelled "Total".
    Viz {
        rows: Vec<Vec<Value>>,
        truncated: bool,
    },
}

impl ExportPlan {
    /// The connected tables of a sheet tab; `None` when it has none on the exported part.
    fn tables(&self) -> Option<&[SheetTable]> {
        match self {
            Self::Styled { tables, .. } | Self::Sheet { tables, .. } if !tables.is_empty() => {
                Some(tables)
            }
            _ => None,
        }
    }
}

/// Cells a sheet export builds per batch of rows.
pub(super) const SHEET_BATCH_CELLS: usize = 65_536;

/// What the audit row says about the export (never a value or the file name).
#[derive(Debug, Clone)]
pub struct AuditInfo {
    pub ctx: WorkspaceContext,
    pub version: i64,
    pub tab: String,
    pub kind: &'static str,
    pub scope: &'static str,
}

/// Everything a job needs once the route has checked rights and built the plan.
pub struct JobInput {
    pub job: JobRow,
    pub columns: Vec<ExportColumn>,
    pub plan: ExportPlan,
    /// `min(export_max_rows, 1_048_575 for xlsx)`.
    pub cap: u64,
    pub sheet_name: String,
    pub audit: AuditInfo,
    /// Known before the file is written: pivots without a result.
    pub notices: Vec<crate::dto::ExportWarning>,
}

/// The warning of a job stopped at the row cap (spec §6.2), with the cap that applied.
pub fn truncation_message(cap: u64) -> String {
    format!(
        "Only the first {} rows were exported (workspace limit)",
        thousands(cap)
    )
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Why a job did not end `done`.
#[derive(Debug)]
pub(super) enum Stop {
    Cancelled,
    Timeout,
    Failed { code: &'static str, message: String },
}

const ENGINE_MESSAGE: &str = "The query engine could not read this tab. Try again later.";
const WRITE_MESSAGE: &str = "The file could not be written. Try again.";
const STORE_MESSAGE: &str = "The file could not be saved for download. Try again later.";

pub(super) fn engine_stop(e: &egret_core::Error) -> Stop {
    // Engine words never reach the job's error: only a typed timeout is told apart.
    if ExecFailure::kind_of(e) == Some(ExecFailureKind::Timeout) {
        return Stop::Timeout;
    }
    if matches!(e, egret_core::Error::Forbidden) {
        return Stop::Failed {
            code: "source_forbidden",
            message: "You no longer have access to the source of this tab.".into(),
        };
    }
    Stop::Failed {
        code: "engine_error",
        message: ENGINE_MESSAGE.into(),
    }
}

pub(super) fn write_stop(e: &WriteError) -> Stop {
    match e {
        WriteError::Source(e) => engine_stop(e),
        WriteError::TooManyColumns { .. } => Stop::Failed {
            code: "export_too_wide",
            // The sentence names counts only.
            message: format!("{e}."),
        },
        _ => Stop::Failed {
            code: "export_failed",
            message: WRITE_MESSAGE.into(),
        },
    }
}

/// A batch for the writer thread, or the end of the rows.
pub(crate) enum Msg {
    Rows(Vec<Vec<Value>>),
    /// The lines of a sheet, each cell with its type.
    Cells(Vec<Vec<(Value, ColumnType)>>),
    Finish,
}

pub(crate) type Factory =
    Box<dyn FnOnce(&Path) -> super::Result<Box<dyn TableWriter>> + Send + 'static>;

/// The writer for `format` at `path`: a new file (never an existing one).
pub(crate) fn factory(format: ExportFormat, sheet_name: String) -> Factory {
    match format {
        ExportFormat::Csv => Box::new(|p: &Path| {
            let f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(p)?;
            Ok(csv_writer(f))
        }),
        ExportFormat::Xlsx => Box::new(move |p: &Path| xlsx_writer(p, &sheet_name)),
    }
}

/// Blocking: write the header and every batch to `path`, then finish on [`Msg::Finish`].
/// `Ok(None)` = the sender went away without `Finish` (cancel, timeout, an engine error).
/// Anything but `Ok(Some(..))` deletes the file at `path`, whatever was written of it.
pub(crate) fn write_file(
    path: &Path,
    factory: Factory,
    cols: &[ExportColumn],
    mut rx: mpsc::Receiver<Msg>,
) -> super::Result<Option<Written>> {
    let out = (|| {
        let mut w = factory(path)?;
        w.header(cols)?;
        loop {
            match rx.blocking_recv() {
                Some(Msg::Rows(batch)) => w.rows(&batch)?,
                Some(Msg::Cells(batch)) => w.cells(&batch)?,
                Some(Msg::Finish) => {
                    let (rows, warnings) = (w.rows_written(), w.warnings());
                    return Ok(Some(Written {
                        rows,
                        bytes: w.finish()?,
                        warnings,
                    }));
                }
                None => return Ok(None),
            }
        }
    })();
    if !matches!(out, Ok(Some(_))) {
        // The writer is dropped by now: remove what it left (a partial CSV or XLSX).
        remove_quietly(path);
    }
    out
}

fn remove_quietly(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(error = %e, "sheets export: removing a local export file failed");
        }
    }
}

/// Stream `query` as the person who exports, at most `max_rows` rows.
pub(super) async fn open_rows(
    st: &SheetsApiState,
    job: &JobRow,
    query: &RowQuery,
    max_rows: u64,
) -> egret_core::Result<StreamStart> {
    st.exec
        .execute_stream_as(
            job.workspace_id,
            query.database_id,
            egret_core::UserId(job.created_by),
            &query.sql,
            &query.params,
            Limits {
                max_rows: usize::try_from(max_rows).unwrap_or(usize::MAX),
                timeout: st.sheets.exports.timeout,
            },
        )
        .await
}

/// Send rows `from` the plan to the writer; returns `(rows, truncated)`.
async fn produce(
    st: &SheetsApiState,
    input: &JobInput,
    tx: &mpsc::Sender<Msg>,
) -> Result<(u64, bool), Stop> {
    let job = &input.job;
    let cap = input.cap;
    let mut written = 0u64;
    let send = |batch: Vec<Vec<Value>>| {
        let tx = tx.clone();
        async move {
            tx.send(Msg::Rows(batch)).await.map_err(|_| Stop::Failed {
                code: "export_failed",
                message: WRITE_MESSAGE.into(),
            })
        }
    };
    let truncated = match &input.plan {
        ExportPlan::Data { query, .. } => {
            // One row past the cap tells a full result from a cut one.
            let start = open_rows(st, job, query, cap.saturating_add(1))
                .await
                .map_err(|e| engine_stop(&e))?;
            let mut rows = start.rows;
            let mut over = false;
            while let Some(batch) = rows.next().await {
                let batch = batch.map_err(|e| engine_stop(&e))?;
                if batch.is_empty() {
                    continue;
                }
                let room = usize::try_from(cap - written).unwrap_or(usize::MAX);
                let take = batch.len().min(room);
                let mapped: Vec<Vec<Value>> =
                    batch[..take].iter().map(|r| (query.map)(r)).collect();
                send(mapped).await?;
                let before = written;
                written += take as u64;
                progress(st, job.id, before, written).await?;
                if batch.len() > room {
                    over = true;
                    break;
                }
            }
            // Dropping the stream here (early on `over`) stops the engine query.
            let port_cut = !over && start.truncated.is_truncated();
            drop(rows);
            over || port_cut
        }
        ExportPlan::Styled { .. } | ExportPlan::Sheet { .. } => {
            unreachable!("written by `sheet_run`")
        }
        ExportPlan::Viz { rows, .. } => {
            let take = rows.len().min(usize::try_from(cap).unwrap_or(usize::MAX));
            for chunk in rows[..take].chunks(PROGRESS_EVERY as usize) {
                send(chunk.to_vec()).await?;
                let before = written;
                written += chunk.len() as u64;
                progress(st, job.id, before, written).await?;
            }
            let viz_cut = matches!(
                &input.plan,
                ExportPlan::Viz {
                    truncated: true,
                    ..
                }
            );
            rows.len() > take || viz_cut
        }
    };
    tx.send(Msg::Finish).await.map_err(|_| Stop::Failed {
        code: "export_failed",
        message: WRITE_MESSAGE.into(),
    })?;
    Ok((written, truncated))
}

/// Save `rows_written` each time it crosses a multiple of [`PROGRESS_EVERY`]; a job cancelled
/// from another process stops here.
pub(super) async fn progress(
    st: &SheetsApiState,
    id: Uuid,
    before: u64,
    now: u64,
) -> Result<(), Stop> {
    if now / PROGRESS_EVERY > before / PROGRESS_EVERY {
        match job::save_progress(&st.db, id, now).await {
            Ok(true) => {}
            Ok(false) => return Err(Stop::Cancelled),
            Err(e) => {
                tracing::warn!(error = %e, "sheets export: saving progress failed");
            }
        }
    }
    Ok(())
}

/// Run one job to its end state. Spawned by the route; never panics the server on an error.
pub async fn run_job(st: SheetsApiState, input: JobInput, cancel: CancellationToken) {
    let svc = st.sheets.exports.clone();
    let id = input.job.id;
    let ext = job::format_str(input.job.format());
    let path: PathBuf = svc.temp_dir.join(format!("egret-sheets-export-{id}.{ext}"));
    let uri = svc.object_uri(input.job.workspace_id, id);
    let outcome = match job::mark_running(&st.db, id).await {
        Ok(true) => run_marked(&st, &input, &path, &uri, &cancel).await,
        Ok(false) => Err(Stop::Cancelled),
        Err(e) => {
            tracing::warn!(error = %e, "sheets export: starting a job failed");
            Err(Stop::Failed {
                code: "export_failed",
                message: WRITE_MESSAGE.into(),
            })
        }
    };
    remove_quietly(&path);
    let storage = svc.storage().cloned();
    let delete_object = || async {
        if let Some(s) = &storage {
            let _ = s.delete(&uri).await;
        }
    };
    match outcome {
        Ok(SheetFile {
            file,
            truncated,
            table_rows,
            notices,
            columns,
        }) => {
            let Written { rows, bytes, .. } = file;
            let mut warnings = input.notices.clone();
            warnings.extend(notices);
            warnings.extend(file.warnings.iter().map(ExportWarning::dto));
            match job::mark_done(&st.db, id, rows, truncated, &uri, bytes, &warnings).await {
                Ok(true) => {
                    let a = &input.audit;
                    let mut detail = json!({
                        "tab": a.tab,
                        "kind": a.kind,
                        "format": ext,
                        "scope": a.scope,
                        "rows": rows,
                        "columns": columns,
                        "truncated": truncated,
                        "bytes": bytes,
                        "job": id,
                    });
                    if let Some(tables) = input.plan.tables() {
                        let read = tables.iter().filter(|t| t.read.is_some()).count();
                        detail["tables"] = json!(read);
                        detail["table_rows"] = json!(table_rows);
                    }
                    crate::audit::emit(
                        &st.audit,
                        &a.ctx,
                        crate::audit::EXPORT,
                        input.job.workbook_id,
                        a.version,
                        detail,
                    );
                }
                // Cancelled while uploading: the file goes.
                Ok(false) => delete_object().await,
                Err(e) => {
                    tracing::warn!(error = %e, "sheets export: finishing a job failed");
                    delete_object().await;
                    let _ = job::mark_failed(&st.db, id, "export_failed", WRITE_MESSAGE).await;
                }
            }
        }
        Err(stop) => {
            delete_object().await;
            match stop {
                Stop::Cancelled => {
                    let _ = job::mark_cancelled(&st.db, id).await;
                }
                Stop::Timeout => {
                    let _ = job::mark_failed(&st.db, id, "export_timeout", TIMEOUT_MESSAGE).await;
                }
                Stop::Failed { code, message } => {
                    let _ = job::mark_failed(&st.db, id, code, &message).await;
                }
            }
        }
    }
    svc.untrack(id);
}

/// The running part: write, then upload. Cancel races both, and both share one
/// [`ExportService::timeout`](super::job::ExportService) budget, so a stuck upload ends the job
/// as `export_timeout` within the timeout too, not only through the stale sweep.
async fn run_marked(
    st: &SheetsApiState,
    input: &JobInput,
    path: &Path,
    uri: &str,
    cancel: &CancellationToken,
) -> Result<SheetFile, Stop> {
    let svc = &st.sheets.exports;
    let deadline = tokio::time::Instant::now() + svc.timeout;
    let storage = svc.storage().cloned().ok_or(Stop::Failed {
        code: "export_unavailable",
        message: STORE_MESSAGE.into(),
    })?;
    let mut out = match &input.plan {
        ExportPlan::Styled {
            sheet,
            tables,
            selection,
        } => {
            let sel = *selection;
            sheet_run::write_book(st, input, sheet, tables, sel, path, deadline, cancel).await?
        }
        ExportPlan::Sheet {
            cells,
            n_rows,
            width,
            tables,
            pivots,
            selection,
            ..
        } => {
            let own = Lines {
                cells,
                rows: *n_rows,
                width: *width,
                pivots,
                selection: *selection,
            };
            sheet_run::write_lines(st, input, own, tables, path, deadline, cancel).await?
        }
        _ => {
            let (truncated, file) = write_rows(st, input, path, deadline, cancel).await?;
            SheetFile {
                columns: input.columns.len(),
                file,
                truncated,
                table_rows: 0,
                notices: Vec::new(),
            }
        }
    };
    let file = &mut out.file;
    if let ExportPlan::Sheet {
        formatted: true, ..
    } = input.plan
    {
        file.warnings.push(formats_not_in_csv());
    }
    if let ExportPlan::Sheet { rules, .. } | ExportPlan::Data { rules, .. } = input.plan {
        file.warnings.extend(rules_not_exported(rules));
    }
    if cancel.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    let upload = async {
        let mut f = tokio::fs::File::open(path)
            .await
            .map_err(|_| write_failed())?;
        storage
            .put_stream(uri, &mut f, Some(file.bytes))
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "sheets export: uploading a file failed");
                Stop::Failed {
                    code: "export_unavailable",
                    message: STORE_MESSAGE.into(),
                }
            })
    };
    let uploaded = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Stop::Cancelled),
        r = tokio::time::timeout_at(deadline, upload) => r.unwrap_or(Err(Stop::Timeout)),
    };
    uploaded.map(|_| out)
}

pub(super) fn write_failed() -> Stop {
    Stop::Failed {
        code: "export_failed",
        message: WRITE_MESSAGE.into(),
    }
}

/// Stream the plan's rows through the format's writer.
async fn write_rows(
    st: &SheetsApiState,
    input: &JobInput,
    path: &Path,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Result<(bool, Written), Stop> {
    let make = factory(input.job.format(), input.sheet_name.clone());
    let cols = input.columns.clone();
    let work = |tx| async move { produce(st, input, &tx).await };
    let ((rows, truncated), file) = pump(make, cols, path, deadline, cancel, work).await?;
    debug_assert_eq!(file.rows, rows);
    Ok((truncated, file))
}

/// Write the file of `make` at `path` from the messages `work` sends. Whatever ends it early, the
/// writing thread is done with the file when this returns.
pub(super) async fn pump<T, F: std::future::Future<Output = Result<T, Stop>>>(
    make: Factory,
    cols: Vec<ExportColumn>,
    path: &Path,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
    work: impl FnOnce(mpsc::Sender<Msg>) -> F,
) -> Result<(T, Written), Stop> {
    let (tx, rx) = mpsc::channel::<Msg>(4);
    let writer_path = path.to_path_buf();
    let writer = tokio::task::spawn_blocking(move || write_file(&writer_path, make, &cols, rx));
    let produced = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Stop::Cancelled),
        r = tokio::time::timeout_at(deadline, work(tx)) => r.unwrap_or(Err(Stop::Timeout)),
    };
    // The sender is gone either way: the thread finishes or deletes its partial file.
    let written = writer.await;
    let produced = produced?;
    match written {
        Ok(Ok(Some(file))) => Ok((produced, file)),
        Ok(Err(e)) => Err(write_stop(&e)),
        Ok(Ok(None)) | Err(_) => Err(write_failed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols() -> Vec<ExportColumn> {
        vec![ExportColumn {
            label: "a".into(),
            ty: ColumnType::S,
            format: None,
        }]
    }

    /// Writes real bytes on every call, then fails in `finish` (an XLSX `save` that breaks).
    struct BreaksOnFinish(std::fs::File);
    impl TableWriter for BreaksOnFinish {
        fn header(&mut self, _cols: &[ExportColumn]) -> super::super::Result<()> {
            use std::io::Write;
            self.0.write_all(b"a\r\n")?;
            Ok(())
        }
        fn rows(&mut self, rows: &[Vec<Value>]) -> super::super::Result<()> {
            use std::io::Write;
            for _ in rows {
                self.0.write_all(b"x\r\n")?;
            }
            Ok(())
        }
        fn rows_written(&self) -> u64 {
            0
        }
        fn warnings(&self) -> Vec<ExportWarning> {
            Vec::new()
        }
        fn finish(self: Box<Self>) -> super::super::Result<u64> {
            Err(WriteError::Xlsx("save failed".into()))
        }
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("egret-b9-{name}-{}", Uuid::new_v4()))
    }

    #[test]
    fn a_failed_finish_deletes_the_partial_file() {
        let path = tmp("finish");
        let (tx, rx) = mpsc::channel(4);
        tx.try_send(Msg::Rows(vec![vec![json!("x")]])).unwrap();
        tx.try_send(Msg::Finish).unwrap();
        let f: Factory = Box::new(|p: &Path| {
            Ok(Box::new(BreaksOnFinish(std::fs::File::create(p)?)) as Box<dyn TableWriter>)
        });
        let out = write_file(&path, f, &cols(), rx);
        assert!(matches!(out, Err(WriteError::Xlsx(_))), "{out:?}");
        assert!(!path.exists(), "the partial file must be deleted");
    }

    #[test]
    fn a_sender_gone_without_finish_deletes_the_partial_file() {
        let path = tmp("abort");
        let (tx, rx) = mpsc::channel(4);
        tx.try_send(Msg::Rows(vec![vec![json!("x")]])).unwrap();
        drop(tx);
        let out = write_file(&path, factory(ExportFormat::Csv, "s".into()), &cols(), rx);
        assert!(matches!(out, Ok(None)), "{out:?}");
        assert!(!path.exists());
    }

    #[test]
    fn a_finished_file_stays_for_the_upload() {
        let path = tmp("done");
        let (tx, rx) = mpsc::channel(4);
        tx.try_send(Msg::Rows(vec![vec![json!("x")], vec![json!("y")]]))
            .unwrap();
        tx.try_send(Msg::Finish).unwrap();
        let out = write_file(&path, factory(ExportFormat::Csv, "s".into()), &cols(), rx);
        let file = out.unwrap().unwrap();
        assert_eq!(file.rows, 2);
        assert_eq!(file.bytes, std::fs::metadata(&path).unwrap().len());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn truncation_message_names_the_cap() {
        assert_eq!(
            truncation_message(1_000_000),
            "Only the first 1,000,000 rows were exported (workspace limit)"
        );
        assert_eq!(
            truncation_message(1000),
            "Only the first 1,000 rows were exported (workspace limit)"
        );
    }
}
