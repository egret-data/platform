//! Fill series rules (S2-9): what the fill handle puts after a run of typed values.
//!
//! [`extend`] continues `src` (in fill order) for `n` cells, or answers `None` when no rule fits
//! and the fill repeats the source. Rules, first match wins:
//!
//! - numbers: one number repeats, or counts up by 1 with `series` (Ctrl); two or more follow
//!   their linear trend (least squares, as Excel);
//! - dates `YYYY-MM-DD` or `M/D/YYYY`, by day (or the constant step between them);
//! - `Q1` … `Q4`, wrapping to `Q1`;
//! - weekdays `Mon`/`Monday` and months `Jan`/`January`, wrapping, keeping the case style;
//! - text ending in a number (`Item1`, `Item09`), keeping zero padding.
//!
//! Without `series`, a single number repeats and every other rule still counts; with `series`
//! every rule counts. Formulas never reach here: the fill copies them with relative refs shifted.

use chrono::{Days, NaiveDate};

const DAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// Values for the `n` cells after `src`, or `None` to repeat `src`.
pub fn extend(src: &[&str], n: usize, series: bool) -> Option<Vec<String>> {
    if src.is_empty()
        || src
            .iter()
            .any(|s| s.trim().is_empty() || s.starts_with('='))
    {
        return None;
    }
    numbers(src, n, series)
        .or_else(|| dates(src, n))
        .or_else(|| quarters(src, n))
        .or_else(|| names(src, n, &DAYS))
        .or_else(|| names(src, n, &MONTHS))
        .or_else(|| numbered_text(src, n))
}

fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    let digits = t.trim_start_matches(['+', '-']);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Shortest decimal text, rounding away binary noise (`0.1 + 0.2` gives `0.3`).
fn number_text(v: f64) -> String {
    let s = format!("{:.10}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s.to_string()
    }
}

/// Least-squares line through `(i, ys[i])`: (intercept, slope).
fn trend(ys: &[f64]) -> (f64, f64) {
    let m = ys.len() as f64;
    let mx = (m - 1.0) / 2.0;
    let my = ys.iter().sum::<f64>() / m;
    let (mut num, mut den) = (0.0, 0.0);
    for (i, y) in ys.iter().enumerate() {
        let dx = i as f64 - mx;
        num += dx * (y - my);
        den += dx * dx;
    }
    let slope = if den == 0.0 { 0.0 } else { num / den };
    (my - slope * mx, slope)
}

fn numbers(src: &[&str], n: usize, series: bool) -> Option<Vec<String>> {
    let ys: Vec<f64> = src.iter().map(|s| parse_number(s)).collect::<Option<_>>()?;
    if ys.len() == 1 {
        if !series {
            return Some(vec![src[0].to_string(); n]);
        }
        return Some((1..=n).map(|k| number_text(ys[0] + k as f64)).collect());
    }
    let (a, b) = trend(&ys);
    let m = ys.len();
    Some((m..m + n).map(|k| number_text(a + b * k as f64)).collect())
}

/// The constant step between consecutive values, if there is one (1 for a single value).
fn constant_step(xs: &[i64]) -> Option<i64> {
    if xs.len() == 1 {
        return Some(1);
    }
    let step = xs[1] - xs[0];
    xs.windows(2).all(|w| w[1] - w[0] == step).then_some(step)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DateForm {
    Iso,
    /// `M/D/YYYY`; `true` when the month or day was written zero-padded.
    Us(bool),
}

fn parse_date(s: &str) -> Option<(NaiveDate, DateForm)> {
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if s.len() == 10 {
            return Some((d, DateForm::Iso));
        }
    }
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() == 3 && parts[2].len() == 4 && parts.iter().all(|p| !p.is_empty()) {
        let (m, d, y) = (
            parts[0].parse().ok()?,
            parts[1].parse().ok()?,
            parts[2].parse().ok()?,
        );
        let padded = parts[..2]
            .iter()
            .any(|p| p.len() == 2 && p.starts_with('0'));
        return NaiveDate::from_ymd_opt(y, m, d).map(|x| (x, DateForm::Us(padded)));
    }
    None
}

