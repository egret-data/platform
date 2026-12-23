//! What a cell becomes in a file, the XLSX number formats (spec §7.3) and the download name
//! (spec §6.1). Shared by the CSV and XLSX writers.

use std::borrow::Cow;

use chrono::{NaiveDate, NaiveDateTime};
use serde_json::Value;

use super::{FILE_NAME_MAX_CHARS, XLSX_MAX_DIGITS};
use crate::dto::{ColumnFormat, ColumnType};

/// Most decimals an Excel number format keeps.
const MAX_DECIMALS: u32 = 30;

/// The XLSX number format of a column format (spec §7.3); `None` = General.
///
/// | format | XLSX |
/// |---|---|
/// | number, d decimals | `#,##0.00…` with thousands, `0.00…` without |
/// | percent, d | `0%` / `0.0…%` |
/// | currency VND / USD / other | `#,##0 "₫"` / `"$"#,##0.00` / `#,##0.00 "<code>"` (d decimals) |
/// | date (any pattern) | `yyyy-mm-dd`; a timestamp column without one gets `yyyy-mm-dd hh:mm:ss` |
/// | text | `@` |
pub fn xlsx_num_format(f: &ColumnFormat) -> Option<String> {
    match f {
        ColumnFormat::General => None,
        ColumnFormat::Number {
            decimals,
            thousands,
        } => Some(format!(
            "{}{}",
            if *thousands { "#,##0" } else { "0" },
            fraction(*decimals)
        )),
        ColumnFormat::Percent { decimals } => Some(format!("0{}%", fraction(*decimals))),
        ColumnFormat::Currency { code, decimals } => {
            let body = format!("#,##0{}", fraction(*decimals));
            // Letters and digits only: a code never closes the quotes around it.
            let code: String = code
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(8)
                .collect::<String>()
                .to_ascii_uppercase();
            Some(match code.as_str() {
                "VND" => format!("{body} \"₫\""),
                "USD" => format!("\"$\"{body}"),
                "" => body,
                _ => format!("{body} \"{code}\""),
            })
        }
        ColumnFormat::Date { .. } => Some(DATE_FORMAT.to_string()),
        ColumnFormat::Text => Some("@".to_string()),
    }
}

pub(crate) const DATE_FORMAT: &str = "yyyy-mm-dd";
pub(crate) const DATETIME_FORMAT: &str = "yyyy-mm-dd hh:mm:ss";

/// The format of one XLSX column's cells: dates by type, everything else by
/// [`xlsx_num_format`]. A timestamp column formatted as a date shows the date only.
pub(crate) fn column_num_format(ty: ColumnType, f: Option<&ColumnFormat>) -> Option<String> {
    match ty {
        ColumnType::D => Some(DATE_FORMAT.to_string()),
        ColumnType::Ts => Some(match f {
            Some(ColumnFormat::Date { .. }) => DATE_FORMAT.to_string(),
            _ => DATETIME_FORMAT.to_string(),
        }),
        _ => f.and_then(xlsx_num_format),
    }
}

fn fraction(decimals: u32) -> String {
    let d = decimals.min(MAX_DECIMALS) as usize;
    if d == 0 {
        String::new()
    } else {
        format!(".{}", "0".repeat(d))
    }
}

