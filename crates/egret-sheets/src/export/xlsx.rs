//! XLSX writer (spec §6, §7.3, S4-13): one sheet of typed cells, written in `rust_xlsxwriter`'s
//! constant-memory mode. Its row data goes to a temp file in the output's own directory (never
//! `/tmp`, which may be a RAM disk), so memory holds one row, whatever the row count.

use std::path::{Path, PathBuf};

use rust_xlsxwriter::{ColNum, Format, RowNum, Workbook, Worksheet, XlsxError};
use serde_json::Value;

use super::format::{classify, column_num_format, CellValue};
use super::{
    check_columns, Counts, ExportColumn, ExportWarning, Result, TableWriter, WriteError,
    XLSX_MAX_DATA_ROWS, XLSX_MAX_TEXT_UNITS,
};
use crate::dto::ColumnType;

/// Longest sheet name Excel accepts, in UTF-16 units.
pub(super) const SHEET_NAME_MAX_UNITS: usize = 31;
/// The name of a worksheet whose own Excel does not take.
const FALLBACK_NAME: &str = "Sheet1";
/// Date cells outside these years are written as text: Excel has no serial before 1900.
const DATE_YEARS: std::ops::RangeInclusive<i32> = 1900..=9999;

/// An XLSX writer into `path`, its one sheet named after `sheet_name` (made safe for Excel).
pub fn xlsx_writer(path: &Path, sheet_name: &str) -> Result<Box<dyn TableWriter>> {
    let mut wb = workbook_beside(path)?;
    let ws = wb.add_worksheet_with_constant_memory().map_err(xlsx_err)?;
    set_sheet_name(ws, sheet_name)?;
    Ok(Box::new(XlsxWriter {
        wb: Some(wb),
        path: path.to_path_buf(),
        columns: None,
        rows: 0,
        counts: Counts::default(),
    }))
}

/// A workbook whose temp files go to the directory of `path`.
pub(super) fn workbook_beside(path: &Path) -> Result<Workbook> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut wb = Workbook::new();
    wb.set_tempdir(&dir).map_err(xlsx_err)?;
    Ok(wb)
}

pub(super) fn set_sheet_name(ws: &mut Worksheet, name: &str) -> Result<()> {
    ws.set_name(own_sheet_name(name)).map_err(xlsx_err)?;
    Ok(())
}

/// The name of the first worksheet of a file made from tab `name`.
pub(super) fn own_sheet_name(name: &str) -> String {
    let safe = safe_sheet_name(name);
    // Reserved by Excel.
    if safe.eq_ignore_ascii_case("history") {
        FALLBACK_NAME.into()
    } else {
        safe
    }
}

pub(super) fn xlsx_err(e: XlsxError) -> WriteError {
    WriteError::Xlsx(e.to_string())
}

/// `[]:*?/\` and control characters become `_`; no leading or trailing `'`; at most 31
/// UTF-16 units; empty becomes `Sheet1`.
pub(crate) fn safe_sheet_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut units = 0;
    let cut: String = clean
        .trim_matches('\'')
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= SHEET_NAME_MAX_UNITS
        })
        .collect();
    let cut = cut.trim_matches('\'');
    if cut.trim().is_empty() {
        FALLBACK_NAME.to_string()
    } else {
        cut.to_string()
    }
}

/// `s` cut to at most [`XLSX_MAX_TEXT_UNITS`] UTF-16 units, between characters; `true` when cut.
pub(super) fn fit_text(s: &str) -> (&str, bool) {
    // Each char is at most 2 UTF-16 units, so a short string needs no count.
    if s.len() <= XLSX_MAX_TEXT_UNITS {
        return (s, false);
    }
    let mut units = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > XLSX_MAX_TEXT_UNITS {
            return (&s[..i], true);
        }
    }
    (s, false)
}

/// How the cells of a column are written.
pub(super) struct CellLook {
    /// The column's number format, if not General.
    pub format: Option<Format>,
    /// For every other cell; none leaves it to the file's default.
    pub plain: Option<Format>,
}

struct Column {
    ty: ColumnType,
    look: CellLook,
}

