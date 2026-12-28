//! What a stored conditional formatting rule may hold, and how rules and alternating colours
//! follow the cells (G7b B2).
//!
//! One validator for every way a rule comes in: a `cond_*` op, a table object in an op or a
//! document, and an imported file.

use std::collections::BTreeSet;

use crate::dto::{CellRange, SheetObject};
use crate::sheet::cond::{
    cmp_decimal, Banding, CondRule, CondStyle, CondTarget, CondWhen, NumOp, PointKind, ScalePoint,
};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::cost;
use crate::sheet::merges;
use crate::sheet::model::same_name;
use crate::sheet::shift::{self, Axis, Edit};
use crate::sheet::whitelist::{self, Verdict, HIDDEN_SHEET};

/// Rules one sheet, and one table, may have.
pub const MAX_RULES: usize = 100;
/// Custom formula rules one sheet may have.
pub const MAX_FORMULA_RULES: usize = 10;
/// Ranges or columns one rule may have.
pub const MAX_TARGETS: usize = 20;
/// Characters of a rule's text or formula.
pub const MAX_RULE_TEXT: usize = 255;
/// Alternating colours one sheet may have.
pub const MAX_BANDINGS: usize = 20;
/// Longest id of a rule or of alternating colours.
const MAX_ID: usize = 32;
/// A formula is not parsed at all past this many bytes: 255 characters of which every second one
/// is a range with a long sheet name stay below it.
const MAX_FORMULA_BYTES: usize = 32 * 1024;

/// The sentence for a rule a table cannot have.
pub const TABLE_RULE_REASON: &str = "Use a calculated column, then colour that column";

/// What is wrong with a rule: the field inside it (`when.a`, `target.ranges[2]`) and a sentence.
pub type Issue = (String, String);

/// Where a list of rules belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place<'a> {
    /// A sheet tab; its formulas are read with the names of the sheet tabs.
    Sheet {
        /// Names of the workbook's sheet tabs.
        sheets: &'a [String],
        /// The place of this one in `sheets`.
        sheet: u32,
    },
    Table,
}

fn issue<T>(field: impl Into<String>, reason: impl Into<String>) -> Result<T, Issue> {
    Err((field.into(), reason.into()))
}

/// The id of a rule or of alternating colours.
pub fn check_id(id: &str) -> Result<(), Issue> {
    let ok = (1..=MAX_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
    if ok {
        Ok(())
    } else {
        issue("id", "An id has 1 to 32 characters of a-z, 0-9 and _")
    }
}

fn check_color(field: &str, color: &str) -> Result<(), Issue> {
    let hex = color.strip_prefix('#').unwrap_or("");
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        issue(field, "A colour is a hex colour such as #fde2e1")
    }
}

