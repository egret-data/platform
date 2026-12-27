//! G7b B7: conditional formatting rules of a sheet tab in an XLSX file.
//!
//! A file never colours a cell the tab does not. Excel's own number rules also take blanks for 0
//! and text for more than any number, and its "does not contain" matches blanks: where a cell of
//! the range would get such a colour, the rule is written as a formula with a type check
//! ([`guarded`]), which an import reads back as the rule it was ([`unguarded`]).

use std::collections::BTreeSet;

use rust_xlsxwriter::{
    ConditionalFormat2ColorScale, ConditionalFormat3ColorScale, ConditionalFormatBlank,
    ConditionalFormatCell, ConditionalFormatCellRule as CellRule, ConditionalFormatFormula,
    ConditionalFormatText, ConditionalFormatTextRule as TextRule, ConditionalFormatType, Format,
    FormatUnderline, Formula, Worksheet, XlsxError,
};

use super::styled::color;
use crate::dto::{Cell, CellRange};
use crate::sheet::cond::{
    matches, CondRule, CondStyle, CondTarget, CondValue, CondWhen, NumOp, PointKind, ScalePoint,
    TextOp,
};
use crate::sheet::cond_cells::{reads, Seen};
use crate::sheet::cond_rules::offset;
use crate::sheet::content::Grid;
use crate::sheet::cost::bare_upper;
use crate::sheet::merges::{a1, a1_cell, intersects};
use crate::sheet::shift::{self, Edit};

/// One rule ready to write: its ranges are the file's, its formula is written for the first cell.
#[derive(Debug, Clone, PartialEq)]
pub struct FileRule {
    pub ranges: Vec<CellRange>,
    pub when: CondWhen,
    pub style: Option<CondStyle>,
    pub stop: bool,
    /// Excel's own rule would colour cells Egret leaves alone.
    pub guard: bool,
}

fn holds(r: &CellRange, at: (u32, u32)) -> bool {
    (r.r0..=r.r1).contains(&at.0) && (r.c0..=r.c1).contains(&at.1)
}

fn cut(a: &CellRange, b: &CellRange) -> Option<CellRange> {
    intersects(a, b).then(|| CellRange {
        r0: a.r0.max(b.r0),
        c0: a.c0.max(b.c0),
        r1: a.r1.min(b.r1),
        c1: a.c1.min(b.c1),
    })
}

/// The rules of `grid`, sheet `name`, for a file that holds the cells of `part` (`None`: all of
/// them), and how many it leaves out: those in `hidden`, those that read another sheet or a cell
/// the file does not have, and those of which Excel has no format.
pub(super) fn of<'v>(
    grid: &Grid,
    name: &str,
    value: &impl Fn(u32, u32) -> Option<&'v Cell>,
    part: Option<CellRange>,
    hidden: &BTreeSet<String>,
) -> (Vec<FileRule>, u64) {
    let (mut out, mut left_out) = (Vec::new(), 0);
    if grid.cond_formats.is_empty() {
        return (out, left_out);
    }
    let cells = kinds(grid, value);
    for rule in &grid.cond_formats {
        let CondTarget::Cells { ranges: own } = &rule.target else {
            continue;
        };
        let ranges: Vec<CellRange> = match part {
            Some(p) => own.iter().filter_map(|r| cut(r, &p)).collect(),
            None => own.clone(),
        };
        // It touches no cell of the file.
        if ranges.is_empty() {
            continue;
        }
        let when = (!hidden.contains(&rule.id) && shows(rule))
            .then(|| when_in_file(rule, own, &ranges, grid, name, part))
            .flatten();
        let Some(when) = when else {
            left_out += 1;
            continue;
        };
        out.push(FileRule {
            guard: misfires(&when, &ranges, &cells),
            ranges,
            when,
            style: rule.style.clone(),
            stop: rule.stop,
        });
    }
    (out, left_out)
}

/// Whether Excel can show anything of the rule: it has no "not bold" the library could write.
fn shows(rule: &CondRule) -> bool {
    let Some(s) = &rule.style else { return true };
    let on = [s.b, s.i, s.u, s.strike].contains(&Some(true));
    on || s.color.is_some() || s.fill.is_some()
}

