//! S4 import parser and type detection (spec `2026-12-23-r5-sheets-s4-design.md` §5).
//!
//! Untrusted files only ever reach this module as bytes on disk. The rules that keep it safe:
//!
//! - the format is sniffed from content ([`sniff`]); the extension is never trusted. `.xls`
//!   (BIFF/CFB), encrypted XLSX, `.xlsb` and `.ods` are [`ImportError::Format`];
//! - XLSX parts are inflated under a byte budget before calamine sees them (zip-bomb guard);
//! - cells are streamed and counted against [`Limits`] **before** rows are built, so a tiny file
//!   that declares a huge sheet never allocates it;
//! - values and, for XLSX, formats ([`xlsx_formats`], [`formats`]), never formulas (O6): a formula cell gives its cached value, and any text
//!   starting with `=` is stored as a text input (`'=…`), never as a formula (S4-14);
//! - nothing here panics on any input (proptest in `tests/s4_import_parse.rs`); calamine calls are
//!   additionally wrapped in `catch_unwind`.

pub mod commit;
pub mod csv;
pub mod detect;
pub mod formats;
pub mod store;
pub mod turns;
pub mod xlsx;
pub mod xlsx_formats;

use std::time::Instant;

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

pub use self::csv::{read_csv, CsvOpts};
pub use self::detect::{convert, convert_with_formats, detect, Detected};
pub use self::xlsx::{read_xlsx, read_xlsx_with_formats};
pub use crate::sheet::content::SheetContent;

/// The sentence for every unreadable or refused file (spec §6.3 `import_format`).
pub const FORMAT_MESSAGE: &str = "Save the file as .xlsx or .csv and try again.";
/// The sentence for a file with no rows (spec B5 edge case).
pub const NO_ROWS_MESSAGE: &str = "This file has no rows.";
/// Excel's longest text cell (spec §5.2).
pub const MAX_TEXT_CHARS: usize = 32_767;
/// Non-empty cells per column read by [`detect`] (spec §5.2).
pub const DETECT_SAMPLE: usize = 10_000;

/// What a file is, from its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Xlsx,
    Csv,
    Tsv,
}

/// How `a/b/yyyy` dates are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DateOrder {
    /// Day first (O10 default).
    #[default]
    Dmy,
    Mdy,
    Ymd,
}

/// Why a file was refused. [`ImportError::code`] and [`ImportError::message`] give the spec §6.3
/// code and sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// Not a readable `.xlsx`/`.csv`/`.tsv`; carries the sentence for the user.
    Format(&'static str),
    /// The file is over `import_max_mb`.
    TooLarge { bytes: u64, limit: u64 },
    /// More filled cells than the workbook holds; `cells` is the file's full count.
    TooManyCells { cells: u64, limit: u64 },
    /// More rows or columns than a sheet tab holds (or a sheet so sparse that padding it would
    /// cost far more than its filled cells). Same API code as [`ImportError::TooManyCells`].
    TooBig {
        rows: u64,
        cols: u64,
        max_rows: u32,
        max_cols: u32,
    },
    /// Parsing took longer than the time limit.
    Timeout,
}

impl ImportError {
    pub fn format() -> Self {
        Self::Format(FORMAT_MESSAGE)
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Format(_) => "import_format",
            Self::TooLarge { .. } => "import_too_large",
            Self::TooManyCells { .. } | Self::TooBig { .. } => "import_too_many_cells",
            Self::Timeout => "import_timeout",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Format(m) => (*m).to_string(),
            Self::TooLarge { bytes, limit } => format!(
                "This file is {} MB; the limit is {} MB.",
                bytes.div_ceil(1024 * 1024),
                limit / (1024 * 1024)
            ),
            Self::TooManyCells { cells, limit } => too_many_cells_sentence(*cells, *limit),
            Self::TooBig {
                rows,
                cols,
                max_rows,
                max_cols,
            } => too_big_sentence(*rows, *cols, *max_rows, *max_cols),
            Self::Timeout => "Reading this file took more than 120 seconds.".into(),
        }
    }
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ImportError {}

/// `1250000` → `1,250,000`.
pub fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Spec §5.3 sentence.
pub fn too_many_cells_sentence(cells: u64, limit: u64) -> String {
    format!(
        "This sheet has {} filled cells; a workbook holds {}. Import fewer rows or columns.",
        group_thousands(cells),
        group_thousands(limit)
    )
}