/// One cell, read for its column type.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CellValue<'a> {
    Empty,
    /// A number with at most [`XLSX_MAX_DIGITS`] significant digits: its text without a
    /// leading `+`, and its value.
    Number(Cow<'a, str>, f64),
    /// A number with more significant digits than a double keeps: its exact text.
    LongNumber(Cow<'a, str>),
    /// `NaN` or an infinity.
    NotANumber,
    Bool(bool),
    /// A date cell and its text as the engine wrote it.
    Date(&'a str, NaiveDate),
    /// A timestamp cell and its text as the engine wrote it.
    DateTime(&'a str, NaiveDateTime),
    /// Anything else, including a value that does not fit its column type (a calculated
    /// column's `#DIV/0!` in a number column, a zoned timestamp, a nested value as JSON).
    Text(Cow<'a, str>),
}

pub(crate) fn classify(v: &Value, ty: ColumnType) -> CellValue<'_> {
    match (v, ty) {
        (Value::Null, _) => CellValue::Empty,
        (Value::Number(n), ColumnType::N) => {
            // `arbitrary_precision`: the text is the engine's own, digit for digit.
            number(Cow::Owned(n.to_string()))
        }
        (Value::String(s), ColumnType::N) => {
            let t = s.trim();
            if is_not_a_number(t) {
                CellValue::NotANumber
            } else if is_number_text(t) {
                number(Cow::Borrowed(t))
            } else {
                CellValue::Text(Cow::Borrowed(s))
            }
        }
        (Value::Bool(b), _) => match ty {
            ColumnType::B => CellValue::Bool(*b),
            _ => CellValue::Text(Cow::Owned(b.to_string())),
        },
        (Value::String(s), ColumnType::B) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => CellValue::Bool(true),
            "false" => CellValue::Bool(false),
            _ => CellValue::Text(Cow::Borrowed(s)),
        },
        (Value::String(s), ColumnType::D) => match NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            Ok(d) => CellValue::Date(s, d),
            Err(_) => CellValue::Text(Cow::Borrowed(s)),
        },
        (Value::String(s), ColumnType::Ts) => match parse_timestamp(s) {
            Some(t) => CellValue::DateTime(s, t),
            None => CellValue::Text(Cow::Borrowed(s)),
        },
        (Value::String(s), _) => CellValue::Text(Cow::Borrowed(s)),
        (other, _) => CellValue::Text(Cow::Owned(other.to_string())),
    }
}

fn number(text: Cow<'_, str>) -> CellValue<'_> {
    let text = match text {
        Cow::Borrowed(t) => Cow::Borrowed(t.strip_prefix('+').unwrap_or(t)),
        Cow::Owned(t) => match t.strip_prefix('+') {
            Some(rest) => Cow::Owned(rest.to_string()),
            None => Cow::Owned(t),
        },
    };
    if significant_digits(&text) > XLSX_MAX_DIGITS {
        return CellValue::LongNumber(text);
    }
    match text.parse::<f64>() {
        Ok(f) if f.is_finite() => CellValue::Number(text, f),
        // `1e999` overflows a double: keep the exact text.
        _ => CellValue::LongNumber(text),
    }
}

fn is_not_a_number(t: &str) -> bool {
    matches!(
        t.to_ascii_lowercase().as_str(),
        "nan" | "+nan" | "-nan" | "inf" | "+inf" | "-inf" | "infinity" | "+infinity" | "-infinity"
    )
}

/// `[+-]?digits[.digits]([eE][+-]?digits)?`, or `.5`-style; what an engine writes for a number.
pub(crate) fn is_number_text(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let f = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - f;
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        i += 1;
        if i < b.len() && matches!(b[i], b'+' | b'-') {
            i += 1;
        }
        let e = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == e {
            return false;
        }
    }
    i == b.len()
}

/// Significant digits of a number's text: leading zeros and the fraction's trailing zeros do
/// not count; the exponent does not count.
pub(crate) fn significant_digits(text: &str) -> usize {
    let mantissa = text.split(['e', 'E']).next().unwrap_or("");
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let frac = frac.trim_end_matches('0');
    let digits: String = int
        .chars()
        .chain(frac.chars())
        .filter(char::is_ascii_digit)
        .collect();
    digits.trim_start_matches('0').len()
}

/// `YYYY-MM-DD HH:MM:SS[.fff]` (or `T`, or a bare date at midnight). A zone suffix is not
/// parsed: the cell keeps the engine's text rather than a time in the wrong zone.
fn parse_timestamp(s: &str) -> Option<NaiveDateTime> {
    for f in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(t) = NaiveDateTime::parse_from_str(s, f) {
            return Some(t);
        }
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
}

/// Whether CSV must prefix this text with `'` (S4-14, OWASP CSV injection).
pub(crate) fn needs_csv_guard(text: &str) -> bool {
    matches!(
        text.as_bytes().first(),
        Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r')
    )
}

/// The download name `<workbook> - <tab>.<ext>` (spec §6.1): `/\:*?"<>|` and control characters
/// become `_`; at most [`FILE_NAME_MAX_CHARS`] characters with the extension, cut between
/// characters; the stem never ends in a space or a dot and is never empty (`export`).
///
/// Bidi controls are dropped, so a name cannot display a different extension than it has
/// (`invoice\u{202E}fdp.exe`); so are the line and paragraph separators, the zero-width
/// space/joiners and the BOM (QA S4 on B9), and a stem Windows reserves (`CON`, `PRN`, `AUX`, `NUL`,
/// `COM1`–`COM9`, `LPT1`–`LPT9`, any case, with or without a further extension) gets a leading
/// `_` (QA S4 on B8, note b).
pub fn safe_file_name(workbook: &str, tab: &str, ext: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| !is_bidi_control(*c) && !is_invisible(*c))
            .map(|c| {
                if c.is_control()
                    || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                {
                    '_'
                } else {
                    c
                }
            })
            .collect()
    };
    let ext = clean(ext);
    let (wb, tab) = (clean(workbook), clean(tab));
    let joined = match (wb.trim().is_empty(), tab.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => wb,
        (true, false) => tab,
        (false, false) => format!("{wb} - {tab}"),
    };
    let room = FILE_NAME_MAX_CHARS.saturating_sub(ext.chars().count() + 1);
    let cut: String = joined.chars().take(room).collect();
    let stem = cut.trim_end_matches([' ', '.']).trim_start();
    let stem = if stem.is_empty() { "export" } else { stem };
    if is_windows_reserved(stem) {
        let stem: String = stem.chars().take(room.saturating_sub(1)).collect();
        return format!("_{stem}.{ext}");
    }
    format!("{stem}.{ext}")
}

