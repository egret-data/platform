//! What a sheet's rules set on the cells one viewer asked for (G7b B4).
//!
//! # A colour tells something about a value
//!
//! Everything here is read from the viewer's own model, so a colour never rests on a value the
//! engine did not give this viewer. On top of that a rule does not run at all, and answers why,
//! when it reads a cell whose value comes from
//!
//! * a column masked for the viewer, named by the cell's formula, a calculated column over it, a
//!   pivot that uses it, or any cell such a formula points at: [`CondSkipReason::Masked`];
//! * a source the viewer is refused or that could not be read, or a pivot without a result:
//!   [`CondSkipReason::SourceUnavailable`].
//!
//! A rule reads the cells of all its ranges and those its formula points at from any of them,
//! wherever the viewer looks: its answer is the same for every part of the sheet.
//!
//! Cells under a connected table are not the sheet's: the table has its own rules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use crate::cond_dto::{CondSkip, CondSkipReason};
use crate::dto::{Cell, CellRange};
use crate::sheet::cond::{
    matches, merge, scale_color, scale_ends, CondRule, CondStyle, CondTarget, CondValue, CondWhen,
    ScaleEnds,
};
use crate::sheet::cond_eval::{cells_of, CondError, RuleEval};
use crate::sheet::cond_rules::offset;
use crate::sheet::merges::intersects;
use crate::sheet::model::{same_name, SheetModel};
use crate::sheet::overlay::OverlayOutcome;
use crate::sheet::shift;
use crate::sheet::unknown::Columns;

/// What the request knows about the sheet besides the model.
#[derive(Debug, Clone, Default)]
pub struct Around {
    /// Cells under the connected tables of the sheet.
    pub tables: Vec<CellRange>,
    /// Pivots of any sheet that use a field masked for the viewer, by object id.
    pub masked_pivots: BTreeSet<String>,
    /// The formula rules ran out of time a moment ago: they answer `too_slow` without running.
    pub slow_formulas: bool,
}

/// Styles, matched cells `[row, column, style]` and the rules that did not run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Painted {
    pub styles: Vec<CondStyle>,
    pub cells: Vec<[u32; 3]>,
    pub skipped: Vec<CondSkip>,
    /// The formula rules ran past the deadline; the model is gone.
    pub out_of_time: bool,
}

impl Painted {
    /// Adds what the rules set on one cell, in priority order with each rule's `stop`.
    pub(crate) fn add(
        &mut self,
        at: (u32, u32),
        hits: impl Iterator<Item = (CondStyle, bool)>,
        known: &mut HashMap<CondStyle, u32>,
    ) {
        let Some(style) = merge(hits) else { return };
        let next = self.styles.len() as u32;
        let i = *known.entry(style.clone()).or_insert(next);
        if i == next {
            self.styles.push(style);
        }
        self.cells.push([at.0, at.1, i]);
    }
}

/// Why a cell's value does not reach the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hidden {
    Masked,
    Away,
}

/// Cells whose value rests on something the viewer is not shown, by reason.
#[derive(Debug, Default)]
struct Origins {
    masked: Columns,
    away: Columns,
}

/// A number, its row and its column.
type Placed = (f64, u32, u32);

/// Kept with the viewer's model, so it is never another viewer's and goes when the model does.
#[derive(Debug, Default)]
pub(super) struct CondMemo {
    /// The evaluation it was worked out from.
    at: usize,
    origins: Option<(BTreeSet<String>, Arc<Origins>)>,
    /// The ends of a scale over its whole ranges, by its targets and points.
    ends: Vec<(CondTarget, CondWhen, Option<ScaleEnds>)>,
    /// Every number of a sheet with its cell, the lowest first.
    numbers: Option<(u32, Arc<Vec<Placed>>)>,
}

/// A cell's value as rules see it, owned.
pub(crate) enum Seen {
    Empty,
    Number(String),
    Text(String),
    Bool(bool),
    Error,
}