/// Sentence for a sheet over the grid size.
pub fn too_big_sentence(rows: u64, cols: u64, max_rows: u32, max_cols: u32) -> String {
    format!(
        "This sheet has {} rows and {} columns; a sheet holds {} rows and {} columns. Import fewer rows or columns.",
        group_thousands(rows),
        group_thousands(cols),
        group_thousands(u64::from(max_rows)),
        group_thousands(u64::from(max_cols))
    )
}

/// Caps for one parse. Build with [`Limits::new`] from the workspace settings.
#[derive(Debug, Clone)]
pub struct Limits {
    /// File size cap (`import_max_mb`).
    pub max_bytes: u64,
    /// Zip-bomb guard: total inflated XLSX parts (10 × `import_max_mb`, spec §5.3).
    pub max_uncompressed: u64,
    /// Filled cells the sheet may hold (workbook `max_cells`).
    pub max_cells: u64,
    /// Grid rows / columns (`sheet::content::MAX_ROWS` / `MAX_COLS`).
    pub max_rows: u32,
    pub max_cols: u32,
    /// Preview: keep only the first `n` rows and report an over-cap sheet as a
    /// `too_many_cells` warning instead of an error. `None` (commit) keeps every row and refuses
    /// an over-cap sheet with [`ImportError::TooManyCells`] before building it.
    pub keep_rows: Option<u32>,
    /// Parse deadline (120 s, spec §5.3).
    pub deadline: Option<Instant>,
}

impl Limits {
    pub fn new(import_max_mb: u64, max_cells: u64) -> Self {
        let max_bytes = import_max_mb.saturating_mul(1024 * 1024);
        Self {
            max_bytes,
            max_uncompressed: max_bytes.saturating_mul(10),
            max_cells,
            max_rows: crate::sheet::content::MAX_ROWS,
            max_cols: crate::sheet::content::MAX_COLS,
            keep_rows: None,
            deadline: None,
        }
    }

    /// Slots (filled or empty) the built rows may hold: a guard against sparse sheets whose
    /// padding would cost far more memory than their filled cells.
    pub fn max_slots(&self) -> u64 {
        self.max_cells.saturating_mul(4).max(1_000_000)
    }

    pub(crate) fn check_deadline(&self) -> Result<(), ImportError> {
        match self.deadline {
            Some(d) if Instant::now() >= d => Err(ImportError::Timeout),
            _ => Ok(()),
        }
    }
}

/// One cell as read from the file, before the confirmed types are applied.
#[derive(Debug, Clone, PartialEq)]
pub enum RawCell {
    Empty,
    Text(String),
    /// A number and, for XLSX, its number format code.
    Number(f64, Option<String>),
    Bool(bool),
    /// A date and whether it has a time part.
    Date(NaiveDateTime, bool),
    /// A time of day or a duration without a date, as a part of a day (09:00 is 0.375, 30 hours
    /// 1.25), and the format code it is shown with.
    Time(f64, String),
    /// An error value such as `#DIV/0!`.
    Error(String),
}

impl RawCell {
    pub fn is_empty(&self) -> bool {
        matches!(self, RawCell::Empty)
    }
}

/// One sheet of a file.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSheet {
    pub name: String,
    pub hidden: bool,
    pub format: Format,
    /// Rows as read; ragged rows are padded to the widest row.
    pub rows: Vec<Vec<RawCell>>,
    pub warnings: Vec<ImportWarning>,
    /// Rows in the file (more than `rows.len()` when [`Limits::keep_rows`] cut it).
    pub total_rows: u64,
    /// Filled cells in the file.
    pub cells: u64,
    /// CSV only: the encoding used (`UTF-8`, `UTF-16LE`, `windows-1258`, …) and the delimiter.
    pub encoding: Option<String>,
    pub delimiter: Option<char>,
}

impl RawSheet {
    pub fn width(&self) -> usize {
        self.rows.iter().map(Vec::len).max().unwrap_or(0)
    }
}

// TODO(B1): move to dto — the types below are spec §7.2 shapes, kept module-local until B1 lands.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportColumnType {
    Text,
    Number,
    Percent,
    Date,
    Datetime,
    Boolean,
}

// TODO(B1): move to dto
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportColumn {
    pub index: u32,
    pub name: String,
    pub detected: ImportColumnType,
    pub samples: Vec<String>,
    pub mismatches: u32,
}

// TODO(B1): move to dto
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportWarningCode {
    FormulasAsValues,
    MergedCells,
    ImportTypeMismatch,
    TextTruncated,
    FakeLeapDay,
    TooManyCells,
    FormatsChanged,
    FormatsDropped,
    MergesDropped,
    RulesDropped,
    StylesUnreadable,
}

