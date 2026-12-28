//! From a parsed upload to the API shapes: the preview (spec §5.1 step 3), the commit options
//! (step 4), and the new tab's name and key.

use std::io::Read;
use std::path::Path;

use chrono::{DateTime, Utc};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::detect::preview_cell;
use super::xlsx_formats::RawFormats;
use super::{
    detect, read_csv, read_xlsx, read_xlsx_with_formats, sniff, CsvOpts, DateOrder, Format,
    ImportColumnType, ImportError, ImportSheetInfo, ImportWarning, ImportWarningCode, Limits,
    RawCell, RawSheet,
};
use crate::dto;

/// Data rows shown in a preview (spec §5.1).
pub const PREVIEW_ROWS: usize = 20;
/// Name of an imported tab when the request leaves it blank.
pub const DEFAULT_TAB_NAME: &str = "Imported";
/// Length of a new tab key (`[a-z0-9]{1,16}`).
const TAB_KEY_LEN: usize = 12;

/// How to read an upload.
#[derive(Debug, Clone, Default)]
pub struct ReadOpts {
    /// XLSX worksheet; `None` = the first visible one.
    pub sheet: Option<String>,
    pub csv: CsvOpts,
    /// XLSX: read the formats too.
    pub keep_formats: bool,
}

/// An upload as read.
#[derive(Debug, Clone)]
pub struct Parsed {
    pub format: Format,
    /// Worksheets of an XLSX file; empty for CSV/TSV.
    pub sheets: Vec<ImportSheetInfo>,
    pub sheet: RawSheet,
    /// XLSX read with [`ReadOpts::keep_formats`], when its formats are readable.
    pub formats: Option<RawFormats>,
}

/// Read the file at `path`, recognised by its content (the file name is never looked at).
pub fn read(path: &Path, opts: &ReadOpts, limits: &Limits) -> Result<Parsed, ImportError> {
    let mut head = [0u8; 8192];
    let n = {
        let mut f = std::fs::File::open(path).map_err(|_| ImportError::format())?;
        let mut n = 0;
        while n < head.len() {
            match f.read(&mut head[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(_) => return Err(ImportError::format()),
            }
        }
        n
    };
    match sniff(&head[..n])? {
        Format::Xlsx => {
            let name = opts.sheet.as_deref();
            let (sheets, sheet, formats) = if opts.keep_formats {
                read_xlsx_with_formats(path, name, limits)?
            } else {
                let (sheets, sheet) = read_xlsx(path, name, limits)?;
                (sheets, sheet, None)
            };
            Ok(Parsed {
                format: Format::Xlsx,
                sheets,
                sheet,
                formats,
            })
        }
        Format::Csv | Format::Tsv => {
            let sheet = read_csv(path, &opts.csv, limits)?;
            Ok(Parsed {
                format: sheet.format,
                sheets: Vec::new(),
                sheet,
                formats: None,
            })
        }
    }
}

pub fn format_dto(f: Format) -> dto::ImportFormat {
    match f {
        Format::Xlsx => dto::ImportFormat::Xlsx,
        Format::Csv => dto::ImportFormat::Csv,
        Format::Tsv => dto::ImportFormat::Tsv,
    }
}

/// The stored `sheets.import_uploads.format` of a format.
pub fn format_name(f: Format) -> &'static str {
    match f {
        Format::Xlsx => "xlsx",
        Format::Csv => "csv",
        Format::Tsv => "tsv",
    }
}

fn type_dto(t: ImportColumnType) -> dto::ImportColumnType {
    match t {
        ImportColumnType::Text => dto::ImportColumnType::Text,
        ImportColumnType::Number => dto::ImportColumnType::Number,
        ImportColumnType::Percent => dto::ImportColumnType::Percent,
        ImportColumnType::Date => dto::ImportColumnType::Date,
        ImportColumnType::Datetime => dto::ImportColumnType::Datetime,
        ImportColumnType::Boolean => dto::ImportColumnType::Boolean,
    }
}

