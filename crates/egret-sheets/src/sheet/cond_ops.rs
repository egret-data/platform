//! Ops on conditional formatting rules and alternating colours (G7b B2), and what the ops on
//! cells do to them. `ops.rs` only calls in here; what a rule may hold is in
//! [`crate::sheet::cond_rules`].

use std::collections::{BTreeMap, BTreeSet};

use crate::coedit::steps::{BandAction, RuleAction, Step};
use crate::dto::{CellOp, CellSource, SheetObject, TabBanding, TabCondFormats};
use crate::sheet::cond::{Banding, CondRule, CondTarget};
use crate::sheet::cond_rules::{self, Issue, Moved, Place};
use crate::sheet::content::Grid;
use crate::sheet::merges;
use crate::sheet::model::ModelTab;
use crate::sheet::ops::{grid_mut, invalid, name_of, Applied, Env, ObjectMap, OpFailure};
use crate::sheet::shift::Axis;

/// What a list of ops did to rules and alternating colours.
#[derive(Debug, Default)]
pub struct Changes {
    /// Sheet tabs whose own rules differ from before the ops.
    pub rule_tabs: BTreeSet<String>,
    /// Sheet tabs whose alternating colours do.
    pub band_tabs: BTreeSet<String>,
    /// How many ops changed a rule, and how many changed alternating colours (the audit row).
    pub rule_ops: usize,
    pub band_ops: usize,
}

/// Whether `op` edits rules or alternating colours.
pub fn is_cond_op(op: &CellOp) -> bool {
    matches!(
        op,
        CellOp::CondInsert { .. }
            | CellOp::CondUpdate { .. }
            | CellOp::CondDelete { .. }
            | CellOp::CondMove { .. }
            | CellOp::BandSet { .. }
            | CellOp::BandDelete { .. }
    )
}

fn input(index: usize, what: &str, (field, reason): Issue) -> OpFailure {
    OpFailure::Input {
        field: format!("ops[{index}].{what}.{field}"),
        reason,
    }
}

/// Apply one op of [`is_cond_op`]; returns its inverse.
pub(super) fn apply(
    index: usize,
    op: &CellOp,
    key: &str,
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    objects: &mut ObjectMap,
    applied: &mut Applied,
) -> Result<Vec<CellOp>, OpFailure> {
    let tab = Some(key.to_string());
    let object = match op {
        CellOp::BandSet { band, .. } => {
            let grid = grid_mut(grids, key);
            let stored = cond_rules::stored_band(band);
            let inverse = set_band(index, grid, band)?;
            applied.cond.band_ops += 1;
            if inverse.as_ref() != Some(&stored) {
                applied.cur.tail.push(Step::Band {
                    tab: key.to_string(),
                    id: stored.id.clone(),
                    action: BandAction::Set,
                    range: stored.range,
                });
            }
            return Ok(vec![match inverse {
                Some(band) => CellOp::BandSet { tab, band },
                None => CellOp::BandDelete {
                    tab,
                    id: band.id.clone(),
                },
            }]);
        }
        CellOp::BandDelete { id, .. } => {
            let grid = grid_mut(grids, key);
            let Some(at) = grid.banding.iter().position(|b| b.id == *id) else {
                return Err(invalid(
                    index,
                    format!("No alternating colours `{id}` on this sheet"),
                ));
            };
            applied.cond.band_ops += 1;
            let band = grid.banding.remove(at);
            applied.cur.tail.push(Step::Band {
                tab: key.to_string(),
                id: band.id.clone(),
                action: BandAction::Delete,
                range: band.range,
            });
            return Ok(vec![CellOp::BandSet { tab, band }]);
        }
        CellOp::CondInsert { object, .. }
        | CellOp::CondUpdate { object, .. }
        | CellOp::CondDelete { object, .. }
        | CellOp::CondMove { object, .. } => object.clone(),
        _ => unreachable!("only rule ops reach here"),
    };
    let inverse = match &object {
        None => {
            let (names, sheet) = sheet_names(grids, env, key);
            let place = Place::Sheet {
                sheets: &names,
                sheet,
            };
            edit_rules(
                index,
                op,
                &tab,
                &place,
                &mut grid_mut(grids, key).cond_formats,
                key,
                None,
                applied,
            )?
        }
        Some(id) => {
            let found = objects
                .get_mut(key)
                .and_then(|list| list.iter_mut().find(|o| o.id() == id));
            let Some(SheetObject::Table { cond_formats, .. }) = found else {
                return Err(invalid(index, format!("No table `{id}` on this sheet")));
            };
            let inverse = edit_rules(
                index,
                op,
                &tab,
                &Place::Table,
                cond_formats,
                key,
                Some(id.as_str()),
                applied,
            )?;
            applied.object_tabs.insert(key.to_string());
            inverse
        }
    };
    applied.cond.rule_ops += 1;
    Ok(vec![inverse])
}