// TODO(B1): move to dto
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportWarning {
    pub code: ImportWarningCode,
    pub message: String,
    pub column: Option<u32>,
    pub count: Option<u64>,
}

// TODO(B1): move to dto
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSheetInfo {
    pub name: String,
    pub rows: u64,
    pub cols: u64,
    pub hidden: bool,
}

// TODO(B1): move to dto
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCommitColumn {
    pub index: u32,
    #[serde(rename = "type")]
    pub r#type: ImportColumnType,
    pub name: String,
}

// TODO(B1): move to dto
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCommit {
    pub sheet: Option<String>,
    pub header: bool,
    pub columns: Vec<ImportCommitColumn>,
    pub date_order: DateOrder,
    pub decimal_sep: char,
    pub tab_name: String,
}

/// What a file is, from its first bytes. ZIP → XLSX (checked again for `xl/workbook.xml` by
/// [`read_xlsx`]); text → CSV (the delimiter, and so TSV, is decided by [`read_csv`]).
pub fn sniff(head: &[u8]) -> Result<Format, ImportError> {
    const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";
    if head.starts_with(b"PK\x03\x04") {
        return Ok(Format::Xlsx);
    }
    // UTF-16 text carries NULs, so its BOM is checked before the binary test.
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return Ok(Format::Csv);
    }
    let body = head.strip_prefix(UTF8_BOM).unwrap_or(head);
    if body.is_empty() {
        return Err(ImportError::Format(NO_ROWS_MESSAGE));
    }
    // CFB (`.xls`, encrypted `.xlsx`), BIFF2–4, empty or spanned zips, any other binary: NUL bytes
    // or more than 1 % control characters.
    if body.contains(&0) {
        return Err(ImportError::format());
    }
    let controls = body
        .iter()
        .filter(|b| **b < 0x20 && !matches!(**b, b'\t' | b'\n' | b'\r' | 0x0c | 0x1a))
        .count();
    if controls * 100 > body.len() {
        return Err(ImportError::format());
    }
    Ok(Format::Csv)
}

/// Read a whole file, refusing one over [`Limits::max_bytes`] before reading it.
pub(crate) fn read_capped(path: &std::path::Path, limits: &Limits) -> Result<Vec<u8>, ImportError> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|_| ImportError::format())?;
    let len = file.metadata().map_err(|_| ImportError::format())?.len();
    if len > limits.max_bytes {
        return Err(ImportError::TooLarge {
            bytes: len,
            limit: limits.max_bytes,
        });
    }
    let mut out = Vec::with_capacity(len as usize);
    file.take(limits.max_bytes.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|_| ImportError::format())?;
    if out.len() as u64 > limits.max_bytes {
        return Err(ImportError::TooLarge {
            bytes: out.len() as u64,
            limit: limits.max_bytes,
        });
    }
    Ok(out)
}

/// A text cell from a raw string: whitespace-only is blank; longer than Excel's limit is cut
/// (counted in `truncated`). The text is otherwise kept exactly (no trimming, no NFC).
pub(crate) fn text_cell(s: &str, truncated: &mut u64) -> RawCell {
    if s.trim().is_empty() {
        return RawCell::Empty;
    }
    match s.char_indices().nth(MAX_TEXT_CHARS) {
        Some((cut, _)) => {
            *truncated += 1;
            RawCell::Text(s[..cut].to_string())
        }
        None => RawCell::Text(s.to_string()),
    }
}

/// Collects cells as they stream in, counting every filled cell and refusing to store more than
/// the limits allow. Rows are only built ([`Builder::finish`]) once the whole sheet fits.
pub(crate) struct Builder<'a> {
    limits: &'a Limits,
    /// Stored rows (ragged, trailing blanks trimmed).
    rows: Vec<Vec<RawCell>>,
    /// Slots stored so far (sum of row lengths).
    slots: u64,
    pub filled: u64,
    /// One past the last row that has a filled cell.
    pub total_rows: u64,
    /// One past the last column that has a filled cell.
    pub width: u64,
    /// The sheet is over a grid limit (rows, columns or padding).
    over_grid: bool,
    /// Commit mode stops storing once a limit is passed; counting goes on.
    storing: bool,
    truncated: std::collections::BTreeMap<u32, u64>,
}

impl<'a> Builder<'a> {
    pub fn new(limits: &'a Limits) -> Self {
        Self {
            limits,
            rows: Vec::new(),
            slots: 0,
            filled: 0,
            total_rows: 0,
            width: 0,
            over_grid: false,
            storing: true,
            truncated: Default::default(),
        }
    }