fn type_of(t: dto::ImportColumnType) -> ImportColumnType {
    match t {
        dto::ImportColumnType::Text => ImportColumnType::Text,
        dto::ImportColumnType::Number => ImportColumnType::Number,
        dto::ImportColumnType::Percent => ImportColumnType::Percent,
        dto::ImportColumnType::Date => ImportColumnType::Date,
        dto::ImportColumnType::Datetime => ImportColumnType::Datetime,
        dto::ImportColumnType::Boolean => ImportColumnType::Boolean,
    }
}

fn order_dto(o: DateOrder) -> dto::ImportDateOrder {
    match o {
        DateOrder::Dmy => dto::ImportDateOrder::Dmy,
        DateOrder::Mdy => dto::ImportDateOrder::Mdy,
        DateOrder::Ymd => dto::ImportDateOrder::Ymd,
    }
}

fn order_of(o: dto::ImportDateOrder) -> DateOrder {
    match o {
        dto::ImportDateOrder::Dmy => DateOrder::Dmy,
        dto::ImportDateOrder::Mdy => DateOrder::Mdy,
        dto::ImportDateOrder::Ymd => DateOrder::Ymd,
    }
}

pub fn warnings_dto(ws: &[ImportWarning]) -> Vec<dto::ImportWarning> {
    ws.iter()
        .map(|w| dto::ImportWarning {
            code: match w.code {
                ImportWarningCode::FormulasAsValues => dto::ImportWarningCode::FormulasAsValues,
                ImportWarningCode::MergedCells => dto::ImportWarningCode::MergedCells,
                ImportWarningCode::ImportTypeMismatch => dto::ImportWarningCode::ImportTypeMismatch,
                ImportWarningCode::TextTruncated => dto::ImportWarningCode::TextTruncated,
                ImportWarningCode::FakeLeapDay => dto::ImportWarningCode::FakeLeapDay,
                ImportWarningCode::TooManyCells => dto::ImportWarningCode::TooManyCells,
                ImportWarningCode::FormatsChanged => dto::ImportWarningCode::FormatsChanged,
                ImportWarningCode::FormatsDropped => dto::ImportWarningCode::FormatsDropped,
                ImportWarningCode::MergesDropped => dto::ImportWarningCode::MergesDropped,
                ImportWarningCode::RulesDropped => dto::ImportWarningCode::RulesDropped,
                ImportWarningCode::StylesUnreadable => dto::ImportWarningCode::StylesUnreadable,
            },
            message: w.message.clone(),
            column: w.column,
            count: w.count,
        })
        .collect()
}

/// The commit options in the parser's terms.
pub fn commit_of(c: &dto::ImportCommit) -> super::ImportCommit {
    super::ImportCommit {
        sheet: c.sheet.clone(),
        header: c.header,
        columns: c
            .columns
            .iter()
            .map(|col| super::ImportCommitColumn {
                index: col.index,
                r#type: type_of(col.ty),
                name: col.name.clone(),
            })
            .collect(),
        date_order: order_of(c.date_order),
        decimal_sep: match c.decimal_sep {
            dto::ImportDecimalSep::Dot => '.',
            dto::ImportDecimalSep::Comma => ',',
        },
        tab_name: c.tab_name.clone(),
    }
}