fn check_range(field: &str, r: &CellRange) -> Result<(), Issue> {
    if r.r0 > r.r1 || r.c0 > r.c1 {
        return issue(field, "The range ends before it starts");
    }
    if r.r1 >= MAX_ROWS || r.c1 >= MAX_COLS {
        return issue(
            field,
            format!("The range is outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
        );
    }
    Ok(())
}

fn check_number(field: &str, n: &str) -> Result<(), Issue> {
    if cmp_decimal(n, n).is_some() {
        Ok(())
    } else {
        issue(field, "Type a number such as 50000 or -1.5")
    }
}

fn check_target(target: &CondTarget, place: &Place<'_>) -> Result<(), Issue> {
    match (target, place) {
        (CondTarget::Cells { ranges }, Place::Sheet { .. }) => {
            if !(1..=MAX_TARGETS).contains(&ranges.len()) {
                return issue("target.ranges", "A rule can have 1 to 20 ranges");
            }
            ranges
                .iter()
                .enumerate()
                .try_for_each(|(i, r)| check_range(&format!("target.ranges[{i}]"), r))
        }
        (CondTarget::Columns { columns }, Place::Table) => {
            if !(1..=MAX_TARGETS).contains(&columns.len()) {
                return issue("target.columns", "A rule can have 1 to 20 columns");
            }
            let bad = columns
                .iter()
                .position(|c| c.is_empty() || c.chars().count() > MAX_RULE_TEXT);
            match bad {
                None => Ok(()),
                Some(i) => issue(format!("target.columns[{i}]"), "Pick a column of the table"),
            }
        }
        (CondTarget::Columns { .. }, _) => {
            issue("target.kind", "A rule on sheet cells takes ranges")
        }
        (CondTarget::Cells { .. }, _) => issue("target.kind", "A rule on a table takes columns"),
    }
}

fn check_point(field: &str, p: &ScalePoint, place: &Place<'_>) -> Result<(), Issue> {
    check_color(&format!("{field}.color"), &p.color)?;
    let wrong_end = match field {
        "when.min" => p.kind == PointKind::Max,
        "when.max" => p.kind == PointKind::Min,
        _ => matches!(p.kind, PointKind::Min | PointKind::Max),
    };
    if wrong_end {
        return issue(
            format!("{field}.kind"),
            "The lowest value is for the first colour only and the highest for the last",
        );
    }
    if p.kind == PointKind::Percentile && *place == Place::Table {
        return issue(format!("{field}.kind"), TABLE_RULE_REASON);
    }
    let at = format!("{field}.value");
    match (p.kind, &p.value) {
        (PointKind::Min | PointKind::Max, None) => Ok(()),
        (PointKind::Min | PointKind::Max, Some(_)) => {
            issue(at, "The lowest and highest value take no number")
        }
        (_, None) => issue(at, "Type a number such as 50000 or -1.5"),
        (PointKind::Number, Some(v)) => {
            check_number(&at, v)?;
            // A scale works in f64: a number past it would never give a colour.
            match v.parse::<f64>() {
                Ok(n) if n.is_finite() => Ok(()),
                _ => issue(at, "This number is too large for a colour scale"),
            }
        }
        (_, Some(v)) => {
            check_number(&at, v)?;
            match v.parse::<f64>() {
                Ok(n) if (0.0..=100.0).contains(&n) => Ok(()),
                _ => issue(at, "Type a number from 0 to 100"),
            }
        }
    }
}

fn check_when(when: &CondWhen, place: &Place<'_>) -> Result<(), Issue> {
    match when {
        CondWhen::Number { op, a, b } => {
            check_number("when.a", a)?;
            let two = matches!(op, NumOp::Between | NumOp::NotBetween);
            match b {
                Some(b) if two => check_number("when.b", b),
                None if two => issue("when.b", "Type the other number"),
                Some(_) => issue(
                    "when.b",
                    "Only a rule between two numbers takes a second one",
                ),
                None => Ok(()),
            }
        }
        CondWhen::Text { value, .. } => match value.chars().count() {
            0 => issue("when.value", "Type the text to look for"),
            n if n > MAX_RULE_TEXT => {
                issue("when.value", "A rule's text can have up to 255 characters")
            }
            _ => Ok(()),
        },
        CondWhen::Empty | CondWhen::NotEmpty => Ok(()),
        // Its text is checked with the sheet it is for, in `check_rule`.
        CondWhen::Formula { .. } if *place == Place::Table => issue("when.kind", TABLE_RULE_REASON),
        CondWhen::Formula { .. } => Ok(()),
        CondWhen::Scale { min, mid, max } => {
            check_point("when.min", min, place)?;
            if let Some(mid) = mid {
                check_point("when.mid", mid, place)?;
            }
            check_point("when.max", max, place)
        }
    }
}

fn check_style(rule: &CondRule) -> Result<(), Issue> {
    let scale = matches!(rule.when, CondWhen::Scale { .. });
    match &rule.style {
        None if scale => Ok(()),
        Some(_) if scale => issue("style", "A colour scale has its own colours"),
        None => issue("style", "Pick at least one format for the rule"),
        Some(s) if *s == CondStyle::default() => {
            issue("style", "Pick at least one format for the rule")
        }
        Some(s) => {
            if let Some(c) = &s.color {
                check_color("style.color", c)?;
            }
            if let Some(c) = &s.fill {
                check_color("style.fill", c)?;
            }
            Ok(())
        }
    }
}

/// Characters of a formula for the limit: a cell reference, its sheet name included, counts as
/// two, and so does a broken one. So a formula at the limit stays inside it when rows move or a
/// sheet gets a longer name, and an undo can always put it back.
fn formula_len(formula: &str) -> usize {
    let refs = shift::ref_lengths(formula);
    let shorter: usize = refs.iter().map(|n| n.saturating_sub(2)).sum();
    let broken = formula.matches("#REF!").count() * ("#REF!".len() - 2);
    formula.chars().count().saturating_sub(shorter + broken)
}

/// Whether a `[` stands outside `"text"` and `'sheet names'`: a table reference.
pub(super) fn reads_table(formula: &str) -> bool {
    let (mut in_text, mut in_name) = (false, false);
    formula.chars().any(|ch| {
        match ch {
            '"' if !in_name => in_text = !in_text,
            '\'' if !in_text => in_name = !in_name,
            '[' => return !in_text && !in_name,
            _ => {}
        }
        false
    })
}

/// The sheets `formula` names that are not in `sheets`, as written.
fn missing_sheets(formula: &str, sheets: &[String]) -> BTreeSet<String> {
    let named = shift::refs(formula)
        .into_iter()
        .filter_map(|(name, _)| name);
    named
        .filter(|n| !sheets.iter().any(|s| same_name(s, n)))
        .collect()
}

/// `rule` for an undo step: a reference to a sheet deleted since the rule was saved is `#REF!`,
/// which never matches either. As it is, [`check_rule`] would refuse the undo.
pub(super) fn to_put_back(mut rule: CondRule, sheets: &[String]) -> CondRule {
    if let CondWhen::Formula { formula } = &mut rule.when {
        for tab in missing_sheets(formula, sheets) {
            for (axis, count) in [(Axis::Rows, MAX_ROWS), (Axis::Cols, MAX_COLS)] {
                let gone = Edit::Delete {
                    tab: &tab,
                    axis,
                    at: 0,
                    count,
                };
                let new = whitelist::parse_guarded(|| shift::rewrite(formula, "", &gone));
                if let Ok(Some(new)) = new {
                    *formula = new;
                }
            }
        }
    }
    rule
}

/// A rule's formula, written for `anchor` of the sheet: the functions sheet tabs have, no table
/// and no hidden sheet.
fn check_formula(
    formula: &str,
    anchor: &CellRange,
    sheets: &[String],
    sheet: u32,
) -> Result<(), String> {
    let too_long = || "A rule's formula can have up to 255 characters".to_string();
    if formula
        .strip_prefix('=')
        .is_none_or(|f| f.trim().is_empty())
    {
        return Err("A custom formula starts with =, such as =$A1>100".into());
    }
    if formula.len() > MAX_FORMULA_BYTES {
        return Err(too_long());
    }
    if reads_table(formula) {
        return Err("A rule's formula can't read a table. Point it at a cell that does".into());
    }
    let mut names = sheets.to_vec();
    names.push(HIDDEN_SHEET.to_string());
    let ctx = whitelist::Context {
        sheets: &names,
        sheet,
        row: anchor.r0,
        col: anchor.c0,
    };
    let (verdict, calls) = whitelist::check_costed(formula, &ctx);
    if let Some((_, sentence)) = verdict.substitute() {
        return Err(sentence);
    }
    if !missing_sheets(formula, sheets).is_empty() {
        let (_, sentence) = Verdict::HiddenRef.substitute().expect("a refusal");
        return Err(sentence);
    }
    // Whatever the cells hold and however few are asked for, it would never run. A rule that is
    // too slow only for a large part of the sheet is stored: a smaller part still gets its colours.
    let once = std::iter::once(((sheet, 0, 0), calls.as_slice()));
    if let Err(e) = cost::check_workbook_with(once, |_, _, _| Some(0.0)) {
        let name = e.refused.first().map_or("It", |(_, name)| name);
        return Err(format!(
            "{name} would take too long in a rule. Use smaller numbers, or point it at a cell"
        ));
    }
    if formula_len(formula) > MAX_RULE_TEXT {
        return Err(too_long());
    }
    Ok(())
}

/// Check one rule for the list it goes to.
pub fn check_rule(rule: &CondRule, place: &Place<'_>) -> Result<(), Issue> {
    check_id(&rule.id)?;
    check_target(&rule.target, place)?;
    check_when(&rule.when, place)?;
    check_style(rule)?;
    if let (
        CondWhen::Formula { formula },
        CondTarget::Cells { ranges },
        Place::Sheet { sheets, sheet },
    ) = (&rule.when, &rule.target, place)
    {
        check_formula(formula, &ranges[0], sheets, *sheet)
            .map_err(|reason| ("when.formula".to_string(), reason))?;
    }
    Ok(())
}

fn is_formula(rule: &CondRule) -> bool {
    matches!(rule.when, CondWhen::Formula { .. })
}

/// The limits of a whole list. The field is empty: it is about the list, not one rule.
pub fn check_counts(rules: &[CondRule], place: &Place<'_>) -> Result<(), String> {
    let table = *place == Place::Table;
    if rules.len() > MAX_RULES {
        let what = if table { "table" } else { "sheet" };
        return Err(format!("A {what} can have up to {MAX_RULES} rules"));
    }
    if rules.iter().filter(|r| is_formula(r)).count() > MAX_FORMULA_RULES {
        return Err(format!(
            "A sheet can have up to {MAX_FORMULA_RULES} custom formula rules"
        ));
    }
    Ok(())
}

/// Check the rules a table object carries; the field starts at `cond_formats`.
pub fn check_object(object: &SheetObject) -> Result<(), Issue> {
    let SheetObject::Table { cond_formats, .. } = object else {
        return Ok(());
    };
    check_counts(cond_formats, &Place::Table).map_err(|r| ("cond_formats".to_string(), r))?;
    let mut ids = BTreeSet::new();
    for (i, rule) in cond_formats.iter().enumerate() {
        check_rule(rule, &Place::Table)
            .map_err(|(field, reason)| (format!("cond_formats[{i}].{field}"), reason))?;
        if !ids.insert(rule.id.as_str()) {
            return issue(format!("cond_formats[{i}].id"), DUPLICATE_RULE);
        }
    }
    Ok(())
}

pub const DUPLICATE_RULE: &str = "Another rule already has this id";

/// Check alternating colours on their own; overlaps are the caller's.
pub fn check_band(band: &Banding) -> Result<(), Issue> {
    check_id(&band.id)?;
    check_range("range", &band.range)?;
    if let Some(c) = &band.header {
        check_color("header", c)?;
    }
    check_color("first", &band.first)?;
    check_color("second", &band.second)
}

fn lower(c: &mut Option<String>) {
    if let Some(c) = c {
        c.make_ascii_lowercase();
    }
}

/// The rule as stored: colours in lower case.
pub fn stored_rule(rule: &CondRule) -> CondRule {
    let mut out = rule.clone();
    if let Some(s) = &mut out.style {
        lower(&mut s.color);
        lower(&mut s.fill);
    }
    if let CondWhen::Scale { min, mid, max } = &mut out.when {
        for p in [Some(min), mid.as_mut(), Some(max)].into_iter().flatten() {
            p.color.make_ascii_lowercase();
        }
    }
    out
}

/// Alternating colours as stored: in lower case.
pub fn stored_band(band: &Banding) -> Banding {
    let mut out = band.clone();
    lower(&mut out.header);
    out.first.make_ascii_lowercase();
    out.second.make_ascii_lowercase();
    out
}

// ── following the cells ──────────────────────────────────────────────────────

/// What an op did to the cells of the workbook, for the rules that must follow.
#[derive(Debug, Clone, Copy)]
pub enum Moved<'a> {
    /// `count` lines inserted before `at` of tab `tab` (a name), or deleted from it.
    Lines {
        tab: &'a str,
        axis: Axis,
        at: u32,
        count: u32,
        insert: bool,
    },
    /// The block `src` of tab `from` cut and pasted (`dr`, `dc`) away on tab `to`.
    Block {
        from: &'a str,
        src: CellRange,
        to: &'a str,
        dr: i64,
        dc: i64,
    },
}