/// The names of the sheet tabs and the place of `key` among them.
fn sheet_names(
    grids: &BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    key: &str,
) -> (Vec<String>, u32) {
    let names = grids.keys().map(|k| name_of(env, k).to_string()).collect();
    let sheet = grids.keys().position(|k| k == key).unwrap_or(0);
    (names, sheet as u32)
}

/// Apply a rule op to one list; returns its inverse.
#[allow(clippy::too_many_arguments)]
fn edit_rules(
    index: usize,
    op: &CellOp,
    tab: &Option<String>,
    place: &Place<'_>,
    rules: &mut Vec<CondRule>,
    key: &str,
    object: Option<&str>,
    applied: &mut Applied,
) -> Result<CellOp, OpFailure> {
    let record = |applied: &mut Applied,
                  id: &str,
                  action: RuleAction,
                  at: usize,
                  len: usize,
                  ranges: Vec<crate::dto::CellRange>| {
        applied.cur.tail.push(Step::Rule {
            tab: key.to_string(),
            object: object.map(str::to_string),
            id: id.to_string(),
            action,
            at: at as u32,
            len: len as u32,
            ranges,
        });
    };
    let ranges_of = |rule: &CondRule| match &rule.target {
        CondTarget::Cells { ranges } => ranges.clone(),
        CondTarget::Columns { .. } => Vec::new(),
    };
    let find = |rules: &[CondRule], id: &str| {
        let at = rules.iter().position(|r| r.id == id);
        at.ok_or_else(|| invalid(index, format!("No rule `{id}` here")))
    };
    let counts = |rules: &[CondRule]| {
        cond_rules::check_counts(rules, place).map_err(|reason| OpFailure::Input {
            field: format!("ops[{index}].rule"),
            reason,
        })
    };
    let past = |n: usize| invalid(index, format!("That is past the last place of {n} rules"));
    let tab = tab.clone();
    let put_back = |rule: CondRule| match place {
        Place::Sheet { sheets, .. } => cond_rules::to_put_back(rule, sheets),
        Place::Table => rule,
    };
    match op {
        CellOp::CondInsert {
            object, rule, at, ..
        } => {
            cond_rules::check_rule(rule, place).map_err(|e| input(index, "rule", e))?;
            if rules.iter().any(|r| r.id == rule.id) {
                let e = ("id".to_string(), cond_rules::DUPLICATE_RULE.to_string());
                return Err(input(index, "rule", e));
            }
            let at = *at as usize;
            if at > rules.len() {
                return Err(past(rules.len()));
            }
            let stored = cond_rules::stored_rule(rule);
            let ranges = ranges_of(&stored);
            rules.insert(at, stored);
            counts(rules)?;
            record(
                applied,
                &rule.id,
                RuleAction::Inserted,
                at,
                rules.len(),
                ranges,
            );
            Ok(CellOp::CondDelete {
                tab,
                object: object.clone(),
                id: rule.id.clone(),
            })
        }
        CellOp::CondUpdate { object, rule, .. } => {
            let at = find(rules, &rule.id)?;
            cond_rules::check_rule(rule, place).map_err(|e| input(index, "rule", e))?;
            let new = cond_rules::stored_rule(rule);
            let ranges = ranges_of(&new);
            let old = std::mem::replace(&mut rules[at], new.clone());
            counts(rules)?;
            if old != new {
                record(
                    applied,
                    &rule.id,
                    RuleAction::Updated,
                    at,
                    rules.len(),
                    ranges,
                );
            }
            Ok(CellOp::CondUpdate {
                tab,
                object: object.clone(),
                rule: put_back(old),
            })
        }
        CellOp::CondDelete { object, id, .. } => {
            let at = find(rules, id)?;
            let removed = rules.remove(at);
            let ranges = ranges_of(&removed);
            record(applied, id, RuleAction::Deleted, at, rules.len(), ranges);
            Ok(CellOp::CondInsert {
                tab,
                object: object.clone(),
                rule: put_back(removed),
                at: at as u32,
            })
        }
        CellOp::CondMove { object, id, to, .. } => {
            let at = find(rules, id)?;
            if *to as usize >= rules.len() {
                return Err(past(rules.len()));
            }
            let rule = rules.remove(at);
            let ranges = ranges_of(&rule);
            rules.insert(*to as usize, rule);
            if *to as usize != at {
                record(
                    applied,
                    id,
                    RuleAction::Moved,
                    *to as usize,
                    rules.len(),
                    ranges,
                );
            }
            Ok(CellOp::CondMove {
                tab,
                object: object.clone(),
                id: id.clone(),
                to: at as u32,
            })
        }
        _ => unreachable!("only rule ops reach here"),
    }
}

