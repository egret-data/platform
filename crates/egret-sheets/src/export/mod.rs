//! S4 export writers (spec 2026-12-23-r5-sheets-s4-design.md §6, §7.3, decisions S4-12..S4-14):
//! a tab's rows as a CSV or an XLSX file.
//!
//! A writer takes the header once, then batches of row-major cells exactly as
//! [`egret_query_api::port::RowStream`] yields them (`QueryExecPort::execute_stream_as`), so the job
//! runner (B9) can pipe a stream straight in with [`write_stream`]. Both writers hold one batch at
//! a time: CSV writes through a buffer, XLSX uses `rust_xlsxwriter`'s constant-memory mode, whose
//! rows go to a temp file **next to the output** (`/tmp` may be a RAM disk).
//!
//! Writers do blocking file I/O; an async caller runs them on a blocking thread.
//!
//! What a cell becomes (S4-13, S4-14):
//! - CSV: UTF-8 with a BOM, `,`, CRLF, RFC 4180 quoting; raw values (ISO dates, exact DECIMAL
//!   text, no thousands separators). A **text** cell (or header label) starting with `=`, `+`,
//!   `-`, `@`, TAB or CR gets a leading `'`; a number is never prefixed.
//! - XLSX: typed cells (numbers, date cells with a date format, booleans), the column's number
//!   format (§7.3); a DECIMAL with more than 15 significant digits is a string cell; text is
//!   always a string cell, never a formula.
//! - XLSX of a sheet tab ([`styled`], G7b): the tab as it looks, each cell at its own address, with
//!   its connected tables in place and, when they are larger, on worksheets of their own ([`tables`]).
//! - Either: NULL is an empty cell; `NaN` / `Infinity` is an empty cell counted in a warning.

pub mod csv;
pub mod format;
pub mod job;
pub mod rules;
pub mod run;
pub mod sheet_run;
pub mod styled;
pub mod sweep;
pub mod tables;
pub mod xlsx;

use std::fmt;

use futures_util::StreamExt;
use serde_json::Value;

use crate::dto::{self, ColumnFormat, ColumnType};

pub use self::csv::csv_writer;
pub use self::format::{safe_file_name, xlsx_num_format};
pub use self::xlsx::xlsx_writer;

/// Most columns a file may have (Excel's limit, held for CSV too).
pub const MAX_COLUMNS: usize = 16_384;
/// Most data rows an XLSX sheet holds: 1,048,576 rows less the header.
pub const XLSX_MAX_DATA_ROWS: u64 = 1_048_575;
/// Longest XLSX text cell, in UTF-16 code units (Excel's limit).
pub const XLSX_MAX_TEXT_UNITS: usize = 32_767;
/// Most significant digits a number keeps in an XLSX number cell (an Excel double).
pub const XLSX_MAX_DIGITS: usize = 15;
/// Longest download file name, in characters, extension included (spec §6.1).
pub const FILE_NAME_MAX_CHARS: usize = 120;

/// One column of the file: its header label, the tab's type for it and its display format.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportColumn {
    pub label: String,
    pub ty: ColumnType,
    pub format: Option<ColumnFormat>,
}

/// Why a writer stopped. None of these carries a cell value.
#[derive(Debug)]
pub enum WriteError {
    /// The output file could not be written.
    Io(std::io::Error),
    /// The XLSX library refused (its message names no cell value).
    Xlsx(String),
    /// More columns than [`MAX_COLUMNS`].
    TooManyColumns { columns: usize, limit: usize },
    /// The sheet is full: a row past `limit` data rows.
    TooManyRows { limit: u64 },
    /// A row has more cells than the header has columns.
    RowTooWide {
        row: u64,
        cells: usize,
        columns: usize,
    },
    /// `rows` before `header`, or `header` twice.
    OutOfOrder(&'static str),
    /// The row stream ended with an error ([`write_stream`]).
    Source(egret_core::Error),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Io(e) => write!(f, "export file: {e}"),
            WriteError::Xlsx(e) => write!(f, "xlsx writer: {e}"),
            WriteError::TooManyColumns { columns, limit } => {
                write!(f, "{columns} columns, more than the {limit} a file holds")
            }
            WriteError::TooManyRows { limit } => {
                write!(f, "more than the {limit} data rows a sheet holds")
            }
            WriteError::RowTooWide {
                row,
                cells,
                columns,
            } => write!(f, "row {row} has {cells} cells for {columns} columns"),
            WriteError::OutOfOrder(what) => write!(f, "writer used out of order: {what}"),
            WriteError::Source(e) => write!(f, "row stream: {e}"),
        }
    }
}

impl std::error::Error for WriteError {}