impl Moved<'_> {
    fn edit(&self) -> Edit<'_> {
        match *self {
            Self::Lines {
                tab,
                axis,
                at,
                count,
                insert: true,
            } => Edit::Insert {
                tab,
                axis,
                at,
                count,
            },
            Self::Lines {
                tab,
                axis,
                at,
                count,
                ..
            } => Edit::Delete {
                tab,
                axis,
                at,
                count,
            },
            Self::Block {
                from,
                src,
                to,
                dr,
                dc,
            } => Edit::Move {
                from,
                src,
                to,
                dr,
                dc,
            },
        }
    }

    /// Where a range of tab `here` is afterwards; `None` when no cell of it is left. A range past
    /// the last line of the sheet is cut there, so a rule never blocks an insert.
    fn range(&self, here: &str, r: &CellRange) -> Option<CellRange> {
        match *self {
            Self::Lines {
                tab,
                axis,
                at,
                count,
                insert,
            } if tab == here => {
                let line = |lo, hi, max: u32| {
                    let (lo, hi) = merges::shift_line(lo, hi, at, count, insert)?;
                    (lo < max).then(|| (lo, hi.min(max - 1)))
                };
                match axis {
                    Axis::Rows => {
                        line(r.r0, r.r1, MAX_ROWS).map(|(r0, r1)| CellRange { r0, r1, ..*r })
                    }
                    Axis::Cols => {
                        line(r.c0, r.c1, MAX_COLS).map(|(c0, c1)| CellRange { c0, c1, ..*r })
                    }
                }
            }
            Self::Block {
                from,
                src,
                to,
                dr,
                dc,
            } if from == here && to == here && merges::contains(&src, r) => Some(CellRange {
                r0: moved_by(r.r0, dr),
                c0: moved_by(r.c0, dc),
                r1: moved_by(r.r1, dr),
                c1: moved_by(r.c1, dc),
            }),
            _ => Some(*r),
        }
    }

    /// Where a cell of range `r` on tab `here` is afterwards; `None` when it was deleted, cut away
    /// from a range that stays, or pasted over.
    fn cell(&self, here: &str, r: &CellRange, at: (u32, u32)) -> Option<(u32, u32)> {
        let one = CellRange {
            r0: at.0,
            c0: at.1,
            r1: at.0,
            c1: at.1,
        };
        if let Self::Block {
            from,
            src,
            to,
            dr,
            dc,
        } = *self
        {
            let follows = from == here && to == here && merges::contains(&src, r);
            let dst = CellRange {
                r0: moved_by(src.r0, dr),
                c0: moved_by(src.c0, dc),
                r1: moved_by(src.r1, dr),
                c1: moved_by(src.c1, dc),
            };
            let cut = from == here && merges::contains(&src, &one);
            let covered = to == here && merges::contains(&dst, &one);
            if !follows && (cut || covered) {
                return None;
            }
            return Some(if follows {
                (moved_by(at.0, dr), moved_by(at.1, dc))
            } else {
                at
            });
        }
        self.range(here, &one).map(|x| (x.r0, x.c0))
    }
}

