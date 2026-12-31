//! Conditional formatting rules (G7b B1): the rule model and a pure evaluator.
//!
//! No engine and no I/O: callers hand in a cell's calculated value and get back whether a rule
//! matches, the colour a scale gives it, and the style the matching rules merge to. Rule numbers
//! are decimal strings and compare exactly ([`cmp_decimal`]); only colour scales use `f64`,
//! because their output is a colour, not a yes or no.
//!
//! - Number rules match numbers and dates (as serials), never text, booleans, blanks or errors.
//!   `between` includes both ends and takes them in either order.
//! - Text rules ignore case and match text only; `*` and `?` are ordinary characters.
//! - Empty matches a blank cell and `""`; a space is not empty.
//! - Formula and Scale never match here: B3 evaluates formulas, [`scale_color`] paints scales.
//! - Rules run in list order; per property the first matching rule wins; `stop` ends the cell.
//!
//! The types are part of the API (B2) and are re-exported by `dto.rs`; what a stored rule may
//! hold is checked in [`crate::sheet::cond_rules`].

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::dto::CellRange;

/// One conditional formatting rule. A sheet tab has a list for its cells and every table its own;
/// the list order is the priority: the first rule that sets a property wins it.
///
/// Everyone who can open the workbook can read its rules, thresholds included. The colours are
/// worked out for each viewer from the values they may see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CondRule {
    /// Made by the client, unique in its list: 1 to 32 characters of `a-z`, `0-9` and `_`, such
    /// as `cf_1a2b3c4d`.
    #[schema(min_length = 1, max_length = 32)]
    pub id: String,
    pub target: CondTarget,
    pub when: CondWhen,
    /// What a matching cell looks like, at least one property; absent for a `scale`, which has
    /// its own colours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<CondStyle>,
    /// No later rule runs for a cell this one matches. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop: bool,
}

/// What a rule colours: `cells` in a sheet's list, `columns` in a table's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CondTarget {
    Cells {
        #[schema(min_items = 1, max_items = 20)]
        ranges: Vec<CellRange>,
    },
    /// Source or calculated column ids of the table.
    Columns {
        #[schema(min_items = 1, max_items = 20)]
        columns: Vec<String>,
    },
}

/// When a rule applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CondWhen {
    /// Numbers and dates (as serial numbers); never text, booleans, blanks or errors.
    Number {
        op: NumOp,
        /// A decimal such as `50000` or `-1.5`, compared exactly.
        a: String,
        /// The other end, for `between` and `not_between` only; both ends count as between and
        /// may come in either order.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        b: Option<String>,
    },
    /// Text only, ignoring case; `*` and `?` are ordinary characters. At most 255 characters.
    Text {
        op: TextOp,
        value: String,
    },
    /// A blank cell or `""`; a space is not empty.
    Empty,
    NotEmpty,
    /// Sheet cells only. Written for the top-left cell of the first range and shifted for the
    /// others like a copied formula; `TRUE` or a number other than 0 matches. At most 255
    /// characters, a cell reference counting as two however long it is.
    Formula {
        formula: String,
    },
    /// Colours between two or three points. A table takes no `percentile`.
    Scale {
        min: ScalePoint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mid: Option<ScalePoint>,
        max: ScalePoint,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = CondNumOp)]
pub enum NumOp {
    Gt,
    Gte,
    Lt,
    Lte,
    Eq,
    Ne,
    Between,
    NotBetween,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = CondTextOp)]
pub enum TextOp {
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Equals,
}

/// One end (or the middle) of a colour scale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = CondScalePoint)]
pub struct ScalePoint {
    pub kind: PointKind,
    /// A decimal for `number`, 0 to 100 for `percent` and `percentile`; absent for `min` and
    /// `max`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// `#rrggbb`, lower case.
    pub color: String,
}

/// `min` is only for the low end of a scale and `max` only for the high end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = CondPointKind)]
pub enum PointKind {
    Min,
    Max,
    Number,
    Percent,
    Percentile,
}

/// The properties a rule sets; an absent one is left as it is. Colours are `#rrggbb`, lower case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub struct CondStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub i: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub u: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
}

/// Alternating colours of a range of sheet cells. The rows take `first` and `second` in turn,
/// from the row after the header when there is one. Colours are `#rrggbb`, lower case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Banding {
    /// Made by the client, unique on the sheet: as [`CondRule::id`].
    #[schema(min_length = 1, max_length = 32)]
    pub id: String,
    pub range: CellRange,
    /// The colour of the first row, when that row is a header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub first: String,
    pub second: String,
}

/// A cell's calculated value as a rule sees it. Numbers (and dates, as serials) are decimal
/// strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CondValue<'a> {
    Empty,
    Number(&'a str),
    Text(&'a str),
    Bool(bool),
    Error,
}

/// The values a scale's points resolve to over the viewer's values in the range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleEnds {
    pub min: f64,
    pub mid: Option<f64>,
    pub max: f64,
}