impl Seen {
    pub(crate) fn of(cell: &Cell) -> Self {
        match cell {
            Cell::Null => Self::Empty,
            Cell::N { v } => Self::Number(v.clone()),
            Cell::S { v } => Self::Text(v.clone()),
            Cell::B { v } => Self::Bool(*v),
            Cell::D { v } | Cell::Ts { v } => match serial(v) {
                Some(n) => Self::Number(n),
                None => Self::Text(v.clone()),
            },
            Cell::E { .. } => Self::Error,
        }
    }

    pub(crate) fn value(&self) -> CondValue<'_> {
        match self {
            Self::Empty => CondValue::Empty,
            Self::Number(n) => CondValue::Number(n),
            Self::Text(t) => CondValue::Text(t),
            Self::Bool(b) => CondValue::Bool(*b),
            Self::Error => CondValue::Error,
        }
    }

    pub(crate) fn number(&self) -> Option<f64> {
        match self {
            Self::Number(n) => n.parse::<f64>().ok().filter(|x| x.is_finite()),
            _ => None,
        }
    }
}

/// A date (`YYYY-MM-DD`) or a timestamp (RFC 3339) as the serial number spreadsheets give it.
fn serial(v: &str) -> Option<String> {
    let epoch = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    if let Ok(d) = chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d") {
        return Some(d.signed_duration_since(epoch).num_days().to_string());
    }
    let t = chrono::DateTime::parse_from_rfc3339(v).ok()?.naive_utc();
    let days = t.date().signed_duration_since(epoch).num_days() as f64;
    let since = t.signed_duration_since(t.date().and_hms_opt(0, 0, 0)?);
    Some((days + since.num_milliseconds() as f64 / 86_400_000.0).to_string())
}

/// Whether one of `cells` is in `r` of `sheet`.
fn holds(cells: &Columns, sheet: u32, r: &CellRange) -> bool {
    let mut near = cells.range((sheet, r.c0)..=(sheet, r.c1));
    near.any(|(_, rows)| {
        let next = rows.get(rows.partition_point(|x| *x < r.r0));
        next.is_some_and(|x| *x <= r.r1)
    })
}

fn columns(keys: impl Iterator<Item = (u32, u32, u32)>) -> Columns {
    let mut out = Columns::new();
    for (s, r, c) in keys {
        out.entry((s, c)).or_default().push(r);
    }
    for rows in out.values_mut() {
        rows.sort_unstable();
        rows.dedup();
    }
    out
}

/// The cells the copies of `formula`, written for `anchor`, point at from anywhere in `on`: per
/// reference the smallest range around them all. `None` in a range: the whole sheet, where a
/// reference leaves the sheet for some of the cells.
pub(crate) fn reads(
    formula: &str,
    anchor: (u32, u32),
    on: &CellRange,
) -> Vec<(Option<String>, Option<CellRange>)> {
    let own = shift::refs(formula);
    let first = shift::refs(&offset(formula, anchor, (on.r0, on.c0)));
    let last = shift::refs(&offset(formula, anchor, (on.r1, on.c1)));
    if first.len() != own.len() || last.len() != own.len() {
        return own.into_iter().map(|(name, _)| (name, None)).collect();
    }
    // Every end of a reference moves evenly with the cell, so the extremes are at the corners.
    let around = |(name, a): (Option<String>, CellRange), b: CellRange| {
        let range = CellRange {
            r0: a.r0.min(b.r0),
            c0: a.c0.min(b.c0),
            r1: a.r1.max(b.r1),
            c1: a.c1.max(b.c1),
        };
        (name, Some(range))
    };
    let both = first.into_iter().zip(last);
    both.map(|(a, b)| around(a, b.1)).collect()
}

const WHOLE: CellRange = CellRange {
    r0: 0,
    c0: 0,
    r1: crate::sheet::content::MAX_ROWS - 1,
    c1: crate::sheet::content::MAX_COLS - 1,
};