fn moved_by(v: u32, d: i64) -> u32 {
    // The op checked that both ends are inside the sheet.
    u32::try_from(i64::from(v) + d).unwrap_or(0)
}

/// Lines of a range that [`formula_after`] looks at, per axis.
const SAMPLES: u32 = 16;

/// Up to [`SAMPLES`] of `lo..=hi`, evenly spread, both ends included.
fn spread(lo: u32, hi: u32) -> impl Iterator<Item = u32> {
    let steps = (hi - lo).min(SAMPLES - 1);
    (0..=steps).map(move |i| {
        let part = u64::from(hi - lo) * u64::from(i) / u64::from(steps.max(1));
        lo + part as u32
    })
}

pub(crate) fn offset(formula: &str, from: (u32, u32), to: (u32, u32)) -> String {
    let edit = Edit::Offset {
        dr: i64::from(to.0) - i64::from(from.0),
        dc: i64::from(to.1) - i64::from(from.1),
    };
    shift::rewrite(formula, "", &edit).unwrap_or_else(|| formula.to_string())
}

/// The formula of a rule after `moved`, written for the new top-left cell of its first range.
///
/// One formula stands for every cell of the range, and an edit can treat them differently: with
/// `=A1<>A2` on A1:A100, a row inserted at 2 changes the distance for the first cell only. So the
/// formula of some cells spread over the range is rewritten as if each cell held its own, and the
/// form most of them agree on wins; one that the edit broke (`#REF!`) wins only when all are.
fn formula_after(
    formula: &str,
    here: &str,
    moved: &Moved<'_>,
    old_anchor: (u32, u32),
    old: &CellRange,
    new_anchor: (u32, u32),
) -> String {
    let edit = moved.edit();
    let broken = |f: &str| f.matches("#REF!").count();
    let before = broken(formula);
    // (form, how many cells have it), in the order met.
    let mut forms: Vec<(String, usize)> = Vec::new();
    let mut add = |cell: (u32, u32)| {
        let Some(now) = moved.cell(here, old, cell) else {
            return;
        };
        let own = offset(formula, old_anchor, cell);
        let own = shift::rewrite(&own, here, &edit).unwrap_or(own);
        let form = offset(&own, now, new_anchor);
        match forms.iter_mut().find(|(f, _)| *f == form) {
            Some((_, n)) => *n += 1,
            None => forms.push((form, 1)),
        }
    };
    match *moved {
        Moved::Lines {
            tab,
            axis,
            at,
            count,
            insert,
        } => {
            let (lo, hi) = match axis {
                Axis::Rows => (old.r0, old.r1),
                Axis::Cols => (old.c0, old.c1),
            };
            // Of a range that loses lines, only those that stay count.
            let gone = if tab == here && !insert { count } else { 0 };
            let (first, last) = merges::shift_line(lo, hi, at, gone, false).unwrap_or((lo, hi));
            for line in spread(first, last) {
                let line = if line >= at { line + gone } else { line };
                add(match axis {
                    Axis::Rows => (line, old.c0),
                    Axis::Cols => (old.r0, line),
                });
            }
        }
        Moved::Block { .. } => {
            for r in spread(old.r0, old.r1).step_by(3) {
                for c in spread(old.c0, old.c1).step_by(3) {
                    add((r, c));
                }
            }
        }
    }
    let mut best: Option<&(String, usize)> = None;
    for f in &forms {
        let rank = |f: &(String, usize)| (broken(&f.0) <= before, f.1);
        if best.is_none_or(|b| rank(f) > rank(b)) {
            best = Some(f);
        }
    }
    // Every cell gone from a range that stays: the formula still speaks about its own cells.
    best.map_or_else(|| offset(formula, old_anchor, new_anchor), |f| f.0.clone())
}