/// `rule.when` for the cells of the file; `None` when it would give other colours there.
fn when_in_file(
    rule: &CondRule,
    own: &[CellRange],
    ranges: &[CellRange],
    grid: &Grid,
    name: &str,
    part: Option<CellRange>,
) -> Option<CondWhen> {
    let missing = |r: &CellRange| {
        let filled = |at: &(u32, u32)| holds(r, *at) && !part.is_some_and(|p| holds(&p, *at));
        part.is_some() && grid.cells.keys().any(filled)
    };
    match &rule.when {
        CondWhen::Formula { formula } => {
            let unnamed = shift::rewrite(formula, name, &Edit::Unqualify { tab: name });
            let formula = unnamed.as_deref().unwrap_or(formula);
            let (from, to) = (&own[0], &ranges[0]);
            let formula = offset(formula, (from.r0, from.c0), (to.r0, to.c0));
            let elsewhere = ranges.iter().any(|on| {
                let all = reads(&formula, (to.r0, to.c0), on);
                all.iter().any(|(tab, r)| {
                    tab.is_some() || r.is_none_or(|r| missing(&r)) && part.is_some()
                })
            });
            (!elsewhere).then_some(CondWhen::Formula { formula })
        }
        // Its ends come from every number of its ranges.
        CondWhen::Scale { min, mid, max } => {
            let fixed = |p: &ScalePoint| p.kind == PointKind::Number;
            let all_fixed = fixed(min) && fixed(max) && mid.as_ref().is_none_or(fixed);
            (all_fixed || !own.iter().any(missing)).then(|| rule.when.clone())
        }
        when => Some(when.clone()),
    }
}

/// What a filled cell holds, as far as [`misfires`] asks.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Number,
    Bool,
    Text,
    Error,
}

/// The filled cells of `grid`, by row then column.
fn kinds<'v>(
    grid: &Grid,
    value: &impl Fn(u32, u32) -> Option<&'v Cell>,
) -> Vec<((u32, u32), Kind)> {
    let kind = |cell: &Cell| match cell {
        Cell::Null => None,
        Cell::N { .. } => Some(Kind::Number),
        Cell::B { .. } => Some(Kind::Bool),
        Cell::S { .. } => Some(Kind::Text),
        Cell::E { .. } => Some(Kind::Error),
        Cell::D { .. } | Cell::Ts { .. } => Some(match Seen::of(cell) {
            Seen::Number(_) => Kind::Number,
            _ => Kind::Text,
        }),
    };
    let keys = grid.cells.keys();
    keys.filter_map(|&(r, c)| Some(((r, c), kind(value(r, c)?)?)))
        .collect()
}

/// Whether Excel's own form of the rule matches a cell of `ranges` that Egret's does not.
fn misfires(when: &CondWhen, ranges: &[CellRange], cells: &[((u32, u32), Kind)]) -> bool {
    let (blank, wrong): (bool, &[Kind]) = match when {
        CondWhen::Number { op, .. } => (
            matches(when, &CondValue::Number("0")),
            match op {
                NumOp::Gt | NumOp::Gte | NumOp::Ne | NumOp::NotBetween => &[Kind::Text, Kind::Bool],
                _ => &[],
            },
        ),
        CondWhen::Text { op, .. } => match op {
            TextOp::Equals => return false,
            // For Excel an error does not hold the text either.
            TextOp::NotContains => (true, &[Kind::Number, Kind::Bool, Kind::Error]),
            _ => (false, &[Kind::Number, Kind::Bool]),
        },
        _ => return false,
    };
    ranges.iter().any(|range| {
        let from = cells.partition_point(|(k, _)| k.0 < range.r0);
        let rows = cells[from..].iter().take_while(|(k, _)| k.0 <= range.r1);
        let mut filled = 0u64;
        for (_, kind) in rows.filter(|(k, _)| holds(range, *k)) {
            if wrong.contains(kind) {
                return true;
            }
            filled += 1;
        }
        let size = u64::from(range.r1 - range.r0 + 1) * u64::from(range.c1 - range.c0 + 1);
        blank && filled < size
    })
}

const NUM_OPS: [(NumOp, &str); 6] = [
    (NumOp::Gte, ">="),
    (NumOp::Lte, "<="),
    (NumOp::Ne, "<>"),
    (NumOp::Gt, ">"),
    (NumOp::Lt, "<"),
    (NumOp::Eq, "="),
];