fn date_text(d: NaiveDate, form: DateForm) -> String {
    match form {
        DateForm::Iso => d.format("%Y-%m-%d").to_string(),
        DateForm::Us(true) => d.format("%m/%d/%Y").to_string(),
        DateForm::Us(false) => d.format("%-m/%-d/%Y").to_string(),
    }
}

fn dates(src: &[&str], n: usize) -> Option<Vec<String>> {
    let parsed: Vec<(NaiveDate, DateForm)> = src
        .iter()
        .map(|s| parse_date(s.trim()))
        .collect::<Option<_>>()?;
    let form = parsed.last()?.1;
    let epoch = NaiveDate::from_ymd_opt(1900, 1, 1)?;
    let days: Vec<i64> = parsed
        .iter()
        .map(|(d, _)| d.signed_duration_since(epoch).num_days())
        .collect();
    let step = constant_step(&days)?;
    let last = parsed.last()?.0;
    (1..=n as i64)
        .map(|k| {
            let delta = step * k;
            let d = if delta >= 0 {
                last.checked_add_days(Days::new(delta as u64))
            } else {
                last.checked_sub_days(Days::new(delta.unsigned_abs()))
            }?;
            Some(date_text(d, form))
        })
        .collect()
}

fn quarters(src: &[&str], n: usize) -> Option<Vec<String>> {
    let qs: Vec<(char, i64)> = src
        .iter()
        .map(|s| {
            let mut it = s.chars();
            match (it.next(), it.next(), it.next()) {
                (Some(q @ ('Q' | 'q')), Some(d @ '1'..='4'), None) => {
                    Some((q, i64::from(d as u8 - b'0')))
                }
                _ => None,
            }
        })
        .collect::<Option<_>>()?;
    let step = constant_step(&qs.iter().map(|x| x.1).collect::<Vec<_>>())?;
    let (q, last) = *qs.last()?;
    Some(
        (1..=n as i64)
            .map(|k| format!("{q}{}", (last - 1 + step * k).rem_euclid(4) + 1))
            .collect(),
    )
}

#[derive(Clone, Copy)]
enum Case {
    Upper,
    Lower,
    Title,
}

fn case_of(s: &str) -> Case {
    if s.chars().all(|c| !c.is_lowercase()) {
        Case::Upper
    } else if s.chars().all(|c| !c.is_uppercase()) {
        Case::Lower
    } else {
        Case::Title
    }
}