/// Add `band` or put it in the place of the one with its id, which is returned.
fn set_band(index: usize, grid: &mut Grid, band: &Banding) -> Result<Option<Banding>, OpFailure> {
    cond_rules::check_band(band).map_err(|e| input(index, "band", e))?;
    let old = grid.banding.iter().position(|b| b.id == band.id);
    let clash = grid
        .banding
        .iter()
        .find(|b| b.id != band.id && merges::intersects(&b.range, &band.range));
    if let Some(other) = clash {
        return Err(OpFailure::ObjectOverlap {
            index,
            object: None,
            reason: format!(
                "Cells in {} already have alternating colours. Change those or pick other cells.",
                merges::a1(&other.range)
            ),
        });
    }
    if old.is_none() && grid.banding.len() >= cond_rules::MAX_BANDINGS {
        return Err(OpFailure::Input {
            field: format!("ops[{index}].band"),
            reason: format!(
                "A sheet can have up to {} ranges with alternating colours",
                cond_rules::MAX_BANDINGS
            ),
        });
    }
    let old = old.map(|at| grid.banding.remove(at));
    grid.banding.push(cond_rules::stored_band(band));
    cond_rules::sort_bands(&mut grid.banding);
    Ok(old)
}

/// The rules and alternating colours of every sheet tab.
pub(super) type Lists = BTreeMap<String, (Vec<CondRule>, Vec<Banding>)>;

pub(super) fn lists(grids: &BTreeMap<String, &mut Grid>) -> Lists {
    grids
        .iter()
        .map(|(k, g)| (k.clone(), (g.cond_formats.clone(), g.banding.clone())))
        .collect()
}

/// Record which tabs' lists differ from `before`; their content is stored again.
pub(super) fn note_changes(
    before: &Lists,
    grids: &BTreeMap<String, &mut Grid>,
    applied: &mut Applied,
) {
    for (key, grid) in grids {
        let Some((rules, bands)) = before.get(key) else {
            continue;
        };
        if *rules != grid.cond_formats {
            applied.cond.rule_tabs.insert(key.clone());
            applied.tabs.insert(key.clone());
        }
        if *bands != grid.banding {
            applied.cond.band_tabs.insert(key.clone());
            applied.tabs.insert(key.clone());
        }
    }
}

