//! Column type detection and conversion to sheet content (spec §5.2).
//!
//! Detection is deterministic: the decimal separator and the `a/b/yyyy` date order are voted
//! over the whole sheet, then each column takes the one type every sampled value satisfies
//! (else `text`). Conversion applies the user's confirmed types; a value that fails its type is
//! stored as text and counted. Text never becomes a formula: anything IronCalc could read as a
//! formula, number, boolean or error is stored with a leading `'`.

use std::collections::{BTreeMap, HashMap};

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use super::xlsx_formats::RawFormats;
use super::{
    DateOrder, ImportColumn, ImportColumnType as T, ImportCommit, ImportError, ImportWarning,
    ImportWarningCode, RawCell, RawSheet, SheetContent, DETECT_SAMPLE,
};
use crate::sheet::content::{Grid, GridCell, StoredFrozen, StyleAttrs, MAX_COLS, MAX_ROWS};

/// Number format of imported dates and datetimes.
pub const DATE_FORMAT: &str = "yyyy-mm-dd";
pub const DATETIME_FORMAT: &str = "yyyy-mm-dd hh:mm:ss";
/// Samples shown per column in the preview.
const SAMPLES: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct Detected {
    pub columns: Vec<ImportColumn>,
    pub header: bool,
    pub date_order: DateOrder,
    /// True when a value decided the order (a part > 12); false = the `dmy` default (O10).
    pub date_order_certain: bool,
    pub decimal_sep: char,
}

/// What one value can be read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Num,
    Pct,
    Date,
    DateTime,
    Time,
    Bool,
    Text,
}

// ------------------------------------------------------------------------------ parsing text

/// A number in the given decimal separator: `(value, percent, decimals)`. Strict: the pattern
/// is validated before `f64` parsing, so `inf`, `NaN`, `0x10`, `1e` never pass. Codes with a
/// leading zero, phone numbers (`+` and 9+ digits) and integers over 15 digits are not numbers.
fn parse_number(s: &str, dec: char) -> Option<(f64, bool, usize)> {
    let thou = if dec == ',' { '.' } else { ',' };
    let s = s.trim();
    let (s, pct) = match s.strip_suffix('%') {
        Some(rest) => (rest, true),
        None => (s, false),
    };
    let (neg, plus, body) = match s.as_bytes().first()? {
        b'-' => (true, false, &s[1..]),
        b'+' => (false, true, &s[1..]),
        _ => (false, false, s),
    };
    if body.is_empty() {
        return None;
    }
    if plus && body.len() >= 9 && body.bytes().all(|b| b.is_ascii_digit()) {
        return None; // a phone number
    }
    let (mant, exp) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    if let Some(e) = exp {
        let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
        if pct
            || digits.is_empty()
            || digits.len() > 3
            || !digits.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
    }
    let mut parts = mant.split(dec);
    let int = parts.next()?;
    let frac = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if let Some(f) = frac {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let int_digits: String = if int.contains(thou) {
        if exp.is_some() {
            return None;
        }
        let groups: Vec<&str> = int.split(thou).collect();
        let first = groups[0];
        if first.is_empty() || first.len() > 3 || !first.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if !groups[1..]
            .iter()
            .all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        groups.concat()
    } else {
        if int.is_empty() || !int.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        int.to_string()
    };
    if int_digits.len() > 1 && int_digits.starts_with('0') {
        return None; // a code: 00123, 0912345678
    }
    if frac.is_none() && exp.is_none() && int_digits.trim_start_matches('0').len() > 15 {
        return None; // more digits than a number keeps
    }
    let mut norm = String::with_capacity(body.len() + 6);
    if neg {
        norm.push('-');
    }
    norm.push_str(&int_digits);
    if let Some(f) = frac {
        norm.push('.');
        norm.push_str(f);
    }
    let mut e: i32 = exp.map_or(Some(0), |e| e.parse().ok())?;
    if pct {
        e -= 2;
    }
    if e != 0 {
        norm.push('e');
        norm.push_str(&e.to_string());
    }
    let v: f64 = norm.parse().ok()?;
    v.is_finite().then_some((v, pct, frac.map_or(0, str::len)))
}

fn parse_bool(s: &str) -> Option<bool> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("true") {
        Some(true)
    } else if s.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// Split `a<sep>b<sep>c` with one separator among `/ - .`, all-digit parts.
fn date_parts(s: &str) -> Option<(&str, &str, &str)> {
    let sep = s.chars().find(|c| matches!(c, '/' | '-' | '.'))?;
    let mut it = s.split(sep);
    let (a, b, c) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    (digits(a) && digits(b) && digits(c)).then_some((a, b, c))
}

/// `HH:MM[:SS[.fff]]`.
fn parse_time(s: &str) -> Option<NaiveTime> {
    let mut it = s.split(':');
    let h: u32 = small(it.next()?, 2)?;
    let m: u32 = small(it.next()?, 2)?;
    let (sec, nanos) = match it.next() {
        None => (0, 0),
        Some(x) => {
            let (whole, frac) = match x.split_once('.') {
                Some((w, f)) => (w, Some(f)),
                None => (x, None),
            };
            let sec: u32 = small(whole, 2)?;
            let nanos = match frac {
                None => 0,
                Some(f)
                    if !f.is_empty() && f.len() <= 9 && f.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    f.parse::<u32>().ok()? * 10u32.pow(9 - f.len() as u32)
                }
                Some(_) => return None,
            };
            (sec, nanos)
        }
    };
    if it.next().is_some() {
        return None;
    }
    NaiveTime::from_hms_nano_opt(h, m, sec, nanos)
}