/// `rule` of tab `here` after `moved`; `None` when none of its cells is left.
pub fn follow(rule: &CondRule, here: &str, moved: &Moved<'_>) -> Option<CondRule> {
    let CondTarget::Cells { ranges } = &rule.target else {
        return Some(rule.clone());
    };
    let kept: Vec<(CellRange, CellRange)> = ranges
        .iter()
        .filter_map(|r| Some((*r, moved.range(here, r)?)))
        .collect();
    let (old, new) = *kept.first()?;
    let mut out = rule.clone();
    out.target = CondTarget::Cells {
        ranges: kept.into_iter().map(|(_, new)| new).collect(),
    };
    if let CondWhen::Formula { formula } = &mut out.when {
        let anchor = (ranges[0].r0, ranges[0].c0);
        let rewritten = whitelist::parse_guarded(|| {
            formula_after(formula, here, moved, anchor, &old, (new.r0, new.c0))
        });
        // The formula was read when it was saved, so this cannot fail; if it does, keep it.
        if let Ok(f) = rewritten {
            *formula = f;
        }
    }
    Some(out)
}

/// The rules of tab `here` after `moved`, in the same order.
pub fn follow_all(rules: &[CondRule], here: &str, moved: &Moved<'_>) -> Vec<CondRule> {
    rules
        .iter()
        .filter_map(|r| follow(r, here, moved))
        .collect()
}