/// Whether a simple rule matches `value`. `Formula` and `Scale` always answer `false`: B3
/// evaluates formulas and [`scale_color`] paints scales.
pub fn matches(when: &CondWhen, value: &CondValue<'_>) -> bool {
    match when {
        CondWhen::Number { op, a, b } => {
            let CondValue::Number(v) = *value else {
                return false;
            };
            number_matches(*op, v, a, b.as_deref()).unwrap_or(false)
        }
        CondWhen::Text { op, value: needle } => {
            let CondValue::Text(v) = *value else {
                return false;
            };
            let (hay, needle) = (v.to_lowercase(), needle.to_lowercase());
            match op {
                TextOp::Contains => hay.contains(&needle),
                TextOp::NotContains => !hay.contains(&needle),
                TextOp::StartsWith => hay.starts_with(&needle),
                TextOp::EndsWith => hay.ends_with(&needle),
                TextOp::Equals => hay == needle,
            }
        }
        CondWhen::Empty => is_empty(value),
        CondWhen::NotEmpty => !is_empty(value),
        CondWhen::Formula { .. } | CondWhen::Scale { .. } => false,
    }
}

fn is_empty(value: &CondValue<'_>) -> bool {
    matches!(value, CondValue::Empty | CondValue::Text(""))
}

/// `None` when the value or a threshold is not a decimal, or a range rule lacks `b`.
fn number_matches(op: NumOp, v: &str, a: &str, b: Option<&str>) -> Option<bool> {
    let va = cmp_decimal(v, a)?;
    Some(match op {
        NumOp::Gt => va == Ordering::Greater,
        NumOp::Gte => va != Ordering::Less,
        NumOp::Lt => va == Ordering::Less,
        NumOp::Lte => va != Ordering::Greater,
        NumOp::Eq => va == Ordering::Equal,
        NumOp::Ne => va != Ordering::Equal,
        NumOp::Between | NumOp::NotBetween => {
            let b = b?;
            let vb = cmp_decimal(v, b)?;
            let (lo, hi) = if cmp_decimal(a, b)? == Ordering::Greater {
                (vb, va)
            } else {
                (va, vb)
            };
            let inside = lo != Ordering::Less && hi != Ordering::Greater;
            inside == (op == NumOp::Between)
        }
    })
}

/// The colour a scale gives `value`, or `None` for anything but a number, a rule that is not a
/// scale, or a colour that is not `#rrggbb`. Outside the ends the end colour holds; when the
/// ends are equal the minimum colour is used. Channels are linear, rounded half up.
pub fn scale_color(when: &CondWhen, ends: &ScaleEnds, value: &CondValue<'_>) -> Option<String> {
    let CondWhen::Scale { min, mid, max } = when else {
        return None;
    };
    let CondValue::Number(v) = *value else {
        return None;
    };
    let v = finite(v)?;
    let lo = parse_color(&min.color)?;
    let hi = parse_color(&max.color)?;
    let middle = match (mid, ends.mid) {
        (Some(p), Some(at)) => Some((parse_color(&p.color)?, at)),
        _ => None,
    };
    let rgb = if ends.max <= ends.min || v <= ends.min {
        lo
    } else if v >= ends.max {
        hi
    } else {
        match middle {
            Some((mc, at)) if v <= at => lerp(lo, mc, share(v, ends.min, at)),
            Some((mc, at)) => lerp(mc, hi, share(v, at, ends.max)),
            None => lerp(lo, hi, share(v, ends.min, ends.max)),
        }
    };
    Some(format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]))
}

/// Resolves a scale's points over the viewer's numbers in the range, `sorted` ascending.
/// `None` for an empty range, a rule that is not a scale, or a point without a usable value
/// (`percent` and `percentile` take 0–100). A maximum below the minimum is raised to it and
/// the middle is clamped between them.
pub fn scale_ends(when: &CondWhen, sorted: &[f64]) -> Option<ScaleEnds> {
    let CondWhen::Scale { min, mid, max } = when else {
        return None;
    };
    let min = resolve_point(min, sorted)?;
    let max = resolve_point(max, sorted)?.max(min);
    // `max(min).min(max)`, not `clamp`: `clamp` panics on a NaN bound, and the ends are finite
    // for every finite input (see `resolve_point`), but a panic here would take the sheet down.
    let mid = match mid {
        Some(p) => Some(resolve_point(p, sorted)?.max(min).min(max)),
        None => None,
    };
    Some(ScaleEnds { min, mid, max })
}

fn resolve_point(p: &ScalePoint, sorted: &[f64]) -> Option<f64> {
    let (&lo, &hi) = (sorted.first()?, sorted.last()?);
    let value = || p.value.as_deref().and_then(finite);
    let share = || {
        value()
            .filter(|x| (0.0..=100.0).contains(x))
            .map(|x| x / 100.0)
    };
    // Every answer is finite: data spanning ±1.7e308 must not make an infinite spread (`hi - lo`)
    // and then NaN (`inf × 0`). A share of the data stays inside the data.
    let within = |x: f64| x.max(lo).min(hi);
    let at = match p.kind {
        PointKind::Min => Some(lo),
        PointKind::Max => Some(hi),
        PointKind::Number => value(),
        PointKind::Percent => share().map(|s| within(mix(lo, hi, s))),
        PointKind::Percentile => share().map(|s| within(percentile_inc(sorted, s))),
    };
    at.filter(|x| x.is_finite())
}

/// `a + (b - a) × t` for `t` in `[0, 1]`. When `b - a` overflows (data of both signs near
/// ±1.7e308) it is the convex mix `a(1 − t) + b t`, which forms no spread and so no `inf × 0`.
fn mix(a: f64, b: f64, t: f64) -> f64 {
    let spread = b - a;
    if spread.is_finite() {
        a + spread * t
    } else {
        a * (1.0 - t) + b * t
    }
}