impl SheetModel {
    /// What the rules of sheet `tab` set on the cells of `area` (at most
    /// [`crate::cond_dto::FORMAT_VIEW_MAX_CELLS`], checked by the caller), for this model's viewer.
    ///
    /// The model comes back unless a rule formula broke it or ran past `deadline`; the other
    /// rules have their answer then too.
    pub fn format_view(
        mut self,
        tab: &str,
        area: CellRange,
        around: &Around,
        deadline: Option<Instant>,
    ) -> (Option<Self>, Painted) {
        let mut out = Painted::default();
        let Some((sheet, rules)) = self
            .tab(tab)
            .map(|t| (t.sheet, t.grid.cond_formats.clone()))
        else {
            return (Some(self), out);
        };
        if rules.is_empty() {
            return (Some(self), out);
        }
        self.fresh_memo();
        let why: Vec<Option<CondSkipReason>> = self.hidden_from(sheet, &rules, around);
        let width = area.c1 - area.c0 + 1;
        let size = ((area.r1 - area.r0 + 1) * width) as usize;
        let mut seen: Vec<Option<Seen>> = (0..size).map(|_| None).collect();
        // Per cell, the rules that match it, in order.
        let mut hits: Vec<Vec<(usize, CondStyle)>> = vec![Vec::new(); size];
        let mut reasons = why;
        let mut formulas = Vec::new();
        for (i, rule) in rules.iter().enumerate() {
            let CondTarget::Cells { ranges } = &rule.target else {
                continue;
            };
            if reasons[i].is_some() || !ranges.iter().any(|r| intersects(r, &area)) {
                continue;
            }
            let ends = match &rule.when {
                CondWhen::Formula { .. } if around.slow_formulas => {
                    reasons[i] = Some(CondSkipReason::TooSlow);
                    continue;
                }
                CondWhen::Formula { .. } => {
                    formulas.push(i);
                    continue;
                }
                CondWhen::Scale { .. } => match self.ends_of(sheet, rule, &around.tables) {
                    Some(ends) => Some(ends),
                    None => continue,
                },
                _ => None,
            };
            for (r, c, at) in cells_of(&area, ranges, size) {
                let value = seen[at].get_or_insert_with(|| self.seen(sheet, r, c));
                let style = match &ends {
                    Some(ends) => scale_style(&rule.when, ends, value),
                    None => matches(&rule.when, &value.value())
                        .then(|| rule.style.clone().unwrap_or_default()),
                };
                hits[at].extend(style.map(|s| (i, s)));
            }
        }
        let mut back = Some(self);
        if !formulas.is_empty() {
            let list: Vec<&CondRule> = formulas.iter().map(|i| &rules[*i]).collect();
            let model = back.take().expect("put just above");
            let answers = match model.eval_rule_formulas(tab, area, &list, deadline) {
                Ok((mut model, answers)) => {
                    // The rules changed no value: what was worked out from them still stands.
                    model.cond.at = model.evaluations();
                    back = Some(model);
                    answers
                }
                Err(CondError::TooSlow) => {
                    out.out_of_time = true;
                    vec![RuleEval::TooCostly; list.len()]
                }
                Err(CondError::Failed | CondError::BadRequest) => {
                    vec![RuleEval::Failed; list.len()]
                }
            };
            for (i, answer) in formulas.into_iter().zip(answers) {
                match answer {
                    RuleEval::Cells(yes) => {
                        let style = rules[i].style.clone().unwrap_or_default();
                        for at in (0..size).filter(|at| yes[*at]) {
                            hits[at].push((i, style.clone()));
                        }
                    }
                    RuleEval::TooCostly => reasons[i] = Some(CondSkipReason::TooSlow),
                    RuleEval::Failed => reasons[i] = Some(CondSkipReason::FormulaError),
                }
            }
        }
        let mut known = HashMap::new();
        for (at, mut hits) in hits.into_iter().enumerate().filter(|(_, h)| !h.is_empty()) {
            let (r, c) = (area.r0 + at as u32 / width, area.c0 + at as u32 % width);
            if around.tables.iter().any(|t| intersects(t, &one(r, c))) {
                continue;
            }
            hits.sort_by_key(|h| h.0);
            let hits = hits.into_iter().map(|(i, style)| (style, rules[i].stop));
            out.add((r, c), hits, &mut known);
        }
        out.skipped = skips(&rules, reasons);
        (back, out)
    }