/// The order alternating colours are stored in: none shares a cell, so it has no meaning and an
/// undo gives the same content whatever the order of its ops.
pub fn sort_bands(bands: &mut [Banding]) {
    bands.sort_by(|a, b| {
        let key = |b: &Banding| (b.range.r0, b.range.c0);
        key(a).cmp(&key(b)).then_with(|| a.id.cmp(&b.id))
    });
}

/// Alternating colours of tab `here` after `moved`. Those a cut and paste would put over others
/// stay where they are.
pub fn follow_bands(bands: &[Banding], here: &str, moved: &Moved<'_>) -> Vec<Banding> {
    let mut out: Vec<Banding> = bands
        .iter()
        .filter_map(|b| {
            let range = moved.range(here, &b.range)?;
            Some(Banding { range, ..b.clone() })
        })
        .collect();
    if matches!(moved, Moved::Block { .. }) {
        // One that goes back can be in the way of another: until none is.
        while let Some(i) = (0..out.len()).find(|&i| {
            let mut others = out.iter().enumerate().filter(|(j, _)| *j != i);
            out[i].range != bands[i].range
                && others.any(|(_, o)| merges::intersects(&o.range, &out[i].range))
        }) {
            out[i].range = bands[i].range;
        }
    }
    sort_bands(&mut out);
    out
}

/// Give the rules' formulas the new names of renamed sheets; true when one changed.
pub fn rename(rules: &mut [CondRule], edit: &Edit<'_>) -> bool {
    let mut changed = false;
    for rule in rules {
        if let CondWhen::Formula { formula } = &mut rule.when {
            let new = whitelist::parse_guarded(|| shift::rewrite(formula, "", edit));
            if let Ok(Some(new)) = new {
                *formula = new;
                changed = true;
            }
        }
    }
    changed
}