/// `PERCENTILE.INC`: rank `s × (n − 1)`, linear between neighbours. `sorted` is non-empty.
fn percentile_inc(sorted: &[f64], s: f64) -> f64 {
    let rank = s * (sorted.len() - 1) as f64;
    let i = rank.floor() as usize;
    let frac = rank - i as f64;
    match sorted.get(i + 1) {
        Some(&next) => mix(sorted[i], next, frac),
        None => sorted[i],
    }
}

/// How far `v` is from `a` to `b` as a share in `[0, 1]`, without ever forming an infinite
/// spread (`b - a` of ±1.7e308 data) or a NaN.
fn share(v: f64, a: f64, b: f64) -> f64 {
    if b <= a {
        return 0.0;
    }
    let (n, d) = (v - a, b - a);
    let t = if n.is_finite() && d.is_finite() {
        n / d
    } else {
        (v / 2.0 - a / 2.0) / (b / 2.0 - a / 2.0)
    };
    if t.is_nan() {
        0.0
    } else {
        t.clamp(0.0, 1.0)
    }
}

fn finite(s: &str) -> Option<f64> {
    if s.len() > MAX_NUMBER_LEN {
        return None;
    }
    s.parse::<f64>().ok().filter(|x| x.is_finite())
}

fn parse_color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let ch = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([ch(0)?, ch(2)?, ch(4)?])
}

fn lerp(a: [u8; 3], b: [u8; 3], t: f64) -> [u8; 3] {
    let ch = |x: u8, y: u8| {
        let v = f64::from(x) + (f64::from(y) - f64::from(x)) * t;
        (v + 0.5).floor().clamp(0.0, 255.0) as u8
    };
    [ch(a[0], b[0]), ch(a[1], b[1]), ch(a[2], b[2])]
}

/// Merges the styles of the matching rules, given in priority order with each rule's `stop`.
/// Per property the first rule that sets it wins; a `stop` rule is the last one read. `None`
/// when nothing is set.
pub fn merge(hits: impl Iterator<Item = (CondStyle, bool)>) -> Option<CondStyle> {
    let mut out = CondStyle::default();
    for (s, stop) in hits {
        out.b = out.b.or(s.b);
        out.i = out.i.or(s.i);
        out.u = out.u.or(s.u);
        out.strike = out.strike.or(s.strike);
        out.color = out.color.or(s.color);
        out.fill = out.fill.or(s.fill);
        if stop {
            break;
        }
    }
    (out != CondStyle::default()).then_some(out)
}

/// The longest decimal string that compares, in bytes. A longer one never matches a rule: the
/// compare is O(length), so a rule number of millions of digits would cost every cell it meets.
pub const MAX_NUMBER_LEN: usize = 128;

/// Compares two decimal strings exactly: optional sign, digits with an optional fraction, an
/// optional exponent (`1.5e-3`). `None` when either is not such a string.
pub fn cmp_decimal(a: &str, b: &str) -> Option<Ordering> {
    Some(Decimal::parse(a)?.cmp(&Decimal::parse(b)?))
}

/// `±0.d₁d₂… × 10^exp`, digits without leading or trailing zeros; zero has no digits.
#[derive(Debug, PartialEq, Eq)]
struct Decimal {
    neg: bool,
    digits: Vec<u8>,
    exp: i64,
}

impl Decimal {
    fn parse(s: &str) -> Option<Self> {
        if s.len() > MAX_NUMBER_LEN {
            return None;
        }
        let (neg, rest) = match s.as_bytes().first()? {
            b'-' => (true, &s[1..]),
            b'+' => (false, &s[1..]),
            _ => (false, s),
        };
        let (mantissa, e) = match rest.find(['e', 'E']) {
            Some(at) => (&rest[..at], rest[at + 1..].parse::<i64>().ok()?),
            None => (rest, 0),
        };
        let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let all_digits = |p: &str| p.bytes().all(|c| c.is_ascii_digit());
        if int.len() + frac.len() == 0 || !all_digits(int) || !all_digits(frac) {
            return None;
        }
        let mut digits: Vec<u8> = int.bytes().chain(frac.bytes()).map(|c| c - b'0').collect();
        let lead = digits.iter().take_while(|&&d| d == 0).count();
        digits.drain(..lead);
        while digits.last() == Some(&0) {
            digits.pop();
        }
        let exp = i64::try_from(int.len())
            .ok()?
            .checked_sub(i64::try_from(lead).ok()?)?
            .checked_add(e)?;
        Some(Self { neg, digits, exp })
    }