/// Rules and alternating colours follow lines inserted into (`insert`) or deleted from tab `key`,
/// and the formulas of every tab's rules the cells they read. Returns the ops that restore what
/// the opposite op would not bring back.
#[allow(clippy::too_many_arguments)]
pub(super) fn follow_lines(
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    key: &str,
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Vec<CellOp> {
    let lines = |insert| Moved::Lines {
        tab: name_of(env, key),
        axis,
        at,
        count,
        insert,
    };
    follow(grids, env, &lines(insert), Some(&lines(!insert)))
}

/// The same for the block `src` cut and pasted (`dr`, `dc`) away on tab `key`. A range wholly
/// inside the block goes with it on the same tab; any other stays.
pub(super) fn follow_block(
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    src: &CellSource,
    key: &str,
    dr: i64,
    dc: i64,
) -> Vec<CellOp> {
    let moved = Moved::Block {
        from: name_of(env, &src.tab),
        src: src.range,
        to: name_of(env, key),
        dr,
        dc,
    };
    follow(grids, env, &moved, None)
}

/// Apply `moved` to every tab's lists. `back` is what the op's inverse does to them by itself
/// before the returned ops run.
fn follow(
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    moved: &Moved<'_>,
    back: Option<&Moved<'_>>,
) -> Vec<CellOp> {
    let mut restore = Vec::new();
    let names: Vec<String> = grids.keys().map(|k| name_of(env, k).to_string()).collect();
    for (key, grid) in grids.iter_mut() {
        let here = name_of(env, key);
        if !grid.cond_formats.is_empty() {
            let rules = cond_rules::follow_all(&grid.cond_formats, here, moved);
            let old = std::mem::replace(&mut grid.cond_formats, rules);
            let undone = match back {
                Some(back) => cond_rules::follow_all(&grid.cond_formats, here, back),
                None => grid.cond_formats.clone(),
            };
            restore_rules(key, &old, &undone, &names, &mut restore);
        }
        if !grid.banding.is_empty() {
            let bands = cond_rules::follow_bands(&grid.banding, here, moved);
            let old = std::mem::replace(&mut grid.banding, bands);
            let undone = match back {
                Some(back) => cond_rules::follow_bands(&grid.banding, here, back),
                None => grid.banding.clone(),
            };
            restore_bands(key, &old, undone, &mut restore);
        }
    }
    restore
}

/// Ops that turn `now` into `old`. `now` is `old` with some rules changed or gone, in order, so
/// walking `old` puts each missing rule back in its own place.
fn restore_rules(
    key: &str,
    old: &[CondRule],
    now: &[CondRule],
    sheets: &[String],
    out: &mut Vec<CellOp>,
) {
    let tab = || Some(key.to_string());
    let put_back = |rule: &CondRule| cond_rules::to_put_back(rule.clone(), sheets);
    for (at, rule) in old.iter().enumerate() {
        match now.iter().find(|r| r.id == rule.id) {
            Some(r) if r == rule => {}
            Some(_) => out.push(CellOp::CondUpdate {
                tab: tab(),
                object: None,
                rule: put_back(rule),
            }),
            None => out.push(CellOp::CondInsert {
                tab: tab(),
                object: None,
                rule: put_back(rule),
                at: at as u32,
            }),
        }
    }
}

/// Ops that turn `now` into `old`. The changed ones are removed first: put back one by one, two
/// could share a cell on the way.
fn restore_bands(key: &str, old: &[Banding], now: Vec<Banding>, out: &mut Vec<CellOp>) {
    let tab = || Some(key.to_string());
    let changed: Vec<&Banding> = old.iter().filter(|b| !now.contains(b)).collect();
    for b in &changed {
        if now.iter().any(|n| n.id == b.id) {
            out.push(CellOp::BandDelete {
                tab: tab(),
                id: b.id.clone(),
            });
        }
    }
    out.extend(changed.into_iter().map(|b| CellOp::BandSet {
        tab: tab(),
        band: b.clone(),
    }));
}

/// What an ops request answers and audits about rules and alternating colours.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub cond_formats: Vec<TabCondFormats>,
    pub banding: Vec<TabBanding>,
    rule_ops: usize,
    band_ops: usize,
}

impl Outcome {
    /// A sheet's own rules or alternating colours differ from before the ops.
    pub(crate) fn changed(&self) -> bool {
        !self.cond_formats.is_empty() || !self.banding.is_empty()
    }

    pub(crate) fn of(tabs: &[ModelTab], applied: &Applied) -> Self {
        let mut out = Self {
            rule_ops: applied.cond.rule_ops,
            band_ops: applied.cond.band_ops,
            ..Self::default()
        };
        for t in tabs {
            if applied.cond.rule_tabs.contains(&t.key) {
                out.cond_formats.push(TabCondFormats {
                    tab: t.key.clone(),
                    rules: t.grid.cond_formats.clone(),
                });
            }
            if applied.cond.band_tabs.contains(&t.key) {
                out.banding.push(TabBanding {
                    tab: t.key.clone(),
                    bands: t.grid.banding.clone(),
                });
            }
        }
        out
    }

    /// Counts only: a rule's text, thresholds and columns stay out of the audit log.
    pub(crate) fn audit(&self, detail: &mut serde_json::Value) {
        if self.rule_ops > 0 {
            detail["cond_rules"] = self.rule_ops.into();
        }
        if self.band_ops > 0 {
            detail["bandings"] = self.band_ops.into();
        }
    }
}