fn with_case(s: &str, case: Case) -> String {
    match case {
        Case::Upper => s.to_uppercase(),
        Case::Lower => s.to_lowercase(),
        Case::Title => {
            let mut c = s.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

/// Index in `list` and whether the short (3-letter) form was used.
fn name_index(s: &str, list: &[&str]) -> Option<(usize, bool)> {
    let low = s.trim().to_lowercase();
    list.iter().enumerate().find_map(|(i, full)| {
        if low == *full {
            Some((i, false))
        } else if low.len() == 3 && full.starts_with(&low) {
            Some((i, true))
        } else {
            None
        }
    })
}

fn names(src: &[&str], n: usize, list: &[&str]) -> Option<Vec<String>> {
    let idx: Vec<(usize, bool)> = src
        .iter()
        .map(|s| name_index(s, list))
        .collect::<Option<_>>()?;
    let step = constant_step(&idx.iter().map(|x| x.0 as i64).collect::<Vec<_>>())?;
    let last = src.last()?.trim();
    let (at, short) = *idx.last()?;
    let case = case_of(last);
    let len = list.len() as i64;
    Some(
        (1..=n as i64)
            .map(|k| {
                let full = list[(at as i64 + step * k).rem_euclid(len) as usize];
                let word = if short { &full[..3] } else { full };
                with_case(word, case)
            })
            .collect(),
    )
}

/// `Item09` → ("Item", 9, 2 digits).
fn split_number(s: &str) -> Option<(&str, i64, usize)> {
    let digits = s.chars().rev().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits == s.len() || digits > 15 {
        return None;
    }
    let (prefix, num) = s.split_at(s.len() - digits);
    Some((prefix, num.parse().ok()?, digits))
}

fn numbered_text(src: &[&str], n: usize) -> Option<Vec<String>> {
    let parts: Vec<(&str, i64, usize)> = src
        .iter()
        .map(|s| split_number(s.trim_end()))
        .collect::<Option<_>>()?;
    let prefix = parts[0].0;
    if parts.iter().any(|p| p.0 != prefix) {
        return None;
    }
    let step = constant_step(&parts.iter().map(|p| p.1).collect::<Vec<_>>())?;
    let (_, last, width) = *parts.last()?;
    let text = src.last()?.trim_end();
    let pad = width > 1 && text[text.len() - width..].starts_with('0');
    Some(
        (1..=n as i64)
            .map(|k| {
                let v = (last + step * k).abs();
                if pad {
                    format!("{prefix}{v:0width$}")
                } else {
                    format!("{prefix}{v}")
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext(src: &[&str], n: usize, series: bool) -> Option<Vec<String>> {
        extend(src, n, series)
    }

    fn v(xs: &[&str]) -> Option<Vec<String>> {
        Some(xs.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn numbers_copy_alone_count_with_ctrl_and_follow_a_trend() {
        assert_eq!(ext(&["1"], 2, false), v(&["1", "1"]));
        assert_eq!(ext(&["1"], 2, true), v(&["2", "3"]));
        assert_eq!(ext(&["1", "3"], 2, false), v(&["5", "7"]));
        assert_eq!(ext(&["3", "1"], 2, false), v(&["-1", "-3"]));
        assert_eq!(ext(&["0.1", "0.2"], 2, false), v(&["0.3", "0.4"]));
        assert_eq!(ext(&["1", "2", "4"], 1, false), v(&["5.3333333333"]));
    }

    #[test]
    fn dates_go_by_day_or_by_their_step() {
        assert_eq!(
            ext(&["2026-02-27"], 3, false),
            v(&["2026-02-28", "2026-03-01", "2026-03-02"])
        );
        assert_eq!(
            ext(&["2026-01-01", "2026-01-08"], 1, false),
            v(&["2026-01-15"])
        );
        assert_eq!(ext(&["12/31/2026"], 1, false), v(&["1/1/2027"]));
        assert_eq!(ext(&["01/09/2026"], 1, false), v(&["01/10/2026"]));
    }

    #[test]
    fn quarters_wrap_at_q4() {
        assert_eq!(ext(&["Q4"], 2, false), v(&["Q1", "Q2"]));
        assert_eq!(ext(&["q2"], 1, false), v(&["q3"]));
        assert_eq!(ext(&["Q1", "Q3"], 2, false), v(&["Q1", "Q3"]));
    }

    #[test]
    fn weekdays_and_months_wrap_and_keep_their_case() {
        assert_eq!(ext(&["Mon"], 2, false), v(&["Tue", "Wed"]));
        assert_eq!(ext(&["Sun"], 1, false), v(&["Mon"]));
        assert_eq!(ext(&["SATURDAY"], 2, false), v(&["SUNDAY", "MONDAY"]));
        assert_eq!(ext(&["dec"], 1, false), v(&["jan"]));
        assert_eq!(ext(&["January"], 1, true), v(&["February"]));
        assert_eq!(ext(&["Jan", "Mar"], 2, false), v(&["May", "Jul"]));
    }

    #[test]
    fn numbered_text_counts_and_keeps_padding() {
        assert_eq!(ext(&["Item1"], 2, false), v(&["Item2", "Item3"]));
        assert_eq!(ext(&["Item09"], 2, false), v(&["Item10", "Item11"]));
        assert_eq!(ext(&["Row 005"], 1, false), v(&["Row 006"]));
        assert_eq!(ext(&["A1", "A3"], 1, false), v(&["A5"]));
        assert_eq!(ext(&["A1", "B2"], 1, false), None);
    }

    #[test]
    fn no_rule_repeats() {
        assert_eq!(ext(&["abc"], 2, false), None);
        assert_eq!(ext(&["1", "x"], 2, false), None);
        assert_eq!(ext(&["Mon", "Wed", "Thu"], 1, false), None);
        assert_eq!(ext(&["=A1"], 1, true), None);
        assert_eq!(ext(&[""], 1, true), None);
    }
}