/// A number of at most `len` digits (at least one).
fn small(s: &str, len: usize) -> Option<u32> {
    (!s.is_empty() && s.len() <= len && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// The two leading parts of a `a/b/yyyy` date, for the order vote.
fn ambiguous_parts(s: &str) -> Option<(u32, u32)> {
    let s = s.trim();
    let date = s.split([' ', 'T']).next()?;
    let (a, b, c) = date_parts(date)?;
    (a.len() <= 2 && b.len() <= 2 && c.len() == 4)
        .then(|| Some((a.parse().ok()?, b.parse().ok()?)))?
}

/// A date (and whether it has a time part). `yyyy-mm-dd` (also `/` and `.`) is always read;
/// `a/b/yyyy` follows `order` (`Ymd` reads only year-first dates). Years before 1900 are not
/// dates (no serial).
fn parse_date(s: &str, order: DateOrder) -> Option<(NaiveDateTime, bool)> {
    let s = s.trim();
    let (date, time) = match s.find([' ', 'T']) {
        Some(i) => (&s[..i], Some(s[i + 1..].trim_start())),
        None => (s, None),
    };
    let (a, b, c) = date_parts(date)?;
    let (y, m, d) = if a.len() == 4 && b.len() <= 2 && c.len() <= 2 {
        (a, b, c)
    } else if a.len() <= 2 && b.len() <= 2 && c.len() == 4 {
        match order {
            DateOrder::Dmy => (c, b, a),
            DateOrder::Mdy => (c, a, b),
            DateOrder::Ymd => return None,
        }
    } else {
        return None;
    };
    let y: i32 = y.parse().ok()?;
    if y < 1900 {
        return None;
    }
    let day = NaiveDate::from_ymd_opt(y, m.parse().ok()?, d.parse().ok()?)?;
    match time {
        None => Some((day.and_hms_opt(0, 0, 0)?, false)),
        Some(t) => Some((day.and_time(parse_time(t)?), true)),
    }
}

// ------------------------------------------------------------------------------ detection

fn kind(cell: &RawCell, dec: char, order: DateOrder) -> Option<Kind> {
    Some(match cell {
        RawCell::Empty | RawCell::Error(_) => return None,
        RawCell::Number(_, Some(_)) => Kind::Pct,
        RawCell::Number(_, None) => Kind::Num,
        RawCell::Bool(_) => Kind::Bool,
        RawCell::Date(_, false) => Kind::Date,
        RawCell::Date(_, true) => Kind::DateTime,
        RawCell::Time(..) => Kind::Time,
        RawCell::Text(s) => text_kind(s, dec, order),
    })
}

fn text_kind(s: &str, dec: char, order: DateOrder) -> Kind {
    if s.trim_start().starts_with('=') {
        return Kind::Text;
    }
    if let Some((_, pct, _)) = parse_number(s, dec) {
        return if pct { Kind::Pct } else { Kind::Num };
    }
    if parse_bool(s).is_some() {
        return Kind::Bool;
    }
    match parse_date(s, order) {
        Some((_, false)) => Kind::Date,
        Some((_, true)) => Kind::DateTime,
        None => Kind::Text,
    }
}

/// One vote on the decimal separator from a number-like text, if it tells.
fn decimal_vote(s: &str) -> Option<char> {
    let s = s.trim();
    let s = s.strip_suffix('%').unwrap_or(s);
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    if s.is_empty()
        || !s.bytes().any(|b| b.is_ascii_digit())
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b',')
    {
        return None;
    }
    let (dots, commas) = (s.matches('.').count(), s.matches(',').count());
    let other = |c: char| if c == '.' { ',' } else { '.' };
    match (dots, commas) {
        (0, 0) => None,
        (d, c) if d > 0 && c > 0 => s.rfind(['.', ',']).and_then(|i| s[i..].chars().next()),
        (d, c) => {
            let sep = if d > 0 { '.' } else { ',' };
            if d + c > 1 {
                return Some(other(sep)); // repeated: thousands
            }
            let after = &s[s.find(sep)? + 1..];
            if after.len() == 3 {
                None // 1,234 or 1.234: could be either
            } else {
                Some(sep)
            }
        }
    }
}

fn column_letter(mut i: u32) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'A' + (i % 26) as u8);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// How a raw value reads in the preview.
pub fn display(cell: &RawCell) -> String {
    match cell {
        RawCell::Empty => String::new(),
        RawCell::Text(s) => s.clone(),
        RawCell::Number(v, _) => number_text(*v),
        RawCell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        RawCell::Date(dt, false) => dt.format("%Y-%m-%d").to_string(),
        RawCell::Date(dt, true) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        RawCell::Time(v, _) => time_text(*v),
        RawCell::Error(e) => e.clone(),
    }
}

