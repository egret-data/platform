//! From an engine value to what a cell holds (plan "Conversion"). Text stays text and no digit
//! is lost: what a cell cannot hold as a number is written as text.

use chrono::{DateTime, NaiveDate, NaiveDateTime};

use crate::dto::Cell;
use crate::import::detect::{number_text, serial, text_input, DATETIME_FORMAT, DATE_FORMAT};
use crate::import::MAX_TEXT_CHARS;

/// Digits a cell's number (an `f64`) always keeps.
const MAX_DIGITS: usize = 15;

/// What the conversion had to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversion {
    Exact,
    /// A number of more than [`MAX_DIGITS`] digits, written as text.
    LongNumber,
    /// A text that lost characters: cut at the length a cell holds, or without the NUL characters
    /// no cell can store.
    Truncated,
}

/// One converted value: the cell's input and the number format it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub text: String,
    pub num_fmt: Option<&'static str>,
    pub how: Conversion,
}

impl Input {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            num_fmt: None,
            how: Conversion::Exact,
        }
    }
}

/// The input for `cell`, a value of engine type `engine_ty`; empty for NULL and `''`.
pub fn to_input(cell: &Cell, engine_ty: &str) -> Input {
    match cell {
        Cell::Null => Input::plain(""),
        Cell::B { v } => Input::plain(if *v { "TRUE" } else { "FALSE" }),
        Cell::N { v } => number(v, engine_ty),
        Cell::D { v } => date(v),
        Cell::Ts { v } => timestamp(v),
        Cell::S { v } => text(v),
        Cell::E { v, .. } if is_error_code(v) => Input::plain(v.as_str()),
        Cell::E { v, .. } => text(v),
    }
}

/// A text from the source as an input that shows exactly that text: never a formula, a number,
/// a date or a boolean.
pub fn text(v: &str) -> Input {
    if v.contains('\0') {
        return Input {
            how: Conversion::Truncated,
            ..text(&v.replace('\0', ""))
        };
    }
    let (kept, how) = match v.char_indices().nth(MAX_TEXT_CHARS) {
        Some((cut, _)) => (&v[..cut], Conversion::Truncated),
        None => (v, Conversion::Exact),
    };
    let mut out = text_input(kept);
    // `text_input` marks what a person's typing would turn into something else; a source may
    // also hold what only a parser reads as a number (`inf`, `NaN`).
    if !kept.is_empty() && !out.starts_with('\'') && kept.trim().parse::<f64>().is_ok() {
        out = format!("'{kept}");
    }
    Input {
        text: out,
        num_fmt: None,
        how,
    }
}

fn number(v: &str, engine_ty: &str) -> Input {
    // A `double` is an `f64` on both sides, whatever the number of digits its text has.
    let float = matches!(
        crate::window::base_type(engine_ty).as_str(),
        "double" | "real" | "float"
    );
    let finite = v.parse::<f64>().is_ok_and(f64::is_finite);
    if finite && (float || digits(v) <= MAX_DIGITS) {
        return Input::plain(v);
    }
    Input {
        how: Conversion::LongNumber,
        ..text(v)
    }
}

/// Significant digits of a decimal text. Zeros after the point at the end do not count; zeros at
/// the end of a whole number do, so a long id ending in zeros stays an id.
fn digits(v: &str) -> usize {
    let mantissa = v.split(['e', 'E']).next().unwrap_or(v);
    let mantissa = mantissa.trim_start_matches(['-', '+']);
    let (whole, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all = format!("{whole}{}", frac.trim_end_matches('0'));
    all.trim_start_matches('0').len()
}

fn date(v: &str) -> Input {
    let parsed = NaiveDate::parse_from_str(v, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0));
    dated(v, parsed, false)
}

fn timestamp(v: &str) -> Input {
    let parsed = DateTime::parse_from_rfc3339(v).ok().map(|t| t.naive_utc());
    dated(v, parsed, true)
}

/// The serial of a date from 1900-03-01 on (before it spreadsheets disagree on the day) to the
/// last year they know; anything else as text.
fn dated(v: &str, parsed: Option<NaiveDateTime>, with_time: bool) -> Input {
    let first = NaiveDate::from_ymd_opt(1900, 3, 1).expect("a date");
    let last = NaiveDate::from_ymd_opt(9999, 12, 31).expect("a date");
    match parsed
        .filter(|t| t.date() >= first && t.date() <= last)
        .and_then(|t| serial(&t, with_time))
    {
        Some(n) => Input {
            text: number_text(n),
            num_fmt: Some(if with_time {
                DATETIME_FORMAT
            } else {
                DATE_FORMAT
            }),
            how: Conversion::Exact,
        },
        None => text(v),
    }
}

/// The error codes a calculated column or `NaN` gives, which are cell errors here too.
fn is_error_code(v: &str) -> bool {
    matches!(
        v,
        "#NUM!" | "#DIV/0!" | "#VALUE!" | "#REF!" | "#NAME?" | "#N/A" | "#NULL!"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: &str, ty: &str) -> (String, Conversion) {
        let i = to_input(&Cell::N { v: v.into() }, ty);
        (i.text, i.how)
    }

    #[test]
    fn numbers_keep_every_digit() {
        use Conversion::*;
        for (v, ty, want, how) in [
            ("123456789012345", "bigint", "123456789012345", Exact),
            (
                "1234567890123456",
                "bigint",
                "'1234567890123456",
                LongNumber,
            ),
            (
                "-1234567890123456",
                "bigint",
                "'-1234567890123456",
                LongNumber,
            ),
            (
                "1000000000000000000",
                "bigint",
                "'1000000000000000000",
                LongNumber,
            ),
            (
                "0.000000000000001",
                "decimal(38,15)",
                "0.000000000000001",
                Exact,
            ),
            (
                "12.500000000000000000",
                "decimal(38,18)",
                "12.500000000000000000",
                Exact,
            ),
            (
                "1234567890.1234567",
                "decimal(38,7)",
                "'1234567890.1234567",
                LongNumber,
            ),
            (
                "0.30000000000000004",
                "double",
                "0.30000000000000004",
                Exact,
            ),
            ("1e400", "decimal(38,0)", "'1e400", LongNumber),
        ] {
            assert_eq!(n(v, ty), (want.to_string(), how), "{v}");
        }
    }

    #[test]
    fn dates_are_serials_from_march_1900() {
        let d = |v: &str| to_input(&Cell::D { v: v.into() }, "date");
        assert_eq!(d("1900-03-01").text, "61");
        assert_eq!(d("2024-01-02").text, "45293");
        assert_eq!(d("2024-01-02").num_fmt, Some("yyyy-mm-dd"));
        assert_eq!(d("1900-02-28"), text("1900-02-28"));
        assert_eq!(d("1900-02-28").text, "'1900-02-28");
        assert_eq!(d("-0044-03-15").text, "'-0044-03-15");
        let t = to_input(
            &Cell::Ts {
                v: "2024-01-02T12:00:00Z".into(),
            },
            "timestamp(3)",
        );
        assert_eq!(
            (t.text.as_str(), t.num_fmt),
            ("45293.5", Some("yyyy-mm-dd hh:mm:ss"))
        );
    }

    #[test]
    fn long_text_is_cut_on_a_character() {
        let s = "ế".repeat(MAX_TEXT_CHARS + 1);
        let i = text(&s);
        assert_eq!(i.how, Conversion::Truncated);
        assert_eq!(i.text.chars().count(), MAX_TEXT_CHARS);
        assert_eq!(text(&"ế".repeat(MAX_TEXT_CHARS)).how, Conversion::Exact);
    }
}