    /// Forgets what was worked out from an earlier evaluation.
    fn fresh_memo(&mut self) {
        if self.cond.at != self.evaluations() {
            self.cond = CondMemo {
                at: self.evaluations(),
                ..CondMemo::default()
            };
        }
    }

    /// The ids of the rules of sheet `tab` that may not run for this model's viewer: what they
    /// read is masked for them, refused to them or not there.
    pub fn hidden_rules(&mut self, tab: &str, around: &Around) -> BTreeSet<String> {
        let found = self
            .tab(tab)
            .map(|t| (t.sheet, t.grid.cond_formats.clone()));
        let Some((sheet, rules)) = found.filter(|(_, rules)| !rules.is_empty()) else {
            return BTreeSet::new();
        };
        self.fresh_memo();
        let why = self.hidden_from(sheet, &rules, around);
        let hidden = rules.into_iter().zip(why).filter(|(_, why)| why.is_some());
        hidden.map(|(rule, _)| rule.id).collect()
    }

    fn seen(&self, sheet: u32, r: u32, c: u32) -> Seen {
        self.value_at((sheet, r, c)).map_or(Seen::Empty, Seen::of)
    }

    /// The ends of a scale over the viewer's numbers in all its ranges; `None` without a number.
    fn ends_of(&mut self, sheet: u32, rule: &CondRule, tables: &[CellRange]) -> Option<ScaleEnds> {
        let same = |x: &&(CondTarget, CondWhen, _)| x.0 == rule.target && x.1 == rule.when;
        if let Some((_, _, ends)) = self.cond.ends.iter().find(same) {
            return *ends;
        }
        let CondTarget::Cells { ranges } = &rule.target else {
            return None;
        };
        let inside = |list: &[CellRange], r: u32, c: u32| {
            let holds = |x: &CellRange| x.r0 <= r && r <= x.r1 && x.c0 <= c && c <= x.c1;
            list.iter().any(holds)
        };
        let all = match &self.cond.numbers {
            Some((of, all)) if *of == sheet => all.clone(),
            _ => {
                let mut all: Vec<Placed> = self
                    .values_on(sheet)
                    .filter(|((r, c), _)| !inside(tables, *r, *c))
                    .filter_map(|((r, c), v)| Some((Seen::of(v).number()?, r, c)))
                    .collect();
                all.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let all = Arc::new(all);
                self.cond.numbers = Some((sheet, all.clone()));
                all
            }
        };
        let numbers = all.iter().filter(|(_, r, c)| inside(ranges, *r, *c));
        let numbers: Vec<f64> = numbers.map(|x| x.0).collect();
        let ends = scale_ends(&rule.when, &numbers);
        let entry = (rule.target.clone(), rule.when.clone(), ends);
        self.cond.ends.push(entry);
        ends
    }