/// The rule as a formula for cell `at` that checks the type of the value first.
pub(crate) fn guarded(when: &CondWhen, at: &str) -> Option<String> {
    Some(match when {
        CondWhen::Number { op, a, b } => {
            let test = match (op, b) {
                (NumOp::Between, Some(b)) => format!("{at}>=MIN({a},{b}),{at}<=MAX({a},{b})"),
                (NumOp::NotBetween, Some(b)) => {
                    format!("OR({at}<MIN({a},{b}),{at}>MAX({a},{b}))")
                }
                (op, _) => {
                    let sign = NUM_OPS.iter().find(|(o, _)| o == op)?.1;
                    format!("{at}{sign}{a}")
                }
            };
            format!("AND(ISNUMBER({at}),{test})")
        }
        CondWhen::Text { op, value } => {
            let quoted = value.replace('"', "\"\"");
            let (plain, len) = (searched(&quoted), value.encode_utf16().count());
            let test = match op {
                TextOp::Contains => format!("ISNUMBER(SEARCH(\"{plain}\",{at}))"),
                TextOp::NotContains => format!("ISERROR(SEARCH(\"{plain}\",{at}))"),
                TextOp::StartsWith => format!("LEFT({at},{len})=\"{quoted}\""),
                TextOp::EndsWith => format!("RIGHT({at},{len})=\"{quoted}\""),
                TextOp::Equals => return None,
            };
            format!("AND(ISTEXT({at}),{test})")
        }
        _ => return None,
    })
}

/// The rule that [`guarded`] wrote as `formula` (without `=`) for cell `at`.
pub(crate) fn unguarded(formula: &str, at: &str) -> Option<CondWhen> {
    let found = if let Some(test) = formula.strip_prefix(&format!("AND(ISNUMBER({at}),")) {
        let test = test.strip_suffix(')')?;
        let two = |s: &str| {
            let list = s.split_once("MIN(")?.1.split_once(')')?.0;
            let (a, b) = list.split_once(',')?;
            Some((a.to_string(), Some(b.to_string())))
        };
        let (op, (a, b)) = if test.starts_with("OR(") {
            (NumOp::NotBetween, two(test)?)
        } else if test.contains("MIN(") {
            (NumOp::Between, two(test)?)
        } else {
            let rest = test.strip_prefix(at)?;
            let (op, sign) = NUM_OPS.iter().find(|(_, s)| rest.starts_with(s))?;
            (*op, (rest[sign.len()..].to_string(), None))
        };
        let number = |s: &str| s.parse::<f64>().is_ok_and(f64::is_finite);
        if !number(&a) || !b.as_deref().is_none_or(number) {
            return None;
        }
        CondWhen::Number { op, a, b }
    } else {
        let test = formula.strip_prefix(&format!("AND(ISTEXT({at}),"))?;
        let op = match test {
            t if t.starts_with("ISNUMBER(SEARCH(") => TextOp::Contains,
            t if t.starts_with("ISERROR(SEARCH(") => TextOp::NotContains,
            t if t.starts_with("LEFT(") => TextOp::StartsWith,
            t if t.starts_with("RIGHT(") => TextOp::EndsWith,
            _ => return None,
        };
        let (from, to) = (test.find('"')?, test.rfind('"')?);
        let value = test.get(from + 1..to)?.replace("\"\"", "\"");
        let value = match op {
            TextOp::Contains | TextOp::NotContains => unsearched(&value),
            _ => value,
        };
        CondWhen::Text { op, value }
    };
    // Anything else in the formula makes it another one.
    (guarded(&found, at)? == formula).then_some(found)
}

/// `text` for Excel's SEARCH, where `*`, `?` and `~` are special and Egret's rules know none.
pub(crate) fn searched(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '*' | '?' | '~') {
            out.push('~');
        }
        out.push(ch);
    }
    out
}

/// The text [`searched`] was given.
pub(crate) fn unsearched(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let special = matches!(chars.peek(), Some('*' | '?' | '~'));
        out.push(match ch {
            '~' if special => chars.next().unwrap_or(ch),
            _ => ch,
        });
    }
    out
}

/// `formula` with function names as the library knows them (upper case, without a prefix): it
/// then adds the `_xlfn.` Excel wants before newer ones.
fn excel_names(formula: &str) -> String {
    let mut out = String::with_capacity(formula.len());
    let mut rest = formula;
    while let Some(ch) = rest.chars().next() {
        let end = match ch {
            '"' | '\'' => rest[1..].find(ch).map_or(rest.len(), |i| i + 2),
            _ => match rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.'))) {
                Some(0) => ch.len_utf8(),
                at => at.unwrap_or(rest.len()),
            },
        };
        let (word, after) = rest.split_at(end);
        if after.starts_with('(') && word.is_ascii() {
            out.push_str(&bare_upper(word));
        } else {
            out.push_str(word);
        }
        rest = after;
    }
    out
}

fn format(s: &CondStyle) -> Format {
    let mut f = Format::new();
    if s.b == Some(true) {
        f = f.set_bold();
    }
    if s.i == Some(true) {
        f = f.set_italic();
    }
    if s.u == Some(true) {
        f = f.set_underline(FormatUnderline::Single);
    }
    if s.strike == Some(true) {
        f = f.set_font_strikethrough();
    }
    if let Some(c) = &s.color {
        f = f.set_font_color(color(c));
    }
    if let Some(c) = &s.fill {
        f = f.set_background_color(color(c));
    }
    f
}