impl From<std::io::Error> for WriteError {
    fn from(e: std::io::Error) -> Self {
        WriteError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, WriteError>;

/// What a writer changed on the way, counted per kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportWarningCode {
    /// XLSX text longer than [`XLSX_MAX_TEXT_UNITS`] was cut.
    TextTruncated,
    /// A `NaN` or infinite number was left empty.
    NotANumber,
    /// Merged areas the file leaves out ([`styled::StyledSheet::merges_left_out`]).
    MergesNotExported,
    /// Conditional formatting rules and alternating colours the file leaves out ([`rules`]); a CSV
    /// and the file of a table have none.
    RulesNotExported,
    /// A CSV file of a tab with formats; not counted.
    FormatsNotInCsv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportWarning {
    pub code: ExportWarningCode,
    pub count: u64,
}

impl ExportWarning {
    /// The sentence for the user: a count and fixed words, never a value.
    pub fn message(&self) -> String {
        let n = self.count;
        match self.code {
            ExportWarningCode::TextTruncated => format!(
                "{n} text {} longer than 32,767 characters and {} cut to fit Excel.",
                if n == 1 { "cell was" } else { "cells were" },
                if n == 1 { "was" } else { "were" },
            ),
            ExportWarningCode::NotANumber => format!(
                "{n} {} not a number (NaN or infinity) and {} left empty.",
                if n == 1 { "value was" } else { "values were" },
                if n == 1 { "was" } else { "were" },
            ),
            ExportWarningCode::MergesNotExported => format!(
                "{n} merged {} left out of the file.",
                if n == 1 { "area was" } else { "areas were" },
            ),
            ExportWarningCode::RulesNotExported => format!(
                "{n} conditional formatting {} left out of the file; its colours are not exported.",
                if n == 1 {
                    "rule or range of alternating colours was"
                } else {
                    "rules and ranges of alternating colours were"
                },
            ),
            ExportWarningCode::FormatsNotInCsv => {
                "CSV files hold values only; formatting is not included.".into()
            }
        }
    }

    pub fn dto(&self) -> dto::ExportWarning {
        let code = match self.code {
            ExportWarningCode::TextTruncated => dto::ExportWarningCode::TextTruncated,
            ExportWarningCode::NotANumber => dto::ExportWarningCode::NotANumber,
            ExportWarningCode::MergesNotExported => dto::ExportWarningCode::MergesNotExported,
            ExportWarningCode::RulesNotExported => dto::ExportWarningCode::RulesNotExported,
            ExportWarningCode::FormatsNotInCsv => dto::ExportWarningCode::FormatsNotInCsv,
        };
        dto::ExportWarning {
            code,
            message: self.message(),
            count: (self.code != ExportWarningCode::FormatsNotInCsv).then_some(self.count),
        }
    }
}

/// Warning counts a writer keeps, listed in a fixed order.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Counts {
    pub truncated: u64,
    pub not_a_number: u64,
    pub merges: u64,
    pub rules: u64,
}

impl Counts {
    pub(crate) fn list(&self) -> Vec<ExportWarning> {
        [
            (ExportWarningCode::TextTruncated, self.truncated),
            (ExportWarningCode::NotANumber, self.not_a_number),
            (ExportWarningCode::MergesNotExported, self.merges),
            (ExportWarningCode::RulesNotExported, self.rules),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(code, count)| ExportWarning { code, count })
        .collect()
    }
}

/// A finished file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// Data rows, without a header row.
    pub rows: u64,
    pub bytes: u64,
    pub warnings: Vec<ExportWarning>,
}

/// A file being written: the header once, then row batches, then [`TableWriter::finish`].
pub trait TableWriter: Send {
    /// The header row; checks the column count.
    fn header(&mut self, cols: &[ExportColumn]) -> Result<()>;
    /// One batch of rows, each aligned to the header (a short row is padded with empty cells).
    fn rows(&mut self, rows: &[Vec<Value>]) -> Result<()>;
    /// Rows whose cells each have a type of their own: the lines of a sheet.
    fn cells(&mut self, _rows: &[Vec<(Value, ColumnType)>]) -> Result<()> {
        Err(WriteError::OutOfOrder("cells in a file of columns"))
    }
    /// Data rows written so far.
    fn rows_written(&self) -> u64;
    /// What was changed so far (truncated text, `NaN`s).
    fn warnings(&self) -> Vec<ExportWarning>;
    /// Flush and close the file; returns its size in bytes.
    fn finish(self: Box<Self>) -> Result<u64>;
}

/// What [`write_stream`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drained {
    pub rows: u64,
    /// The stream had rows past `max_rows`.
    pub truncated: bool,
}

/// Pipe a [`egret_query_api::port::RowStream`] into `writer` (header already written), stopping at
/// `max_rows` data rows. `truncated` is set only when a row past the cap actually arrived; the
/// stream is not read further, so dropping it cancels the engine query.
pub async fn write_stream(
    writer: &mut dyn TableWriter,
    rows: &mut egret_query_api::port::RowStream,
    max_rows: u64,
) -> Result<Drained> {
    let mut written = 0u64;
    while let Some(batch) = rows.next().await {
        let batch = batch.map_err(WriteError::Source)?;
        if batch.is_empty() {
            continue;
        }
        let room = usize::try_from(max_rows - written).unwrap_or(usize::MAX);
        if batch.len() > room {
            writer.rows(&batch[..room])?;
            return Ok(Drained {
                rows: written + room as u64,
                truncated: true,
            });
        }
        writer.rows(&batch)?;
        written += batch.len() as u64;
    }
    Ok(Drained {
        rows: written,
        truncated: false,
    })
}

pub(crate) fn check_columns(cols: &[ExportColumn]) -> Result<()> {
    if cols.len() > MAX_COLUMNS {
        return Err(WriteError::TooManyColumns {
            columns: cols.len(),
            limit: MAX_COLUMNS,
        });
    }
    Ok(())
}