    fn sign(&self) -> i8 {
        match (self.digits.is_empty(), self.neg) {
            (true, _) => 0,
            (false, true) => -1,
            (false, false) => 1,
        }
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let sign = self.sign().cmp(&other.sign());
        if sign != Ordering::Equal || self.sign() == 0 {
            return sign;
        }
        let magnitude = self
            .exp
            .cmp(&other.exp)
            .then_with(|| self.digits.cmp(&other.digits));
        if self.neg {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(op: NumOp, a: &str, b: Option<&str>) -> CondWhen {
        CondWhen::Number {
            op,
            a: a.to_string(),
            b: b.map(str::to_string),
        }
    }

    fn text(op: TextOp, value: &str) -> CondWhen {
        CondWhen::Text {
            op,
            value: value.to_string(),
        }
    }

    fn point(kind: PointKind, value: Option<&str>, color: &str) -> ScalePoint {
        ScalePoint {
            kind,
            value: value.map(str::to_string),
            color: color.to_string(),
        }
    }

    fn scale(mid: Option<ScalePoint>) -> CondWhen {
        CondWhen::Scale {
            min: point(PointKind::Min, None, "#000000"),
            mid,
            max: point(PointKind::Max, None, "#ffffff"),
        }
    }

    fn bold() -> CondStyle {
        CondStyle {
            b: Some(true),
            ..CondStyle::default()
        }
    }

    fn bold_off_red() -> CondStyle {
        CondStyle {
            b: Some(false),
            fill: Some("#ff0000".into()),
            ..CondStyle::default()
        }
    }

    fn n(v: &str) -> CondValue<'_> {
        CondValue::Number(v)
    }

    #[test]
    fn between_is_inclusive_and_takes_either_order() {
        for (a, b) in [("1", "10"), ("10", "1")] {
            let w = number(NumOp::Between, a, Some(b));
            for v in ["1", "5.5", "10"] {
                assert!(matches(&w, &CondValue::Number(v)), "{v}");
            }
            assert!(!matches(&w, &CondValue::Number("10.0000001")));
        }
    }

    #[test]
    fn large_decimals_compare_exactly() {
        let w = number(NumOp::Gt, "12345678901234567890.1", None);
        assert!(matches(&w, &CondValue::Number("12345678901234567890.2")));
        assert!(!matches(&w, &CondValue::Number("12345678901234567890.1")));
    }

    #[test]
    fn first_rule_wins_per_property() {
        let s = merge([(bold(), false), (bold_off_red(), false)].into_iter()).unwrap();
        assert_eq!((s.b, s.fill.as_deref()), (Some(true), Some("#ff0000")));
    }

    #[test]
    fn each_number_op_at_its_boundary() {
        let cases = [
            (NumOp::Gt, [false, false, true]),
            (NumOp::Gte, [false, true, true]),
            (NumOp::Lt, [true, false, false]),
            (NumOp::Lte, [true, true, false]),
            (NumOp::Eq, [false, true, false]),
            (NumOp::Ne, [true, false, true]),
        ];
        for (op, want) in cases {
            let w = number(op, "5", None);
            for (v, want) in ["4.99", "5.000", "5.01"].into_iter().zip(want) {
                assert_eq!(matches(&w, &n(v)), want, "{op:?} {v}");
            }
        }
    }

    #[test]
    fn not_between_is_outside_both_ends() {
        let w = number(NumOp::NotBetween, "10", Some("1"));
        assert!(matches(&w, &n("0.9")));
        assert!(matches(&w, &n("10.1")));
        assert!(!matches(&w, &n("1")));
        assert!(!matches(&w, &n("10")));
    }

    #[test]
    fn text_five_never_matches_a_number_rule() {
        for op in [NumOp::Eq, NumOp::Gte, NumOp::Lte, NumOp::Between] {
            let w = number(op, "5", Some("5"));
            assert!(!matches(&w, &CondValue::Text("5")), "{op:?}");
        }
    }

    #[test]
    fn not_between_and_ne_skip_text_blanks_bools_and_errors() {
        for w in [
            number(NumOp::NotBetween, "1", Some("2")),
            number(NumOp::Ne, "1", None),
        ] {
            for v in [
                CondValue::Text("abc"),
                CondValue::Text(""),
                CondValue::Empty,
                CondValue::Bool(true),
                CondValue::Error,
            ] {
                assert!(!matches(&w, &v), "{w:?} {v:?}");
            }
        }
    }

    #[test]
    fn negative_signs_exponents_and_zeros_compare() {
        assert_eq!(cmp_decimal("-0", "0"), Some(Ordering::Equal));
        assert_eq!(cmp_decimal("-0.5", "-0.25"), Some(Ordering::Less));
        assert_eq!(cmp_decimal("-10", "-9"), Some(Ordering::Less));
        assert_eq!(cmp_decimal("1E3", "999.999"), Some(Ordering::Greater));
        assert_eq!(cmp_decimal("1.5e-3", "0.0015"), Some(Ordering::Equal));
        assert_eq!(cmp_decimal("007.10", "7.1"), Some(Ordering::Equal));
        assert_eq!(cmp_decimal(".5", "0.5"), Some(Ordering::Equal));
        assert_eq!(cmp_decimal("+2", "2"), Some(Ordering::Equal));
        assert_eq!(
            cmp_decimal("0.1", "0.10000000000000001"),
            Some(Ordering::Less)
        );
    }

    #[test]
    fn malformed_decimals_do_not_compare() {
        for bad in [
            "",
            "-",
            ".",
            "1.2.3",
            "abc",
            "1e",
            "0x10",
            "1e99999999999999999999",
            " 1",
        ] {
            assert_eq!(cmp_decimal(bad, "1"), None, "{bad:?}");
        }
        assert!(!matches(&number(NumOp::Gt, "abc", None), &n("1")));
        assert!(!matches(&number(NumOp::Between, "1", None), &n("1")));
    }

    #[test]
    fn dates_match_as_serials() {
        // 2026-12-25 is serial 46381.
        let w = number(NumOp::Gte, "46381", None);
        assert!(matches(&w, &n("46381.5")));
        assert!(!matches(&w, &n("46380")));
    }

    #[test]
    fn text_ignores_case_including_vietnamese() {
        assert!(matches(
            &text(TextOp::Contains, "NỘI"),
            &CondValue::Text("Hà Nội")
        ));
        assert!(matches(
            &text(TextOp::StartsWith, "hà"),
            &CondValue::Text("Hà Nội")
        ));
        assert!(matches(
            &text(TextOp::EndsWith, "nội"),
            &CondValue::Text("HÀ NỘI")
        ));
        assert!(matches(
            &text(TextOp::Equals, "hà nội"),
            &CondValue::Text("HÀ NỘI")
        ));
        assert!(!matches(
            &text(TextOp::Equals, "hà"),
            &CondValue::Text("Hà Nội")
        ));
        assert!(matches(
            &text(TextOp::NotContains, "sài"),
            &CondValue::Text("Hà Nội")
        ));
        assert!(!matches(
            &text(TextOp::NotContains, "nội"),
            &CondValue::Text("Hà Nội")
        ));
    }

    #[test]
    fn wildcards_are_literal() {
        assert!(matches(
            &text(TextOp::Contains, "a*b"),
            &CondValue::Text("xa*by")
        ));
        assert!(!matches(
            &text(TextOp::Contains, "a*b"),
            &CondValue::Text("axxb")
        ));
        assert!(!matches(&text(TextOp::Equals, "?"), &CondValue::Text("x")));
    }

    #[test]
    fn text_rules_match_text_only() {
        for w in [text(TextOp::Contains, "5"), text(TextOp::NotContains, "x")] {
            for v in [
                n("5"),
                CondValue::Empty,
                CondValue::Bool(true),
                CondValue::Error,
            ] {
                assert!(!matches(&w, &v), "{w:?} {v:?}");
            }
        }
    }

    #[test]
    fn empty_is_blank_or_empty_string_not_a_space() {
        assert!(matches(&CondWhen::Empty, &CondValue::Empty));
        assert!(matches(&CondWhen::Empty, &CondValue::Text("")));
        assert!(!matches(&CondWhen::Empty, &CondValue::Text(" ")));
        assert!(!matches(&CondWhen::Empty, &n("0")));
        assert!(matches(&CondWhen::NotEmpty, &CondValue::Text(" ")));
        assert!(matches(&CondWhen::NotEmpty, &CondValue::Bool(false)));
        assert!(!matches(&CondWhen::NotEmpty, &CondValue::Text("")));
        assert!(!matches(&CondWhen::NotEmpty, &CondValue::Empty));
    }

    #[test]
    fn formula_and_scale_never_match_here() {
        let f = CondWhen::Formula {
            formula: "TRUE".into(),
        };
        assert!(!matches(&f, &n("1")));
        assert!(!matches(&scale(None), &n("1")));
    }

    #[test]
    fn empty_scale_range_has_no_ends() {
        assert_eq!(scale_ends(&scale(None), &[]), None);
        assert_eq!(scale_ends(&number(NumOp::Gt, "1", None), &[1.0]), None);
    }

    #[test]
    fn all_values_equal_use_the_minimum_colour() {
        let w = scale(Some(point(PointKind::Percentile, Some("50"), "#ff0000")));
        let ends = scale_ends(&w, &[3.0, 3.0, 3.0]).unwrap();
        assert_eq!(scale_color(&w, &ends, &n("3")).as_deref(), Some("#000000"));
    }

    #[test]
    fn a_colour_at_exactly_half_rounds_up() {
        let w = scale(None);
        let ends = scale_ends(&w, &[0.0, 10.0]).unwrap();
        assert_eq!(scale_color(&w, &ends, &n("5")).as_deref(), Some("#808080"));
        assert_eq!(scale_color(&w, &ends, &n("0")).as_deref(), Some("#000000"));
        assert_eq!(scale_color(&w, &ends, &n("10")).as_deref(), Some("#ffffff"));
        // Outside the ends: clamped.
        assert_eq!(scale_color(&w, &ends, &n("-3")).as_deref(), Some("#000000"));
        assert_eq!(scale_color(&w, &ends, &n("30")).as_deref(), Some("#ffffff"));
    }

    #[test]
    fn falling_channels_round_half_up_too() {
        let w = CondWhen::Scale {
            min: point(PointKind::Min, None, "#ff0000"),
            mid: None,
            max: point(PointKind::Max, None, "#000000"),
        };
        let ends = scale_ends(&w, &[0.0, 2.0]).unwrap();
        assert_eq!(scale_color(&w, &ends, &n("1")).as_deref(), Some("#800000"));
    }

    #[test]
    fn scale_paints_numbers_only() {
        let w = scale(None);
        let ends = scale_ends(&w, &[0.0, 10.0]).unwrap();
        for v in [
            CondValue::Text("5"),
            CondValue::Empty,
            CondValue::Bool(true),
            CondValue::Error,
        ] {
            assert_eq!(scale_color(&w, &ends, &v), None, "{v:?}");
        }
        assert_eq!(
            scale_color(&number(NumOp::Gt, "1", None), &ends, &n("5")),
            None
        );
    }

    #[test]
    fn three_point_scale_interpolates_each_half() {
        let w = scale(Some(point(PointKind::Number, Some("2"), "#ff0000")));
        let ends = scale_ends(&w, &[0.0, 10.0]).unwrap();
        assert_eq!(ends.mid, Some(2.0));
        assert_eq!(scale_color(&w, &ends, &n("2")).as_deref(), Some("#ff0000"));
        assert_eq!(scale_color(&w, &ends, &n("1")).as_deref(), Some("#800000"));
        assert_eq!(scale_color(&w, &ends, &n("6")).as_deref(), Some("#ff8080"));
    }

    #[test]
    fn middle_point_below_the_minimum_is_clamped() {
        let w = scale(Some(point(PointKind::Number, Some("-5"), "#ff0000")));
        let ends = scale_ends(&w, &[0.0, 10.0]).unwrap();
        assert_eq!(ends.mid, Some(0.0));
        assert_eq!(scale_color(&w, &ends, &n("0")).as_deref(), Some("#000000"));
        assert_eq!(scale_color(&w, &ends, &n("5")).as_deref(), Some("#ff8080"));
    }

    #[test]
    fn percentile_interpolates_like_percentile_inc() {
        let w = CondWhen::Scale {
            min: point(PointKind::Percentile, Some("10"), "#000000"),
            mid: Some(point(PointKind::Percentile, Some("50"), "#ff0000")),
            max: point(PointKind::Percentile, Some("90"), "#ffffff"),
        };
        // PERCENTILE.INC({1,2,3,4}, 0.1) = 1.3; 0.5 → 2.5; 0.9 → 3.7.
        let ends = scale_ends(&w, &[1.0, 2.0, 3.0, 4.0]).unwrap();
        assert!((ends.min - 1.3).abs() < 1e-9, "{ends:?}");
        assert!((ends.mid.unwrap() - 2.5).abs() < 1e-9, "{ends:?}");
        assert!((ends.max - 3.7).abs() < 1e-9, "{ends:?}");
    }

    #[test]
    fn percent_is_a_share_of_the_spread() {
        let w = CondWhen::Scale {
            min: point(PointKind::Percent, Some("25"), "#000000"),
            mid: None,
            max: point(PointKind::Number, Some("90"), "#ffffff"),
        };
        let ends = scale_ends(&w, &[0.0, 40.0, 100.0]).unwrap();
        assert_eq!((ends.min, ends.max), (25.0, 90.0));
    }

    #[test]
    fn bad_scale_points_give_no_ends_or_colour() {
        let bad_pct = CondWhen::Scale {
            min: point(PointKind::Percentile, Some("150"), "#000000"),
            mid: None,
            max: point(PointKind::Max, None, "#ffffff"),
        };
        assert_eq!(scale_ends(&bad_pct, &[1.0, 2.0]), None);
        let missing = CondWhen::Scale {
            min: point(PointKind::Number, None, "#000000"),
            mid: None,
            max: point(PointKind::Max, None, "#ffffff"),
        };
        assert_eq!(scale_ends(&missing, &[1.0, 2.0]), None);
        let bad_colour = CondWhen::Scale {
            min: point(PointKind::Min, None, "red"),
            mid: None,
            max: point(PointKind::Max, None, "#ffffff"),
        };
        let ends = scale_ends(&bad_colour, &[0.0, 1.0]).unwrap();
        assert_eq!(scale_color(&bad_colour, &ends, &n("0.5")), None);
    }

    #[test]
    fn stop_ends_the_cell() {
        let red = CondStyle {
            fill: Some("#ff0000".into()),
            ..CondStyle::default()
        };
        let s = merge([(bold(), true), (red.clone(), false)].into_iter()).unwrap();
        assert_eq!((s.b, s.fill), (Some(true), None));
        let s = merge([(bold(), false), (red, false)].into_iter()).unwrap();
        assert_eq!(s.fill.as_deref(), Some("#ff0000"));
    }

    #[test]
    fn first_rule_wins_for_every_property() {
        let first = CondStyle {
            b: Some(true),
            i: Some(true),
            u: Some(true),
            strike: Some(true),
            color: Some("#111111".into()),
            fill: Some("#222222".into()),
        };
        let second = CondStyle {
            b: Some(false),
            i: Some(false),
            u: Some(false),
            strike: Some(false),
            color: Some("#333333".into()),
            fill: Some("#444444".into()),
        };
        let s = merge([(first.clone(), false), (second, false)].into_iter());
        assert_eq!(s, Some(first));
    }

    #[test]
    fn merge_of_nothing_is_none() {
        assert_eq!(merge(std::iter::empty()), None);
        assert_eq!(merge([(CondStyle::default(), false)].into_iter()), None);
    }

    #[test]
    fn merge_takes_every_property() {
        let all = CondStyle {
            b: Some(true),
            i: Some(true),
            u: Some(false),
            strike: Some(true),
            color: Some("#112233".into()),
            fill: Some("#445566".into()),
        };
        assert_eq!(merge([(all.clone(), false)].into_iter()), Some(all));
    }

    // ---- QA S3s (6a, 6b, 6c) ----

    #[test]
    fn extreme_data_never_panics_and_keeps_the_ends_finite_and_ordered() {
        let kinds = [
            (PointKind::Min, None),
            (PointKind::Max, None),
            (PointKind::Number, Some("0")),
            (PointKind::Number, Some("1.7976931348623157e308")),
            (PointKind::Number, Some("-1.7976931348623157e308")),
            (PointKind::Percent, Some("0")),
            (PointKind::Percent, Some("50")),
            (PointKind::Percent, Some("100")),
            (PointKind::Percentile, Some("0")),
            (PointKind::Percentile, Some("33.3")),
            (PointKind::Percentile, Some("100")),
        ];
        let datasets: [&[f64]; 7] = [
            &[-f64::MAX, f64::MAX],
            &[-f64::MAX, 0.0, f64::MAX],
            &[f64::MAX, f64::MAX],
            &[-f64::MAX],
            &[5e-324, f64::MAX],
            &[-f64::MAX, -5e-324],
            &[0.0],
        ];
        let paint = [
            n("0"),
            n("1.7976931348623157e308"),
            n("-1.7976931348623157e308"),
        ];
        for data in datasets {
            for (k1, v1) in kinds {
                for (k2, v2) in kinds {
                    for (km, vm) in kinds
                        .iter()
                        .map(|k| Some(*k))
                        .chain([None])
                        .map(|k| match k {
                            Some((k, v)) => (Some(k), v),
                            None => (None, None),
                        })
                    {
                        let w = CondWhen::Scale {
                            min: point(k1, v1, "#000000"),
                            mid: km.map(|k| point(k, vm, "#ff0000")),
                            max: point(k2, v2, "#ffffff"),
                        };
                        let Some(ends) = scale_ends(&w, data) else {
                            continue;
                        };
                        let ok = ends.min.is_finite()
                            && ends.max.is_finite()
                            && ends.min <= ends.max
                            && ends
                                .mid
                                .is_none_or(|m| m.is_finite() && ends.min <= m && m <= ends.max);
                        assert!(ok, "{data:?} {k1:?} {k2:?} {km:?} -> {ends:?}");
                        for v in &paint {
                            let c = scale_color(&w, &ends, v).expect("a colour");
                            assert!(parse_color(&c).is_some(), "{c}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_spread_wider_than_f64_still_gives_the_colours_of_its_ends() {
        let w = CondWhen::Scale {
            min: point(PointKind::Percent, Some("0"), "#000000"),
            mid: Some(point(PointKind::Percentile, Some("50"), "#ff0000")),
            max: point(PointKind::Max, None, "#ffffff"),
        };
        let ends = scale_ends(&w, &[-f64::MAX, f64::MAX]).unwrap();
        assert_eq!((ends.min, ends.max), (-f64::MAX, f64::MAX));
        assert_eq!(ends.mid, Some(0.0));
        assert_eq!(scale_color(&w, &ends, &n("0")).as_deref(), Some("#ff0000"));
        assert_eq!(
            scale_color(&w, &ends, &n("-1.7976931348623157e308")).as_deref(),
            Some("#000000")
        );
        assert_eq!(
            scale_color(&w, &ends, &n("1.7976931348623157e308")).as_deref(),
            Some("#ffffff")
        );
        let two = scale(None);
        let ends = scale_ends(&two, &[-f64::MAX, f64::MAX]).unwrap();
        assert_eq!(
            scale_color(&two, &ends, &n("0")).as_deref(),
            Some("#808080")
        );
    }

    #[test]
    fn a_rule_number_over_the_length_cap_does_not_compare_and_is_cheap() {
        let ok = format!("1{}", "0".repeat(MAX_NUMBER_LEN - 1));
        assert_eq!(ok.len(), MAX_NUMBER_LEN);
        assert_eq!(cmp_decimal(&ok, "1"), Some(Ordering::Greater));
        let long = format!("1{}", "0".repeat(MAX_NUMBER_LEN));
        assert_eq!(cmp_decimal(&long, "1"), None);
        assert_eq!(cmp_decimal("1", &long), None);
        let huge = "9".repeat(5_000_000);
        let w = number(NumOp::Gt, &huge, None);
        let start = egret_test_db::cpu::Timer::start();
        for _ in 0..20 {
            assert!(!matches(&w, &n(&huge)));
            assert!(!matches(&w, &n("1")));
        }
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "{:?}",
            start.elapsed()
        );
        // A long number in a between rule refuses the whole rule.
        assert!(!matches(&number(NumOp::Between, "0", Some(&huge)), &n("1")));
    }

    #[test]
    fn a_negative_sorts_below_a_positive_whatever_the_magnitudes() {
        for (lo, hi) in [
            ("-1", "1"),
            ("-1000", "1"),
            ("-1", "1000"),
            ("-1", "0"),
            ("0", "1"),
            ("-0.001", "0.0001"),
            ("-1e9", "1e-9"),
        ] {
            assert_eq!(cmp_decimal(lo, hi), Some(Ordering::Less), "{lo} < {hi}");
            assert_eq!(cmp_decimal(hi, lo), Some(Ordering::Greater), "{hi} > {lo}");
        }
        assert_eq!(cmp_decimal("-3", "-3"), Some(Ordering::Equal));
        assert_eq!(cmp_decimal("-0", "-0.0"), Some(Ordering::Equal));
        assert_eq!(cmp_decimal("-10", "-2"), Some(Ordering::Less));
        assert_eq!(cmp_decimal("-2", "-10"), Some(Ordering::Greater));
    }

    #[test]
    fn starts_with_and_ends_with_look_only_at_their_end() {
        let starts = text(TextOp::StartsWith, "bc");
        assert!(matches(&starts, &CondValue::Text("BCD")));
        assert!(!matches(&starts, &CondValue::Text("abcd")));
        assert!(!matches(&starts, &CondValue::Text("abc")));
        let ends = text(TextOp::EndsWith, "ab");
        assert!(matches(&ends, &CondValue::Text("xAB")));
        assert!(!matches(&ends, &CondValue::Text("abx")));
        assert!(!matches(&ends, &CondValue::Text("xabx")));
        // The needle longer than the text, and the needle as the whole text.
        assert!(!matches(&starts, &CondValue::Text("b")));
        assert!(matches(&ends, &CondValue::Text("ab")));
    }

    #[test]
    fn equal_ends_paint_the_minimum_colour_above_the_ends_too() {
        let two = scale(None);
        let ends = scale_ends(&two, &[3.0, 3.0]).unwrap();
        for v in ["3", "4", "1000", "-5"] {
            assert_eq!(
                scale_color(&two, &ends, &n(v)).as_deref(),
                Some("#000000"),
                "{v}"
            );
        }
        let three = scale(Some(point(PointKind::Number, Some("3"), "#ff0000")));
        let ends = scale_ends(&three, &[3.0, 3.0]).unwrap();
        for v in ["3", "4", "-5"] {
            assert_eq!(
                scale_color(&three, &ends, &n(v)).as_deref(),
                Some("#000000"),
                "{v}"
            );
        }
    }

    #[test]
    fn a_maximum_below_the_minimum_is_raised_to_it() {
        let w = CondWhen::Scale {
            min: point(PointKind::Number, Some("10"), "#000000"),
            mid: Some(point(PointKind::Number, Some("7"), "#ff0000")),
            max: point(PointKind::Number, Some("5"), "#ffffff"),
        };
        let ends = scale_ends(&w, &[0.0, 20.0]).unwrap();
        assert_eq!((ends.min, ends.max, ends.mid), (10.0, 10.0, Some(10.0)));
        // A maximum above the minimum is left alone.
        let ok = CondWhen::Scale {
            min: point(PointKind::Number, Some("5"), "#000000"),
            mid: None,
            max: point(PointKind::Number, Some("10"), "#ffffff"),
        };
        let ends = scale_ends(&ok, &[0.0, 20.0]).unwrap();
        assert_eq!((ends.min, ends.max), (5.0, 10.0));
    }

    #[test]
    fn percent_is_measured_from_the_lowest_value() {
        let w = CondWhen::Scale {
            min: point(PointKind::Percent, Some("25"), "#000000"),
            mid: Some(point(PointKind::Percent, Some("50"), "#ff0000")),
            max: point(PointKind::Percent, Some("75"), "#ffffff"),
        };
        let ends = scale_ends(&w, &[100.0, 200.0, 300.0]).unwrap();
        assert_eq!((ends.min, ends.mid, ends.max), (150.0, Some(200.0), 250.0));
    }

    // ---- QA probe item 6, as assertions ----

    #[test]
    fn decimal_edges_neither_panic_nor_misorder() {
        use std::cmp::Ordering::*;
        let c = cmp_decimal;
        assert_eq!(c("1e400", "1e399"), Some(Greater));
        assert_eq!(c("-0.0e5", "0"), Some(Equal));
        // An exponent past i64 is either ordered correctly or not a number; never the wrong way.
        assert!(matches!(
            c("1e9223372036854775807", "5"),
            Some(Greater) | None
        ));
        assert!(matches!(
            c("1e-9223372036854775808", "0"),
            Some(Greater) | None
        ));
        assert!(matches!(
            c("0e99999999999999999999", "0"),
            Some(Equal) | None
        ));
        assert!(matches!(
            c("0.00000000000000000001e-9223372036854775800", "0"),
            Some(Greater) | None
        ));
        for bad in ["NaN", "inf", "1_0", "\u{ff11}", "", "e5", "1e"] {
            assert_eq!(c(bad, "1"), None, "{bad:?}");
            assert_eq!(c("1", bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_percentile_of_100_and_a_mid_at_extremes_give_ordered_finite_ends() {
        let pt = |kind, v: Option<&str>| ScalePoint {
            kind,
            value: v.map(String::from),
            color: "#000000".into(),
        };
        let sorted = [-1.7e308_f64, 1.7e308];
        let w = CondWhen::Scale {
            min: pt(PointKind::Min, None),
            mid: Some(pt(PointKind::Number, Some("5"))),
            max: pt(PointKind::Percentile, Some("100")),
        };
        let e = scale_ends(&w, &sorted).expect("ends");
        assert!(e.min.is_finite() && e.max.is_finite() && e.min <= e.max);
    }

    #[test]
    fn text_is_compared_as_written_not_normalised() {
        // NFC needle against an NFD cell does not match; this pins the current rule.
        let w = CondWhen::Text {
            op: TextOp::Contains,
            value: "H\u{e0} N\u{1ed9}i".into(),
        };
        assert!(!matches(
            &w,
            &CondValue::Text("Ha\u{300} No\u{323}\u{302}i")
        ));
        assert!(matches(&w, &CondValue::Text("H\u{e0} N\u{1ed9}i")));
    }
}