    pub fn note_truncated(&mut self, col: u32, n: u64) {
        if n > 0 {
            *self.truncated.entry(col).or_default() += n;
        }
    }

    fn keep(&self, row: u64) -> bool {
        self.storing && self.limits.keep_rows.is_none_or(|k| row < u64::from(k))
    }

    /// Put one filled cell (empties are ignored).
    pub fn put(&mut self, row: u32, col: u32, cell: RawCell) {
        if cell.is_empty() {
            return;
        }
        self.filled += 1;
        self.total_rows = self.total_rows.max(u64::from(row) + 1);
        self.width = self.width.max(u64::from(col) + 1);
        if row >= self.limits.max_rows || col >= self.limits.max_cols {
            self.over_grid = true;
        }
        if self.limits.keep_rows.is_none()
            && (self.over_grid || self.filled > self.limits.max_cells)
        {
            // Commit: the sheet will be refused, so stop holding memory for it.
            self.storing = false;
            self.rows = Vec::new();
            return;
        }
        if !self.keep(u64::from(row)) || row >= self.limits.max_rows || col >= self.limits.max_cols
        {
            return;
        }
        let r = row as usize;
        if self.rows.len() <= r {
            self.rows.resize_with(r + 1, Vec::new);
        }
        let line = &mut self.rows[r];
        let c = col as usize;
        if line.len() <= c {
            let grow = (c + 1 - line.len()) as u64;
            self.slots += grow;
            if self.slots > self.limits.max_slots() {
                self.over_grid = true;
                if self.limits.keep_rows.is_none() {
                    self.storing = false;
                    self.rows = Vec::new();
                }
                return;
            }
            line.resize(c + 1, RawCell::Empty);
        }
        line[c] = cell;
    }

    /// Clear a stored cell (merged regions keep only their top-left value).
    pub fn clear(&mut self, row: u32, col: u32) {
        if let Some(c) = self
            .rows
            .get_mut(row as usize)
            .and_then(|r| r.get_mut(col as usize))
        {
            *c = RawCell::Empty;
        }
    }

    pub fn stored(&self, row: u32, col: u32) -> bool {
        self.rows
            .get(row as usize)
            .and_then(|r| r.get(col as usize))
            .is_some_and(|c| !c.is_empty())
    }

    pub fn stored_rows(&self) -> u64 {
        self.rows.len() as u64
    }

    /// Check the limits and build the padded rows, or refuse the sheet.
    pub fn finish(
        self,
        name: String,
        hidden: bool,
        format: Format,
        mut warnings: Vec<ImportWarning>,
    ) -> Result<RawSheet, ImportError> {
        let l = self.limits;
        if self.filled == 0 {
            return Err(ImportError::Format(NO_ROWS_MESSAGE));
        }
        let span = self.total_rows.saturating_mul(self.width);
        let too_big = self.over_grid || span > l.max_slots();
        let too_many = self.filled > l.max_cells;
        if l.keep_rows.is_none() {
            if too_many {
                return Err(ImportError::TooManyCells {
                    cells: self.filled,
                    limit: l.max_cells,
                });
            }
            if too_big {
                return Err(ImportError::TooBig {
                    rows: self.total_rows,
                    cols: self.width,
                    max_rows: l.max_rows,
                    max_cols: l.max_cols,
                });
            }
        } else if too_many || too_big {
            let message = if too_many {
                too_many_cells_sentence(self.filled, l.max_cells)
            } else {
                too_big_sentence(self.total_rows, self.width, l.max_rows, l.max_cols)
            };
            warnings.push(ImportWarning {
                code: ImportWarningCode::TooManyCells,
                message,
                column: None,
                count: Some(self.filled),
            });
        }
        for (col, n) in &self.truncated {
            warnings.push(ImportWarning {
                code: ImportWarningCode::TextTruncated,
                message: format!(
                    "{n} long text cells were cut to {MAX_TEXT_CHARS} characters, the most a cell holds."
                ),
                column: Some(*col),
                count: Some(*n),
            });
        }
        let mut rows = self.rows;
        while rows.last().is_some_and(|r| r.iter().all(RawCell::is_empty)) {
            rows.pop();
        }
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        for r in &mut rows {
            r.resize(width, RawCell::Empty);
        }
        Ok(RawSheet {
            name,
            hidden,
            format,
            rows,
            warnings,
            total_rows: self.total_rows,
            cells: self.filled,
            encoding: None,
            delimiter: None,
        })
    }
}