    /// Per rule, why it may not run for this viewer.
    fn hidden_from(
        &mut self,
        sheet: u32,
        rules: &[CondRule],
        around: &Around,
    ) -> Vec<Option<CondSkipReason>> {
        let origins = self.origins(&around.masked_pivots);
        let mut out = Vec::with_capacity(rules.len());
        for rule in rules {
            let CondTarget::Cells { ranges } = &rule.target else {
                out.push(None);
                continue;
            };
            let mut read: BTreeSet<(u32, [u32; 4])> = BTreeSet::new();
            let key = |r: &CellRange| [r.r0, r.c0, r.r1, r.c1];
            read.extend(ranges.iter().map(|r| (sheet, key(r))));
            if let CondWhen::Formula { formula } = &rule.when {
                let anchor = ranges.first().map_or((0, 0), |r| (r.r0, r.c0));
                for (name, range) in ranges.iter().flat_map(|on| reads(formula, anchor, on)) {
                    let at = match name {
                        None => Some(sheet),
                        Some(n) => {
                            let at = self.names.iter().position(|x| same_name(x, &n));
                            at.map(|i| i as u32)
                        }
                    };
                    read.extend(at.map(|s| (s, key(&range.unwrap_or(WHOLE)))));
                }
            }
            let read: Vec<(u32, CellRange)> = read
                .into_iter()
                .map(|(s, [r0, c0, r1, c1])| (s, CellRange { r0, c0, r1, c1 }))
                .collect();
            let any = |cells: &Columns| read.iter().any(|(s, r)| holds(cells, *s, r));
            out.push(if any(&origins.masked) {
                Some(CondSkipReason::Masked)
            } else if any(&origins.away) || self.meets_unknown(&read) {
                Some(CondSkipReason::SourceUnavailable)
            } else {
                None
            });
        }
        out
    }

    /// The cells whose value comes from what the viewer is not shown, and every formula that
    /// rests on one.
    fn origins(&mut self, masked_pivots: &BTreeSet<String>) -> Arc<Origins> {
        if let Some((of, found)) = &self.cond.origins {
            if of == masked_pivots {
                return found.clone();
            }
        }
        let mut seeds: BTreeMap<bool, Vec<(u32, u32, u32)>> = BTreeMap::new();
        for (key, why) in self.hidden_sources() {
            seeds.entry(why == Hidden::Masked).or_default().push(key);
        }
        for (sheet, o) in &self.overlays {
            for (_, range) in o.placed_by().filter(|(id, _)| masked_pivots.contains(*id)) {
                let rows = range.r0..=range.r1;
                let cells = rows.flat_map(|r| (range.c0..=range.c1).map(move |c| (r, c)));
                let list = seeds.entry(true).or_default();
                list.extend(cells.map(|(r, c)| (*sheet, r, c)));
            }
            for x in o.shown() {
                if matches!(x.outcome, OverlayOutcome::Error(_)) {
                    let at = (*sheet, x.anchor.r, x.anchor.c);
                    seeds.entry(false).or_default().push(at);
                }
            }
        }
        let held = self.unknown.held().map(|k| (k.0, k.1, k.2));
        seeds.entry(false).or_default().extend(held);
        let mut closed = |why: bool| {
            let first = seeds.remove(&why).unwrap_or_default();
            if first.is_empty() {
                return Columns::new();
            }
            let from = columns(first.iter().copied());
            let more = self.resting_on(|_| false, |s, r, _| holds(&from, s, r));
            columns(first.into_iter().chain(more))
        };
        let found = Arc::new(Origins {
            masked: closed(true),
            away: closed(false),
        });
        self.cond.origins = Some((masked_pivots.clone(), found.clone()));
        found
    }
}

fn one(r: u32, c: u32) -> CellRange {
    CellRange {
        r0: r,
        c0: c,
        r1: r,
        c1: c,
    }
}

/// What a scale sets on a value: its colour as the fill.
pub(crate) fn scale_style(when: &CondWhen, ends: &ScaleEnds, value: &Seen) -> Option<CondStyle> {
    scale_color(when, ends, &value.value()).map(|fill| CondStyle {
        fill: Some(fill),
        ..CondStyle::default()
    })
}

/// The rules with a reason, in order.
pub(crate) fn skips(rules: &[CondRule], reasons: Vec<Option<CondSkipReason>>) -> Vec<CondSkip> {
    let both = rules.iter().zip(reasons);
    both.filter_map(|(rule, reason)| {
        Some(CondSkip {
            rule: rule.id.clone(),
            reason: reason?,
        })
    })
    .collect()
}