/// Write `rules`, the first one first: Excel's priorities follow the order they are added in.
pub(super) fn write(ws: &mut Worksheet, rules: &[FileRule]) -> Result<(), XlsxError> {
    for rule in rules {
        let first = rule.ranges[0];
        let at = a1_cell(first.r0, first.c0);
        let on = rule.ranges.iter().map(a1).collect::<Vec<_>>().join(" ");
        let f = format(&rule.style.clone().unwrap_or_default());
        // Each kind is its own type in the library, with the same few methods.
        macro_rules! add {
            ($kind:expr) => {{
                let c = $kind.set_multi_range(&on).set_stop_if_true(rule.stop);
                ws.add_conditional_format(first.r0, first.c0 as u16, first.r1, first.c1 as u16, &c)?
            }};
        }
        let formula = |f: &str| ConditionalFormatFormula::new().set_rule(Formula::new(f));
        if let Some(guarded) = guarded(&rule.when, &at).filter(|_| rule.guard) {
            add!(formula(&guarded).set_format(f));
            continue;
        }
        match &rule.when {
            CondWhen::Number { op, a, b } => {
                // As written: a decimal keeps every digit.
                let n = |s: &str| Formula::new(s);
                let two = |b: &Option<String>| n(b.as_deref().unwrap_or(a));
                let is = match op {
                    NumOp::Gt => CellRule::GreaterThan(n(a)),
                    NumOp::Gte => CellRule::GreaterThanOrEqualTo(n(a)),
                    NumOp::Lt => CellRule::LessThan(n(a)),
                    NumOp::Lte => CellRule::LessThanOrEqualTo(n(a)),
                    NumOp::Eq => CellRule::EqualTo(n(a)),
                    NumOp::Ne => CellRule::NotEqualTo(n(a)),
                    NumOp::Between => CellRule::Between(n(a), two(b)),
                    NumOp::NotBetween => CellRule::NotBetween(n(a), two(b)),
                };
                add!(ConditionalFormatCell::new().set_rule(is).set_format(f));
            }
            CondWhen::Text { op, value } => {
                let is = match op {
                    TextOp::Contains => TextRule::Contains(searched(value)),
                    TextOp::NotContains => TextRule::DoesNotContain(searched(value)),
                    TextOp::StartsWith => TextRule::BeginsWith(value.clone()),
                    TextOp::EndsWith => TextRule::EndsWith(value.clone()),
                    TextOp::Equals => {
                        let text = format!("\"{}\"", value.replace('"', "\"\""));
                        let is = CellRule::EqualTo(Formula::new(text));
                        add!(ConditionalFormatCell::new().set_rule(is).set_format(f));
                        continue;
                    }
                };
                add!(ConditionalFormatText::new().set_rule(is).set_format(f));
            }
            CondWhen::Empty => {
                add!(ConditionalFormatBlank::new().set_format(f));
            }
            CondWhen::NotEmpty => {
                add!(ConditionalFormatBlank::new().invert().set_format(f));
            }
            CondWhen::Formula { formula: own } => {
                add!(formula(&excel_names(own)).set_format(f));
            }
            // Excel has no "stop" for a scale: rules after it still add what it does not set.
            CondWhen::Scale { min, mid, max } => {
                let kind = |p: &ScalePoint| match p.kind {
                    PointKind::Min => ConditionalFormatType::Lowest,
                    PointKind::Max => ConditionalFormatType::Highest,
                    PointKind::Number => ConditionalFormatType::Number,
                    PointKind::Percent => ConditionalFormatType::Percent,
                    PointKind::Percentile => ConditionalFormatType::Percentile,
                };
                let n = |p: &ScalePoint| Formula::new(p.value.as_deref().unwrap_or("0"));
                match mid {
                    None => add!(ConditionalFormat2ColorScale::new()
                        .set_minimum(kind(min), n(min))
                        .set_maximum(kind(max), n(max))
                        .set_minimum_color(color(&min.color))
                        .set_maximum_color(color(&max.color))),
                    Some(mid) => add!(ConditionalFormat3ColorScale::new()
                        .set_minimum(kind(min), n(min))
                        .set_midpoint(kind(mid), n(mid))
                        .set_maximum(kind(max), n(max))
                        .set_minimum_color(color(&min.color))
                        .set_midpoint_color(color(&mid.color))
                        .set_maximum_color(color(&max.color))),
                };
            }
        }
    }
    Ok(())
}
