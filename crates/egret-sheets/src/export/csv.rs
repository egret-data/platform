//! CSV writer (spec §6, S4-14): UTF-8 with a BOM, `,`, CRLF, RFC 4180 quoting, raw values, and the
//! formula-injection guard on text. Writes through a buffer: memory holds one batch.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, BufWriter, Write};

use serde_json::Value;

use super::format::{classify, needs_csv_guard, CellValue};
use super::{check_columns, Counts, ExportColumn, ExportWarning, Result, TableWriter, WriteError};
use crate::dto::ColumnType;

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// A CSV writer into `out` (the file is truncated by the caller).
pub fn csv_writer(out: File) -> Box<dyn TableWriter> {
    Box::new(CsvWriter {
        file: Some(Counting {
            inner: BufWriter::with_capacity(64 * 1024, out),
            bytes: 0,
        }),
        out: None,
        types: None,
        rows: 0,
        counts: Counts::default(),
        record: Vec::new(),
    })
}

/// Counts the bytes that reach the file, so `finish` needs no `stat`.
struct Counting {
    inner: BufWriter<File>,
    bytes: u64,
}

impl Write for Counting {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct CsvWriter {
    /// The file until `header` starts the CSV writer on it.
    file: Option<Counting>,
    /// `None` before `header` and after `finish`.
    out: Option<csv::Writer<Counting>>,
    /// The header's column types; `None` until `header`.
    types: Option<Vec<ColumnType>>,
    rows: u64,
    counts: Counts,
    /// Reused per row.
    record: Vec<String>,
}

fn csv_err(e: csv::Error) -> WriteError {
    match e.into_kind() {
        csv::ErrorKind::Io(e) => WriteError::Io(e),
        other => WriteError::Io(io::Error::other(format!("{other:?}"))),
    }
}

/// Text as it goes into a CSV cell: `'`-prefixed when a spreadsheet would read it as a formula.
fn guarded(text: Cow<'_, str>) -> Cow<'_, str> {
    if needs_csv_guard(&text) {
        Cow::Owned(format!("'{text}"))
    } else {
        text
    }
}

impl TableWriter for CsvWriter {
    fn header(&mut self, cols: &[ExportColumn]) -> Result<()> {
        if self.types.is_some() {
            return Err(WriteError::OutOfOrder("header twice"));
        }
        check_columns(cols)?;
        let mut file = self
            .file
            .take()
            .ok_or(WriteError::OutOfOrder("header after finish"))?;
        file.write_all(BOM)?;
        let w = self.out.insert(
            csv::WriterBuilder::new()
                .terminator(csv::Terminator::CRLF)
                .quote_style(csv::QuoteStyle::Necessary)
                .from_writer(file),
        );
        w.write_record(
            cols.iter()
                .map(|c| guarded(Cow::Borrowed(&c.label)).into_owned()),
        )
        .map_err(csv_err)?;
        self.types = Some(cols.iter().map(|c| c.ty).collect());
        Ok(())
    }

    fn rows(&mut self, rows: &[Vec<Value>]) -> Result<()> {
        let types = self
            .types
            .take()
            .ok_or(WriteError::OutOfOrder("rows before header"))?;
        let result = self.write_rows(&types, rows);
        self.types = Some(types);
        result
    }

    fn cells(&mut self, rows: &[Vec<(Value, ColumnType)>]) -> Result<()> {
        let width = self.types.as_ref().map(Vec::len);
        let width = width.ok_or(WriteError::OutOfOrder("rows before header"))?;
        self.write_records(rows.iter().map(|r| r.iter().map(|(v, ty)| (v, *ty))), width)
    }

    fn rows_written(&self) -> u64 {
        self.rows
    }

    fn warnings(&self) -> Vec<ExportWarning> {
        self.counts.list()
    }

    fn finish(mut self: Box<Self>) -> Result<u64> {
        if self.types.is_none() {
            return Err(WriteError::OutOfOrder("finish before header"));
        }
        let w = self
            .out
            .take()
            .ok_or(WriteError::OutOfOrder("finish twice"))?;
        let mut counting = w.into_inner().map_err(|e| WriteError::Io(e.into_error()))?;
        counting.flush()?;
        counting.inner.get_ref().sync_all()?;
        Ok(counting.bytes)
    }
}

impl CsvWriter {
    fn write_rows(&mut self, types: &[ColumnType], rows: &[Vec<Value>]) -> Result<()> {
        // A row with too many cells is refused by its length, not cut to the types.
        if let Some(i) = rows.iter().position(|r| r.len() > types.len()) {
            self.write_rows(types, &rows[..i])?;
            return Err(WriteError::RowTooWide {
                row: self.rows + 1,
                cells: rows[i].len(),
                columns: types.len(),
            });
        }
        let typed = rows.iter().map(|r| r.iter().zip(types.iter().copied()));
        self.write_records(typed, types.len())
    }

    /// Rows of at most `width` cells, a short one padded with empty cells.
    fn write_records<'v, R>(&mut self, rows: impl Iterator<Item = R>, width: usize) -> Result<()>
    where
        R: Iterator<Item = (&'v Value, ColumnType)>,
    {
        let mut record = std::mem::take(&mut self.record);
        let out = self
            .out
            .as_mut()
            .ok_or(WriteError::OutOfOrder("rows after finish"))?;
        for row in rows {
            record.clear();
            record.extend(row.map(|(v, ty)| text_of(v, ty, &mut self.counts)));
            record.resize(width, String::new());
            out.write_record(&record).map_err(csv_err)?;
            self.rows += 1;
        }
        self.record = record;
        Ok(())
    }
}

fn text_of(v: &Value, ty: ColumnType, counts: &mut Counts) -> String {
    match classify(v, ty) {
        CellValue::Empty => String::new(),
        CellValue::NotANumber => {
            counts.not_a_number += 1;
            String::new()
        }
        CellValue::Number(t, _) | CellValue::LongNumber(t) => t.into_owned(),
        CellValue::Bool(b) => b.to_string(),
        CellValue::Date(t, _) | CellValue::DateTime(t, _) => t.to_string(),
        CellValue::Text(t) => guarded(t).into_owned(),
    }
}