/// `0.375` → `09:00:00`; hours go on past a day (`1.25` → `30:00:00`).
fn time_text(v: f64) -> String {
    let s = (v.abs() * 86_400.0).round() as u64;
    let sign = if v < 0.0 && s > 0 { "-" } else { "" };
    format!("{sign}{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A time has no type of its own: it is a number, or, among dates, a date and time.
fn column_type(kinds: &[Kind]) -> T {
    if kinds.is_empty() {
        return T::Text;
    }
    let all = |f: &dyn Fn(Kind) -> bool| kinds.iter().all(|k| f(*k));
    if all(&|k| k == Kind::Bool) {
        T::Boolean
    } else if all(&|k| k == Kind::Pct) {
        T::Percent
    } else if all(&|k| matches!(k, Kind::Num | Kind::Pct | Kind::Time)) {
        T::Number
    } else if all(&|k| k == Kind::Date) {
        T::Date
    } else if all(&|k| matches!(k, Kind::Date | Kind::DateTime | Kind::Time)) {
        T::Datetime
    } else {
        T::Text
    }
}

pub fn detect(sheet: &RawSheet) -> Detected {
    let width = sheet.width();
    // Sheet-wide votes: decimal separator and `a/b/yyyy` order.
    let (mut dot, mut comma, mut dmy, mut mdy) = (0u64, 0u64, 0u64, 0u64);
    for row in &sheet.rows {
        for cell in row {
            if let RawCell::Text(s) = cell {
                match decimal_vote(s) {
                    Some('.') => dot += 1,
                    Some(_) => comma += 1,
                    None => {}
                }
                if let Some((a, b)) = ambiguous_parts(s) {
                    if a > 12 && b <= 12 {
                        dmy += 1;
                    } else if b > 12 && a <= 12 {
                        mdy += 1;
                    }
                }
            }
        }
    }
    let decimal_sep = if comma > dot { ',' } else { '.' };
    let date_order = if mdy > dmy {
        DateOrder::Mdy
    } else {
        DateOrder::Dmy
    };
    let date_order_certain = dmy + mdy > 0;

    // Header: more than one row, and row 1 is all plain text.
    let header = sheet.rows.len() > 1
        && sheet.rows.first().is_some_and(|r| {
            r.iter().any(|c| !c.is_empty())
                && r.iter().all(|c| match c {
                    RawCell::Empty => true,
                    RawCell::Text(s) => text_kind(s, decimal_sep, date_order) == Kind::Text,
                    _ => false,
                })
        });
    let data = if header { 1 } else { 0 };

    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut taken: std::collections::HashSet<String> = Default::default();
    let mut columns = Vec::with_capacity(width);
    for col in 0..width {
        let idx = col as u32;
        let base = if header {
            match sheet.rows[0].get(col) {
                Some(c) if !c.is_empty() => display(c).trim().to_string(),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let base = if base.is_empty() {
            column_letter(idx)
        } else {
            base
        };
        let lower = base.to_lowercase();
        let n = seen.entry(lower.clone()).or_insert(0);
        *n += 1;
        let mut name = if *n == 1 {
            base.clone()
        } else {
            format!("{base} ({n})")
        };
        while !taken.insert(name.to_lowercase()) {
            *n += 1;
            name = format!("{base} ({n})");
        }

        let mut kinds = Vec::new();
        let mut samples = Vec::new();
        for row in sheet.rows.iter().skip(data) {
            let Some(cell) = row.get(col) else { continue };
            if cell.is_empty() {
                continue;
            }
            if samples.len() < SAMPLES {
                samples.push(display(cell));
            }
            if let Some(k) = kind(cell, decimal_sep, date_order) {
                kinds.push(k);
                if kinds.len() >= DETECT_SAMPLE {
                    break;
                }
            }
        }
        let detected = column_type(&kinds);
        let settings = Settings {
            dec: decimal_sep,
            order: date_order,
        };
        let mismatches = sheet
            .rows
            .iter()
            .skip(data)
            .filter_map(|r| r.get(col))
            .filter(|c| matches!(typed(c, detected, &settings), Typed::Mismatch(_)))
            .count();
        columns.push(ImportColumn {
            index: idx,
            name,
            detected,
            samples,
            mismatches: u32::try_from(mismatches).unwrap_or(u32::MAX),
        });
    }
    Detected {
        columns,
        header,
        date_order,
        date_order_certain,
        decimal_sep,
    }
}

// ------------------------------------------------------------------------------ conversion

pub(super) struct Settings {
    dec: char,
    order: DateOrder,
}

impl Settings {
    pub(super) fn of(commit: &ImportCommit) -> Self {
        Self {
            dec: commit.decimal_sep,
            order: commit.date_order,
        }
    }
}

/// One converted cell.
pub(super) enum Typed {
    Blank,
    /// An input and its number format.
    Value(String, Option<String>),
    /// Did not fit the confirmed type; stored as this text input.
    Mismatch(String),
}

/// `-0` → `0`; plain decimals, exponent only for very large or small values.
pub fn number_text(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let a = v.abs();
    if !(1e-7..1e21).contains(&a) {
        format!("{v:e}")
    } else {
        format!("{v}")
    }
}

/// Text as a text input: a leading `'` when IronCalc could read it as anything else (formula,
/// number, boolean, error, or an already-quoted text).
pub fn text_input(s: &str) -> String {
    let t = s.trim_start();
    let typed = t.starts_with(['=', '\'', '+', '-', '#', '@'])
        || s.chars().any(|c| c.is_ascii_digit())
        || t.trim_end().eq_ignore_ascii_case("true")
        || t.trim_end().eq_ignore_ascii_case("false");
    if typed {
        format!("'{s}")
    } else {
        s.to_string()
    }
}

/// Excel 1900-system serial of a date-time (with the fake 1900-02-29 counted, as Excel does).
pub(crate) fn serial(dt: &NaiveDateTime, with_time: bool) -> Option<f64> {
    let d = dt.date();
    let march = NaiveDate::from_ymd_opt(1900, 3, 1)?;
    let base = if d < march {
        NaiveDate::from_ymd_opt(1899, 12, 31)?
    } else {
        NaiveDate::from_ymd_opt(1899, 12, 30)?
    };
    let days = (d - base).num_days();
    if days < 1 {
        return None;
    }
    let mut v = days as f64;
    if with_time {
        let ms = u64::from(dt.num_seconds_from_midnight()) * 1000
            + u64::from(dt.nanosecond() / 1_000_000);
        v += ms as f64 / 86_400_000.0;
    }
    Some(v)
}

fn percent_format(decimals: usize) -> String {
    if decimals == 0 {
        "0%".into()
    } else {
        format!("0.{}%", "0".repeat(decimals.min(10)))
    }
}

fn date_value(dt: &NaiveDateTime, ty: T) -> Option<Typed> {
    let with_time = ty == T::Datetime;
    let v = serial(dt, with_time)?;
    let fmt = if with_time {
        DATETIME_FORMAT
    } else {
        DATE_FORMAT
    };
    Some(Typed::Value(number_text(v), Some(fmt.into())))
}

pub(super) fn typed(cell: &RawCell, ty: T, st: &Settings) -> Typed {
    let fit = match (cell, ty) {
        (RawCell::Empty, _) => return Typed::Blank,
        // Errors stay errors whatever the type.
        (RawCell::Error(e), _) => return Typed::Value(e.clone(), None),
        // `=…` is always text (S4-14).
        (RawCell::Text(s), T::Text) => Some(Typed::Value(text_input(s), None)),
        (RawCell::Text(s), _) if s.trim_start().starts_with('=') => None,
        (c, T::Text) => Some(Typed::Value(text_input(&display(c)), None)),

        (RawCell::Number(v, fmt), T::Number) => Some(Typed::Value(number_text(*v), fmt.clone())),
        (RawCell::Number(v, fmt), T::Percent) => Some(Typed::Value(
            number_text(*v),
            Some(fmt.clone().unwrap_or_else(|| percent_format(0))),
        )),
        (RawCell::Text(s), T::Number) => parse_number(s, st.dec)
            .map(|(v, pct, dec)| Typed::Value(number_text(v), pct.then(|| percent_format(dec)))),
        (RawCell::Text(s), T::Percent) => parse_number(s, st.dec)
            .filter(|(_, pct, _)| *pct)
            .map(|(v, _, dec)| Typed::Value(number_text(v), Some(percent_format(dec)))),

        (RawCell::Date(dt, _), T::Date | T::Datetime) => date_value(dt, ty),
        (RawCell::Time(v, fmt), T::Number | T::Datetime) => {
            Some(Typed::Value(number_text(*v), Some(fmt.clone())))
        }
        (RawCell::Time(v, _), T::Percent) => {
            Some(Typed::Value(number_text(*v), Some(percent_format(0))))
        }
        (RawCell::Text(s), T::Date | T::Datetime) => {
            parse_date(s, st.order).and_then(|(dt, _)| date_value(&dt, ty))
        }

        (RawCell::Bool(b), T::Boolean) => Some(Typed::Value(bool_text(*b), None)),
        (RawCell::Text(s), T::Boolean) => parse_bool(s).map(|b| Typed::Value(bool_text(b), None)),
        _ => None,
    };
    fit.unwrap_or_else(|| Typed::Mismatch(text_input(&display(cell))))
}

fn bool_text(b: bool) -> String {
    if b { "TRUE" } else { "FALSE" }.into()
}

fn refuse(message: &'static str) -> ImportError {
    ImportError::Format(message)
}

/// Build the new tab's content from the whole sheet and the confirmed columns.
pub fn convert(
    sheet: &RawSheet,
    commit: &ImportCommit,
) -> Result<(SheetContent, Vec<ImportWarning>), ImportError> {
    convert_with_formats(sheet, commit, None)
}

/// [`convert`], then the file's formats on top (G7b B6).
pub fn convert_with_formats(
    sheet: &RawSheet,
    commit: &ImportCommit,
    formats: Option<&RawFormats>,
) -> Result<(SheetContent, Vec<ImportWarning>), ImportError> {
    let width = sheet.width();
    if commit.columns.is_empty() {
        return Err(refuse("Choose at least one column to import."));
    }
    if commit.columns.iter().any(|c| c.index as usize >= width) {
        return Err(refuse("A chosen column is not in this file."));
    }
    if !matches!(commit.decimal_sep, '.' | ',') {
        return Err(refuse("The decimal separator must be . or ,"));
    }
    let st = Settings::of(commit);
    let skip = usize::from(commit.header);
    let data_rows = sheet.rows.len().saturating_sub(skip) as u64;
    let out_rows = data_rows + u64::from(commit.header);
    let out_cols = commit.columns.len() as u64;
    if out_rows > u64::from(MAX_ROWS) || out_cols > u64::from(MAX_COLS) {
        return Err(ImportError::TooBig {
            rows: out_rows,
            cols: out_cols,
            max_rows: MAX_ROWS,
            max_cols: MAX_COLS,
        });
    }

    let mut grid = Grid::default();
    let mut first = 0u32;
    if commit.header {
        let bold = StyleAttrs {
            b: true,
            ..StyleAttrs::default()
        };
        for (j, c) in commit.columns.iter().enumerate() {
            let name = if c.name.trim().is_empty() {
                column_letter(j as u32)
            } else {
                c.name.clone()
            };
            grid.cells.insert(
                (0, j as u32),
                GridCell {
                    input: text_input(&name),
                    style: bold.clone(),
                },
            );
        }
        grid.frozen = StoredFrozen {
            columns: 0,
            rows: 1,
        };
        first = 1;
    }

    let mut mismatches: BTreeMap<u32, u64> = BTreeMap::new();
    for (i, row) in sheet.rows.iter().skip(skip).enumerate() {
        let r = first + i as u32;
        for (j, c) in commit.columns.iter().enumerate() {
            let Some(cell) = row.get(c.index as usize) else {
                continue;
            };
            let (input, fmt) = match typed(cell, c.r#type, &st) {
                Typed::Blank => continue,
                Typed::Value(input, fmt) => (input, fmt),
                Typed::Mismatch(input) => {
                    *mismatches.entry(j as u32).or_default() += 1;
                    (input, None)
                }
            };
            grid.cells.insert(
                (r, j as u32),
                GridCell {
                    input,
                    style: StyleAttrs {
                        num_fmt: fmt,
                        ..StyleAttrs::default()
                    },
                },
            );
        }
    }

    let mut warnings = sheet.warnings.clone();
    for (col, n) in mismatches {
        let name = &commit.columns[col as usize].name;
        warnings.push(ImportWarning {
            code: ImportWarningCode::ImportTypeMismatch,
            message: format!("{n} cells in \u{201c}{name}\u{201d} did not match the column type and were kept as text."),
            column: Some(col),
            count: Some(n),
        });
    }
    if let Some(f) = formats {
        warnings.extend(super::formats::apply(&mut grid, f, sheet, commit));
    }
    Ok((grid.to_content(), warnings))
}

/// Note on a preview cell that does not fit its column type (spec §5.2: shown red; the commit
/// keeps it as text).
pub const MISMATCH_NOTE: &str = "Doesn't match the column type; it will be imported as text.";

/// How a raw value shows in the preview when its column is read as `ty` (spec §5.1 "first 20
/// rows as typed cells"). Text shows exactly as in the file; a value that fails `ty` is an error
/// cell carrying its text and [`MISMATCH_NOTE`].
pub fn preview_cell(cell: &RawCell, ty: T, dec: char, order: DateOrder) -> crate::dto::Cell {
    use crate::dto::Cell;
    let input = match typed(cell, ty, &Settings { dec, order }) {
        Typed::Blank => return Cell::Null,
        Typed::Mismatch(_) => {
            return Cell::E {
                v: display(cell),
                m: Some(MISMATCH_NOTE.into()),
            }
        }
        Typed::Value(input, _) => input,
    };
    match (cell, ty) {
        (RawCell::Error(e), _) => Cell::E {
            v: e.clone(),
            m: None,
        },
        (_, T::Text) => Cell::S { v: display(cell) },
        (_, T::Number | T::Percent) => Cell::N { v: input },
        (_, T::Boolean) => Cell::B { v: input == "TRUE" },
        (RawCell::Time(..), T::Datetime) => Cell::Ts { v: display(cell) },
        (_, T::Date | T::Datetime) => {
            let dt = match cell {
                RawCell::Date(dt, _) => Some(*dt),
                RawCell::Text(s) => parse_date(s, order).map(|(dt, _)| dt),
                _ => None,
            };
            match dt {
                Some(dt) if ty == T::Date => Cell::D {
                    v: dt.format("%Y-%m-%d").to_string(),
                },
                Some(dt) => Cell::Ts {
                    v: dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
                },
                None => Cell::S { v: display(cell) },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(parse_number("1.234,5", ','), Some((1234.5, false, 1)));
        assert_eq!(parse_number("12,5%", ','), Some((0.125, true, 1)));
        assert_eq!(parse_number("1e5", '.'), Some((100000.0, false, 0)));
        assert_eq!(parse_number("+5", '.'), Some((5.0, false, 0)));
        for bad in [
            "inf", "NaN", "1.2.3", "0x10", "1e", "--1", "+", "00123", ".5", "5.", "1,23",
        ] {
            assert_eq!(parse_number(bad, '.'), None, "{bad}");
        }
    }

    #[test]
    fn votes_and_letters() {
        assert_eq!(decimal_vote("1.234,5"), Some(','));
        assert_eq!(decimal_vote("2,000,000"), Some('.'));
        assert_eq!(decimal_vote("1,234"), None);
        assert_eq!(decimal_vote("12,25"), Some(','));
        assert_eq!(column_letter(0), "A");
        assert_eq!(column_letter(25), "Z");
        assert_eq!(column_letter(26), "AA");
        assert_eq!(column_letter(701), "ZZ");
    }

    #[test]
    fn serials_and_text() {
        let dt = |y, m, d| {
            NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
        };
        assert_eq!(serial(&dt(1900, 1, 1), false), Some(1.0));
        assert_eq!(serial(&dt(1900, 2, 28), false), Some(59.0));
        assert_eq!(serial(&dt(1900, 3, 1), false), Some(61.0));
        assert_eq!(serial(&dt(2024, 2, 28), false), Some(45350.0));
        assert_eq!(text_input("=1+1"), "'=1+1");
        assert_eq!(text_input(" =1"), "' =1");
        assert_eq!(text_input("abc"), "abc");
        assert_eq!(number_text(-0.0), "0");
    }
}