/// Write `v`, a value of a column of type `ty`.
pub(super) fn write_typed(
    ws: &mut Worksheet,
    r: RowNum,
    c: ColNum,
    v: &Value,
    ty: ColumnType,
    look: &CellLook,
    counts: &mut Counts,
) -> std::result::Result<(), XlsxError> {
    let fmt = look.format.as_ref().or(look.plain.as_ref());
    // Always a string cell: `=1+1` is text, never a formula.
    let text = |ws: &mut Worksheet, s: &str| match &look.plain {
        Some(f) => ws.write_string_with_format(r, c, s, f).map(|_| ()),
        None => ws.write_string(r, c, s).map(|_| ()),
    };
    match classify(v, ty) {
        CellValue::Empty => {}
        CellValue::NotANumber => counts.not_a_number += 1,
        CellValue::Number(_, x) => {
            match fmt {
                Some(f) => ws.write_number_with_format(r, c, x, f),
                None => ws.write_number(r, c, x),
            }?;
        }
        CellValue::LongNumber(t) => text(ws, &t)?,
        CellValue::Bool(b) => {
            match &look.plain {
                Some(f) => ws.write_boolean_with_format(r, c, b, f),
                None => ws.write_boolean(r, c, b),
            }?;
        }
        CellValue::Date(_, d) if DATE_YEARS.contains(&chrono::Datelike::year(&d)) => {
            ws.write_datetime_with_format(r, c, d, fmt.unwrap_or(&Format::new()))?;
        }
        CellValue::DateTime(_, d) if DATE_YEARS.contains(&chrono::Datelike::year(&d)) => {
            ws.write_datetime_with_format(r, c, d, fmt.unwrap_or(&Format::new()))?;
        }
        CellValue::Date(t, _) | CellValue::DateTime(t, _) => text(ws, t)?,
        CellValue::Text(t) => {
            let (s, cut) = fit_text(&t);
            counts.truncated += u64::from(cut);
            text(ws, s)?;
        }
    }
    Ok(())
}

struct XlsxWriter {
    /// `None` after `finish`.
    wb: Option<Workbook>,
    path: PathBuf,
    /// `None` until `header`.
    columns: Option<Vec<Column>>,
    rows: u64,
    counts: Counts,
}

impl TableWriter for XlsxWriter {
    fn header(&mut self, cols: &[ExportColumn]) -> Result<()> {
        if self.columns.is_some() {
            return Err(WriteError::OutOfOrder("header twice"));
        }
        check_columns(cols)?;
        let wb = self
            .wb
            .as_mut()
            .ok_or(WriteError::OutOfOrder("header after finish"))?;
        let ws = wb.worksheet_from_index(0).map_err(xlsx_err)?;
        let bold = Format::new().set_bold();
        for (i, c) in cols.iter().enumerate() {
            let (label, cut) = fit_text(&c.label);
            if cut {
                self.counts.truncated += 1;
            }
            ws.write_string_with_format(0, i as ColNum, label, &bold)
                .map_err(xlsx_err)?;
        }
        self.columns = Some(
            cols.iter()
                .map(|c| Column {
                    ty: c.ty,
                    look: CellLook {
                        format: column_num_format(c.ty, c.format.as_ref())
                            .map(|f| Format::new().set_num_format(f)),
                        plain: None,
                    },
                })
                .collect(),
        );
        Ok(())
    }

    fn rows(&mut self, rows: &[Vec<Value>]) -> Result<()> {
        let columns = self
            .columns
            .as_ref()
            .ok_or(WriteError::OutOfOrder("rows before header"))?;
        let wb = self
            .wb
            .as_mut()
            .ok_or(WriteError::OutOfOrder("rows after finish"))?;
        let ws = wb.worksheet_from_index(0).map_err(xlsx_err)?;
        for row in rows {
            if self.rows >= XLSX_MAX_DATA_ROWS {
                return Err(WriteError::TooManyRows {
                    limit: XLSX_MAX_DATA_ROWS,
                });
            }
            if row.len() > columns.len() {
                return Err(WriteError::RowTooWide {
                    row: self.rows + 1,
                    cells: row.len(),
                    columns: columns.len(),
                });
            }
            // Row 0 is the header; the cap above keeps this within u32.
            let r = (self.rows + 1) as RowNum;
            for (i, (v, col)) in row.iter().zip(columns).enumerate() {
                write_typed(ws, r, i as ColNum, v, col.ty, &col.look, &mut self.counts)
                    .map_err(xlsx_err)?;
            }
            self.rows += 1;
        }
        Ok(())
    }

    fn rows_written(&self) -> u64 {
        self.rows
    }

    fn warnings(&self) -> Vec<ExportWarning> {
        self.counts.list()
    }

    fn finish(mut self: Box<Self>) -> Result<u64> {
        if self.columns.is_none() {
            return Err(WriteError::OutOfOrder("finish before header"));
        }
        let mut wb = self
            .wb
            .take()
            .ok_or(WriteError::OutOfOrder("finish twice"))?;
        wb.save(&self.path).map_err(xlsx_err)?;
        // Dropping the workbook removes its temp file.
        drop(wb);
        Ok(std::fs::metadata(&self.path)?.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_between_characters() {
        let a = "a".repeat(XLSX_MAX_TEXT_UNITS + 1);
        assert_eq!(fit_text(&a).0.len(), XLSX_MAX_TEXT_UNITS);
        let e = "😀".repeat(XLSX_MAX_TEXT_UNITS);
        let (cut, was) = fit_text(&e);
        assert!(was);
        assert_eq!(cut.chars().count(), XLSX_MAX_TEXT_UNITS / 2);
        let ok = "é".repeat(XLSX_MAX_TEXT_UNITS);
        assert_eq!(fit_text(&ok), (ok.as_str(), false));
    }
}