/// The preview of a parsed upload: detected types and the first [`PREVIEW_ROWS`] data rows as
/// typed cells.
pub fn preview(
    id: Uuid,
    bytes: u64,
    parsed: &Parsed,
    expires_at: DateTime<Utc>,
) -> dto::ImportPreview {
    let sheet = &parsed.sheet;
    let det = detect(sheet);
    let skip = usize::from(det.header);
    let width = sheet.width();
    let empty = RawCell::Empty;
    let rows = sheet
        .rows
        .iter()
        .skip(skip)
        .take(PREVIEW_ROWS)
        .map(|row| {
            (0..width)
                .map(|j| {
                    let ty = det
                        .columns
                        .get(j)
                        .map_or(ImportColumnType::Text, |c| c.detected);
                    preview_cell(
                        row.get(j).unwrap_or(&empty),
                        ty,
                        det.decimal_sep,
                        det.date_order,
                    )
                })
                .collect()
        })
        .collect();
    dto::ImportPreview {
        id,
        format: format_dto(parsed.format),
        bytes,
        sheets: parsed
            .sheets
            .iter()
            .map(|s| dto::ImportSheetInfo {
                name: s.name.clone(),
                rows: s.rows,
                cols: u32::try_from(s.cols).unwrap_or(u32::MAX),
                hidden: s.hidden,
            })
            .collect(),
        sheet: (parsed.format == Format::Xlsx).then(|| sheet.name.clone()),
        encoding: sheet.encoding.clone(),
        delimiter: sheet.delimiter.map(String::from),
        header: det.header,
        date_order: order_dto(det.date_order),
        decimal_sep: if det.decimal_sep == ',' {
            dto::ImportDecimalSep::Comma
        } else {
            dto::ImportDecimalSep::Dot
        },
        columns: det
            .columns
            .iter()
            .map(|c| dto::ImportColumn {
                index: c.index,
                name: c.name.clone(),
                detected: type_dto(c.detected),
                samples: c.samples.clone(),
                mismatches: u64::from(c.mismatches),
            })
            .collect(),
        rows,
        total_rows: sheet.total_rows.saturating_sub(skip as u64),
        cells: sheet.cells,
        formats: parsed.formats.as_ref().map(|f| dto::ImportFormats {
            styled_cells: f.cells.len() as u64,
            merges: f.merges.len() as u64,
            rules: super::formats::rules(f, &sheet.name).0.len() as u64,
        }),
        warnings: warnings_dto(&sheet.warnings),
        expires_at,
    }
}

fn fold(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

/// The new tab's name: `requested` trimmed, [`DEFAULT_TAB_NAME`] when blank, and ` (2)`,
/// ` (3)`, … when a tab in `taken` already has it (compared in NFC, ignoring case).
pub fn tab_name(requested: &str, taken: &[&str]) -> String {
    let base = match requested.trim() {
        "" => DEFAULT_TAB_NAME,
        t => t,
    };
    let taken: Vec<String> = taken.iter().map(|t| fold(t)).collect();
    let free = |n: &str| !taken.contains(&fold(n));
    if free(base) {
        return base.to_string();
    }
    (2u32..)
        .map(|i| format!("{base} ({i})"))
        .find(|n| free(n))
        .unwrap_or_else(|| base.to_string())
}

/// A tab key (`[a-z0-9]`, [`TAB_KEY_LEN`] long) no tab in `taken` has.
pub fn new_tab_key(taken: &[&str]) -> String {
    loop {
        let k: String = Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(TAB_KEY_LEN)
            .collect();
        if !taken.contains(&k.as_str()) {
            return k;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_names() {
        assert_eq!(tab_name("  ", &["orders"]), "Imported");
        assert_eq!(tab_name("", &["Imported"]), "Imported (2)");
        assert_eq!(
            tab_name("imported", &["Imported", "Imported (2)"]),
            "imported (3)"
        );
        assert_eq!(tab_name(" Sales ", &[]), "Sales");
        // NFD and NFC spell the same name.
        assert_eq!(
            tab_name("Nguye\u{302}\u{303}n", &["Nguy\u{1ec5}n"]),
            "Nguye\u{302}\u{303}n (2)"
        );
    }

    #[test]
    fn tab_keys() {
        let k = new_tab_key(&["t1"]);
        assert_eq!(k.len(), TAB_KEY_LEN);
        assert!(k
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    }
}