/// LRM, RLM, ALM and the embedding, override and isolate controls.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// U+2028/U+2029 (a line break in a `Content-Disposition` reader), U+200B–U+200D and U+FEFF.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{2028}' | '\u{2029}' | '\u{200B}'..='\u{200D}' | '\u{FEFF}'
    )
}

/// A device name Windows refuses as a file name, whatever follows its first dot.
fn is_windows_reserved(stem: &str) -> bool {
    let base = stem
        .split('.')
        .next()
        .unwrap_or(stem)
        .trim_end()
        .to_ascii_uppercase();
    match base.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            let b = base.as_bytes();
            b.len() == 4
                && (base.starts_with("COM") || base.starts_with("LPT"))
                && (b'1'..=b'9').contains(&b[3])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_text_and_significant_digits() {
        for ok in ["0", "-5", "+5", "1.5", "1e5", "1.5E-3", "-0.000123", ".5"] {
            assert!(is_number_text(ok), "{ok}");
        }
        for bad in ["", "-", ".", "1e", "1.2.3", "1,5", "#DIV/0!", "1 2", "0x10"] {
            assert!(!is_number_text(bad), "{bad}");
        }
        assert_eq!(significant_digits("0.000123"), 3);
        assert_eq!(significant_digits("-1200"), 4);
        assert_eq!(significant_digits("1.500"), 2);
        assert_eq!(significant_digits("1.2345e10"), 5);
        assert_eq!(significant_digits("0"), 0);
    }

    #[test]
    fn file_names_drop_bidi_controls() {
        // "invoice\u{202E}fdp.exe" would show as "invoiceexe.pdf".
        let n = safe_file_name("invoice\u{202E}fdp", "t\u{2066}a\u{2069}b\u{200F}", "csv");
        assert_eq!(n, "invoicefdp - tab.csv");
        for c in [
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{2067}', '\u{2068}', '\u{200E}',
        ] {
            assert_eq!(
                safe_file_name(&format!("a{c}b"), "", "csv"),
                "ab.csv",
                "{c:?}"
            );
        }
        assert_eq!(
            safe_file_name("\u{202E}", "\u{2066}", "xlsx"),
            "export.xlsx"
        );
    }

    #[test]
    fn file_names_avoid_windows_reserved_names() {
        for r in ["CON", "prn", "Aux", "NUL", "COM1", "com9", "LPT1", "lpt9"] {
            assert_eq!(safe_file_name(r, "", "csv"), format!("_{r}.csv"), "{r}");
        }
        assert_eq!(safe_file_name("nul ", "", "csv"), "_nul.csv");
        // Only the whole stem is reserved.
        assert_eq!(safe_file_name("CON", "Orders", "csv"), "CON - Orders.csv");
        assert_eq!(safe_file_name("CONSOLE", "", "csv"), "CONSOLE.csv");
        assert_eq!(safe_file_name("COM10", "", "csv"), "COM10.csv");
        assert_eq!(safe_file_name("COM0", "", "csv"), "COM0.csv");
    }

    #[test]
    fn csv_guard_characters() {
        for c in ["=", "+", "-", "@", "\t", "\r"] {
            assert!(needs_csv_guard(&format!("{c}x")));
        }
        for t in ["", "x=1", " =1", "#N/A", "'x", "\n"] {
            assert!(!needs_csv_guard(t), "{t:?}");
        }
    }
}
