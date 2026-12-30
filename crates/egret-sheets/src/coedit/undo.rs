//! Co-editing T9 — undo: a write with `undo: true` takes back the write at its `base_rev`.
//!
//! Its ops are that write's `inverse`, so they are in the places the sheet had right after it.
//! Three things differ from any other late write, and are settled here before
//! [`transform::rebase_in`] moves the ops:
//!
//! - a delete that was itself undone did not happen, so it must not drop anything: the pair is
//!   taken out of the log and what came between is told as if the lines had stayed;
//! - cells that others changed since are left out (`changed_by_other`), text and style apart;
//! - the writer's own later changes in the same browser tab do not stand in the way.

mod blocks;
mod carried;
mod touch;

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::coedit::dto::{DropReason, Dropped, LineAxis, OpRejected, RejectReason};
use crate::coedit::steps::{rectangles, CellChange, Step};
use crate::coedit::transform::{self, Entry, Names, Rejected};
use crate::collab::dto::Person;
use crate::dto::{Anchor, CellAddr, CellOp, CellRange, ClearWhat, CopyMode};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use blocks::Blocks;

/// Who undoes: a browser tab of one person.
#[derive(Debug, Clone, Copy)]
pub struct Undoer {
    pub author: Uuid,
    pub client: Uuid,
}

impl Undoer {
    fn wrote(&self, entry: &Entry) -> bool {
        entry.client == Some(self.client)
            && entry.author.as_ref().is_some_and(|a| a.id == self.author)
    }
}

/// What [`rebase`] made of an undo.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Undone {
    pub ops: Vec<CellOp>,
    pub dropped: Vec<Dropped>,
    /// For the log, after the write's own steps: cells later undos must not write over.
    pub kept: Vec<Step>,
}

/// A comment thread ("note") of another person, at its place at the head of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub tab: String,
    pub r: u32,
    pub c: u32,
    pub by: Option<Person>,
}

/// Whether [`rebase`] wants the log before the undone write.
pub fn wants_earlier(undone: &Entry) -> bool {
    carried::may_carry(undone)
}

/// [`transform::rebase_in`] for an undo. `log` starts with the undone write itself (seq = the
/// request's `base_rev`) and goes up to the head; `earlier` is the log before it, as far back as
/// there is one (see [`wants_earlier`]).
pub fn rebase(
    ops: Vec<CellOp>,
    default_tab: &str,
    log: Vec<Entry>,
    earlier: &[Entry],
    names: &Names,
    who: Undoer,
) -> Result<Undone, Rejected> {
    rebase_with_notes(ops, default_tab, log, earlier, names, who, &[])
}

/// [`rebase`] with the other people's notes, at their places at the head.
pub fn rebase_with_notes(
    ops: Vec<CellOp>,
    default_tab: &str,
    mut log: Vec<Entry>,
    earlier: &[Entry],
    names: &Names,
    who: Undoer,
    notes: &[Note],
) -> Result<Undone, Rejected> {
    let Some(base) = log.first().map(|e| e.seq) else {
        return Ok(Undone {
            ops,
            ..Undone::default()
        });
    };
    // Earlier requests of this same undo: the ops sent now already follow them.
    let parts: Vec<usize> = (1..log.len())
        .filter(|&i| who.wrote(&log[i]) && log[i].undoes.contains(&base))
        .collect();
    let head = log.last().map_or(base, |e| e.seq);
    let too_old = Rejected::VersionTooOld { current_rev: head };
    // What the walk would refuse is refused before any of the work here.
    transform::affordable(&ops, &log)?;
    let pairs = carried::pairs(&log[0], earlier, who).ok_or_else(|| too_old.clone())?;
    let written: Vec<(String, CellRange)> = parts.iter().flat_map(|&i| typed(&log[i])).collect();
    cancel(&mut log, &parts);
    log.remove(0);
    for i in parts.iter().rev() {
        log[i - 1].steps.retain(|s| matches!(s, Step::Kept { .. }));
    }

    let mut touches = touch::Touches::build(&log, who, notes).ok_or_else(|| too_old.clone())?;
    let pins = std::mem::take(&mut touches.pins);
    let mut held = protected(&log, who, pins).ok_or_else(|| too_old.clone())?;
    touches.guard(&ops, default_tab, &held)?;
    // The writer's own cells and objects are theirs to take back; only places still move.
    for entry in log.iter_mut().filter(|e| who.wrote(e)) {
        entry.steps.retain(|s| {
            matches!(
                s,
                Step::Insert { .. }
                    | Step::Delete { .. }
                    | Step::Move { .. }
                    | Step::Renamed { .. }
                    | Step::Tab { .. }
                    | Step::Kept { .. }
                    | Step::Reset
            )
        });
    }
    let stay = carried::holds(&pairs, &ops, default_tab, &held, &written, &log, names);
    held.cells.extend(stay.iter().cloned());
    held.lines.extend(stay.iter().cloned());

    let kept = keep_others(ops, default_tab, held)?;
    let (ops, origin): (Vec<CellOp>, Vec<usize>) = kept.ops.into_iter().unzip();
    let sent = |i: usize| origin.get(i).copied().unwrap_or(i);
    let mut dropped = kept.dropped;
    let done = transform::rebase_in(ops, default_tab, &log, names).map_err(|r| match r {
        Rejected::OpRejected(mut why) => {
            why.index = sent(why.index as usize) as u32;
            Rejected::OpRejected(why)
        }
        Rejected::InvalidOp { index, reason } => Rejected::InvalidOp {
            index: sent(index),
            reason,
        },
        other => other,
    })?;
    dropped.extend(done.dropped.into_iter().map(|mut d| {
        d.index = sent(d.index as usize) as u32;
        d
    }));
    dropped.sort_by_key(|d| d.index);
    let kept = left_in_place(stay, &log, default_tab, &done.ops);
    Ok(Undone {
        ops: done.ops,
        dropped,
        kept,
    })
}

/// The cells an entry wrote a text in.
fn typed(entry: &Entry) -> impl Iterator<Item = (String, CellRange)> + '_ {
    entry.steps.iter().flat_map(|s| match s {
        Step::Cells {
            tab, ranges, what, ..
        } if !matches!(what, Some(CellChange::Style | CellChange::Rewrite)) => {
            ranges.iter().map(|r| (tab.clone(), *r)).collect()
        }
        _ => Vec::new(),
    })
}

/// `stay`, in the places after `log` and the undo's own `ops`, as steps of the log.
fn left_in_place(
    mut stay: Vec<Held>,
    log: &[Entry],
    default_tab: &str,
    ops: &[CellOp],
) -> Vec<Step> {
    for step in log.iter().flat_map(|e| &e.steps) {
        stay = follow(stay, step);
    }
    for op in ops {
        if let Some(step) = line_step(op, default_tab) {
            stay = follow(stay, &step);
        }
    }
    // By tab and person, the person's name and cells.
    type Theirs = (Option<Person>, BTreeSet<(u32, u32)>);
    let mut cells: BTreeMap<(String, Option<Uuid>), Theirs> = BTreeMap::new();
    for h in stay {
        let of = (h.tab, h.by.as_ref().map(|p| p.id));
        let (_, at) = cells.entry(of).or_insert((h.by, BTreeSet::new()));
        at.insert((h.range.r0, h.range.c0));
    }
    cells
        .into_iter()
        .map(|((tab, _), (by, at))| Step::Kept {
            tab,
            ranges: rectangles(&at),
            by,
        })
        .collect()
}

fn line_step(op: &CellOp, default_tab: &str) -> Option<Step> {
    let (tab, axis, at, count, insert) = match op {
        CellOp::InsertRows { tab, at, count } => (tab, LineAxis::Rows, *at, *count, true),
        CellOp::InsertCols { tab, at, count } => (tab, LineAxis::Cols, *at, *count, true),
        CellOp::DeleteRows { tab, at, count } => (tab, LineAxis::Rows, *at, *count, false),
        CellOp::DeleteCols { tab, at, count } => (tab, LineAxis::Cols, *at, *count, false),
        _ => return None,
    };
    let tab = tab.clone().unwrap_or_else(|| default_tab.to_string());
    Some(if insert {
        Step::Insert {
            tab,
            axis,
            at,
            count,
        }
    } else {
        Step::Delete {
            tab,
            axis,
            at,
            count,
        }
    })
}

/// Blocks looked at, over all of an undo, in finding what others changed. Past this the log is
/// too much to walk.
const MOST_LOOKS: usize = 20_000_000;

// ── undone pairs ────────────────────────────────────────────────────────────

/// Takes out of `log` what a later entry of it took back. The first entry is the undone write;
/// its own pair are the `parts`.
fn cancel(log: &mut [Entry], parts: &[usize]) {
    let base = log[0].seq;
    let mut taken = BTreeSet::new();
    let mut pairs: Vec<(usize, Vec<usize>)> = Vec::new();
    if !parts.is_empty() {
        taken.insert(0);
        taken.extend(parts.iter().copied());
        pairs.push((0, parts.to_vec()));
    }
    // Newest first, so an undo that was itself undone takes nothing back.
    for u in (1..log.len()).rev() {
        if taken.contains(&u) {
            continue;
        }
        let Some(of) = log[u].undoes.iter().find(|&&s| s > base) else {
            continue;
        };
        let d = (of - base) as usize;
        if d >= u || taken.contains(&d) {
            continue;
        }
        taken.insert(d);
        // All requests of that undo.
        let all: Vec<usize> = (d + 1..=u)
            .filter(|&i| {
                log[i].undoes.contains(of)
                    && log[i].client == log[u].client
                    && (i == u || !taken.contains(&i))
            })
            .collect();
        taken.extend(all.iter().copied());
        pairs.push((d, all));
    }
    // The shortest span first: what lies inside another pair is gone before that one is moved.
    pairs.sort_by_key(|(d, u)| u.last().map_or(0, |last| last - d));
    for (d, undone_by) in pairs {
        let gaps = cancel_deletes(log, d, &undone_by);
        cancel_written(log, d, &undone_by, gaps);
        cancel_things(log, d, &undone_by);
    }
}

/// Takes out whole-thing steps a write made and its undo put back: a rule, band, object, link,
/// merge, layout, tab or name. What only one of the two touched stays.
fn cancel_things(log: &mut [Entry], d: usize, undone_by: &[usize]) {
    let mut removed: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut touches = Vec::new();
    for (j, step) in log[d].steps.iter().enumerate() {
        if matches!(
            step,
            Step::Rule { .. }
                | Step::Band { .. }
                | Step::Object { .. }
                | Step::Link { .. }
                | Step::Merged { .. }
                | Step::Unmerged { .. }
                | Step::Layout { .. }
                | Step::Tab { .. }
                | Step::Renamed { .. }
        ) {
            touches.push(j);
        }
    }
    for j in touches {
        let step = log[d].steps[j].clone();
        for &i in undone_by {
            let found = log[i]
                .steps
                .iter()
                .enumerate()
                .find(|(k, s)| !removed.contains(&(i, *k)) && pairs_thing(&step, s));
            if let Some((k, _)) = found {
                removed.insert((d, j));
                removed.insert((i, k));
                break;
            }
        }
    }
    if removed.is_empty() {
        return;
    }
    let mut entries: Vec<usize> = undone_by.to_vec();
    entries.push(d);
    for i in entries {
        let drop: BTreeSet<usize> = removed
            .iter()
            .filter(|(e, _)| *e == i)
            .map(|(_, k)| *k)
            .collect();
        if drop.is_empty() {
            continue;
        }
        let mut k = 0usize;
        log[i].steps.retain(|_| {
            let keep = !drop.contains(&k);
            k += 1;
            keep
        });
    }
}

/// Whether `b` is `a` undone: the same whole thing, back to where it was.
fn pairs_thing(a: &Step, b: &Step) -> bool {
    match (a, b) {
        (
            Step::Rule {
                tab: at,
                object: ao,
                id: ai,
                ..
            },
            Step::Rule {
                tab: bt,
                object: bo,
                id: bi,
                ..
            },
        ) => at == bt && ao == bo && ai == bi,
        (
            Step::Band {
                tab: at, id: ai, ..
            },
            Step::Band {
                tab: bt, id: bi, ..
            },
        ) => at == bt && ai == bi,
        (Step::Object { id: ai, .. }, Step::Object { id: bi, .. }) => ai == bi,
        (Step::Link { id: ai, .. }, Step::Link { id: bi, .. }) => ai == bi,
        (
            Step::Merged { tab: at, .. } | Step::Unmerged { tab: at, .. },
            Step::Merged { tab: bt, .. } | Step::Unmerged { tab: bt, .. },
        ) => at == bt,
        (Step::Layout { tab: at, .. }, Step::Layout { tab: bt, .. }) => at == bt,
        (Step::Tab { .. }, Step::Tab { .. }) => {
            let a = tab_step_keys(a);
            let b = tab_step_keys(b);
            a.iter().any(|k| b.contains(k))
        }
        (
            Step::Renamed {
                kind: ak,
                tab: at,
                object: ao,
                ..
            },
            Step::Renamed {
                kind: bk,
                tab: bt,
                object: bo,
                ..
            },
        ) => ak == bk && (at == bt || (at.is_none() && bt.is_none())) && ao == bo,
        _ => false,
    }
}

/// The sheet keys a tab step speaks of.
fn tab_step_keys(step: &Step) -> Vec<String> {
    let mut out = Vec::new();
    if let Step::Tab {
        deleted,
        inserted,
        restored,
        moved,
        chart_own,
        chart_back,
    } = step
    {
        if let Some(d) = deleted {
            out.push(d.tab.key.clone());
        }
        if let Some(t) = inserted {
            out.push(t.key.clone());
        }
        if let Some(t) = restored {
            out.push(t.key.clone());
        }
        if let Some(m) = moved {
            out.push(m.key.clone());
        }
        if let Some(c) = chart_own {
            out.push(c.tab.clone());
            out.push(c.from_tab.clone());
        }
        if let Some(c) = chart_back {
            out.push(c.tab.clone());
            out.push(c.from_tab.clone());
        }
    }
    out
}

/// A block of the log's steps, and how many of them came before the places it is told in.
type Placed = (usize, Held);

/// Takes out what entry `d` changed and `undone_by` put back: the cells both wrote, text and style
/// apart. What only one of the two wrote is a change like any other, so it stays. `gaps` are
/// lines the undo put back, with all their cells.
fn cancel_written(log: &mut [Entry], d: usize, undone_by: &[usize], gaps: Vec<Placed>) {
    let last = undone_by.last().copied().unwrap_or(d);
    let places = |s: &&Step| {
        matches!(
            s,
            Step::Insert { .. } | Step::Delete { .. } | Step::Move { .. }
        )
    };
    let steps: Vec<Step> = log[d..=last]
        .iter()
        .flat_map(|e| e.steps.iter().filter(places).cloned())
        .collect();
    // For each step of an entry, how many of `steps` are done once it is.
    let mut done = 0;
    let after: Vec<Vec<usize>> = log[d..=last]
        .iter()
        .map(|e| {
            e.steps
                .iter()
                .map(|s| {
                    done += usize::from(places(&s));
                    done
                })
                .collect()
        })
        .collect();
    let blocks = |i: usize| -> Vec<Placed> {
        let mut out = Vec::new();
        for (k, step) in log[i].steps.iter().enumerate() {
            // A cut changes both of its ends.
            if let Step::Move { from, src, to, dst } = step {
                for (tab, range) in [(from, *src), (to, landing(src, *dst))] {
                    out.extend([true, false].map(|text| {
                        let held = Held {
                            text,
                            ..Held::text(tab, range, None)
                        };
                        (after[i - d][k], held)
                    }));
                }
                continue;
            }
            let Step::Cells {
                tab, ranges, what, ..
            } = step
            else {
                continue;
            };
            for text in [true, false] {
                if !changes(*what, text) {
                    continue;
                }
                out.extend(ranges.iter().map(|r| {
                    let held = Held {
                        text,
                        ..Held::text(tab, *r, None)
                    };
                    (after[i - d][k], held)
                }));
            }
        }
        out
    };
    let mut wrote = blocks(d);
    let theirs: Vec<Placed> = undone_by.iter().flat_map(|&i| blocks(i)).collect();
    let cuts: Vec<bool> = log[d]
        .steps
        .iter()
        .enumerate()
        .map(|(k, step)| {
            let Step::Move { src, dst, from, to } = step else {
                return false;
            };
            let landing = landing(src, *dst);
            theirs.iter().any(|(at, h)| {
                carry(h.clone(), &steps, *at, after[0][k]).iter().any(|h| {
                    h.tab == *to && overlap(&h.range, &landing).is_some()
                        || h.tab == *from && overlap(&h.range, src).is_some()
                })
            })
        })
        .collect();
    // What of `from` is left once `taken` is, in the places of `at`.
    let left = |block: &Held, at: usize, taken: &[Placed]| -> Vec<CellRange> {
        let mut out = vec![block.range];
        for (from, h) in taken {
            if h.text != block.text || out.is_empty() {
                continue;
            }
            let less = |out: Vec<CellRange>, h: &Held| {
                if h.tab == block.tab && out.iter().any(|r| overlap(r, &h.range).is_some()) {
                    out.into_iter().flat_map(|r| without(r, &h.range)).collect()
                } else {
                    out
                }
            };
            out = if *from == at {
                less(out, h)
            } else {
                carry(h.clone(), &steps, *from, at).iter().fold(out, less)
            };
        }
        out
    };
    let mut told: Vec<(usize, Vec<Step>)> = Vec::new();
    let tell = |i: usize, taken: &[Placed]| -> Vec<Step> {
        let mut out = Vec::new();
        for (k, step) in log[i].steps.iter().enumerate() {
            match step {
                Step::Cells {
                    tab,
                    ranges,
                    what,
                    cleared,
                } if *what != Some(CellChange::Rewrite) => {
                    let at = after[i - d][k];
                    let [text, style] = [true, false].map(|text| -> Vec<CellRange> {
                        if !changes(*what, text) {
                            return Vec::new();
                        }
                        ranges
                            .iter()
                            .flat_map(|r| {
                                let block = Held {
                                    text,
                                    ..Held::text(tab, *r, None)
                                };
                                left(&block, at, taken)
                            })
                            .collect()
                    });
                    let mut push = |ranges: Vec<CellRange>, what| {
                        if !ranges.is_empty() {
                            out.push(Step::Cells {
                                tab: tab.clone(),
                                ranges,
                                what,
                                cleared: *cleared,
                            });
                        }
                    };
                    if text == style {
                        push(text, *what);
                    } else {
                        push(text, Some(CellChange::Text));
                        push(style, Some(CellChange::Style));
                    }
                }
                Step::Cells { .. } => {}
                // A cut none of whose cells were put back still has them as its writer's. Its
                // places are not followed: it may have been of empty cells, and be undone.
                Step::Move { from, src, to, dst } if i == d => {
                    if !cuts[k] {
                        let cells = |tab: &String, range| Step::Cells {
                            tab: tab.clone(),
                            ranges: vec![range],
                            what: None,
                            cleared: false,
                        };
                        out.extend([cells(from, *src), cells(to, landing(src, *dst))]);
                    }
                }
                _ => out.push(step.clone()),
            }
        }
        out
    };
    for &i in undone_by {
        let mut of = wrote.clone();
        of.extend(gaps.iter().flat_map(|(before, h)| {
            let at = before.checked_sub(1).map_or(0, |k| after[0][k]);
            [true, false].map(|text| (at, Held { text, ..h.clone() }))
        }));
        told.push((i, tell(i, &of)));
    }
    told.push((d, tell(d, &theirs)));
    wrote.clear();
    for (i, steps) in told {
        log[i].steps = steps;
    }
}

/// The cells a cut of `src` to `dst` landed on.
fn landing(src: &CellRange, dst: CellAddr) -> CellRange {
    CellRange {
        r0: dst.r,
        c0: dst.c,
        r1: dst.r + (src.r1 - src.r0),
        c1: dst.c + (src.c1 - src.c0),
    }
}

/// Whether a `Cells` step of `what` changed the text, or else the style.
fn changes(what: Option<CellChange>, text: bool) -> bool {
    match what {
        None => true,
        Some(CellChange::Text) => text,
        Some(CellChange::Style) => !text,
        Some(CellChange::Rewrite) => false,
    }
}

/// `held`, told in the places after `from` of `steps`, in the places after `to` of them.
fn carry(held: Held, steps: &[Step], from: usize, to: usize) -> Vec<Held> {
    let mut held = vec![held];
    if from <= to {
        for step in &steps[from..to] {
            held = follow(held, step);
        }
    } else {
        for step in steps[to..from].iter().rev() {
            held = follow(held, &reversed(step));
        }
    }
    held
}

/// The step that takes a step of places back.
fn reversed(step: &Step) -> Step {
    match step.clone() {
        Step::Insert {
            tab,
            axis,
            at,
            count,
        } => Step::Delete {
            tab,
            axis,
            at,
            count,
        },
        Step::Delete {
            tab,
            axis,
            at,
            count,
        } => Step::Insert {
            tab,
            axis,
            at,
            count,
        },
        Step::Move { from, src, to, dst } => Step::Move {
            from: to,
            src: landing(&src, dst),
            to: from,
            dst: CellAddr {
                r: src.r0,
                c: src.c0,
            },
        },
        other => other,
    }
}

/// Lines a delete took out and a later insert put back, while the log between is told.
#[derive(Debug, Clone)]
struct Gap {
    tab: String,
    axis: LineAxis,
    at: u32,
    count: u32,
}

/// Takes out every delete of entry `d` that an insert of `undone_by` put back, and says which
/// lines those were.
fn cancel_deletes(log: &mut [Entry], d: usize, undone_by: &[usize]) -> Vec<Placed> {
    let mut gaps: Vec<Placed> = Vec::new();
    let deletes: Vec<usize> = log[d]
        .steps
        .iter()
        .enumerate()
        .filter_map(|(i, s)| matches!(s, Step::Delete { .. }).then_some(i))
        .collect();
    // The last first: nothing of this write comes between it and its insert.
    for at in deletes.into_iter().rev() {
        let Step::Delete {
            tab,
            axis,
            at: line,
            count,
        } = log[d].steps[at].clone()
        else {
            continue;
        };
        let mut gap = Gap {
            tab,
            axis,
            at: line,
            count,
        };
        let mut told: Vec<(usize, Vec<Step>)> = Vec::new();
        let mut found = None;
        let last = undone_by.last().copied().unwrap_or(d);
        for (i, entry) in log.iter().enumerate().take(last + 1).skip(d) {
            let from = if i == d { at + 1 } else { 0 };
            let mut steps = entry.steps[..from].to_vec();
            for (j, step) in entry.steps.iter().enumerate().skip(from) {
                if found.is_none() && undone_by.contains(&i) && gap.is_put_back(step) {
                    found = Some((i, j));
                    steps.push(step.clone());
                } else if found.is_none() {
                    steps.extend(gap.pass(step));
                } else {
                    steps.push(step.clone());
                }
            }
            told.push((i, steps));
            if found.is_some() {
                break;
            }
        }
        // Not put back: the delete stands, and the log stays as it was.
        let Some((entry, step)) = found else {
            continue;
        };
        for (i, steps) in told {
            // The insert is still at the place it had, counted from the end of its entry.
            if i == entry {
                let after = log[i].steps.len() - step;
                let insert = steps.len() - after;
                log[i].steps = steps;
                log[i].steps.remove(insert);
            } else {
                log[i].steps = steps;
            }
        }
        log[d].steps.remove(at);
        let stayed = Step::Insert {
            tab: gap.tab.clone(),
            axis: gap.axis,
            at: line,
            count,
        };
        for (before, held) in &mut gaps {
            *before -= 1;
            // Lines of the other axis are not moved by these.
            if let Some(moved) = follow(vec![held.clone()], &stayed).pop() {
                *held = moved;
            }
        }
        let whole = CellRange {
            r0: 0,
            c0: 0,
            r1: MAX_ROWS - 1,
            c1: MAX_COLS - 1,
        };
        let band = spanning(whole, gap.axis, line, line + count - 1);
        gaps.push((at, Held::text(&gap.tab, band, None)));
    }
    gaps
}

impl Gap {
    fn is_put_back(&self, step: &Step) -> bool {
        matches!(step, Step::Insert { tab, axis, at, count }
            if *tab == self.tab && *axis == self.axis && *at == self.at && *count == self.count)
    }

    /// `step`, made while the lines were out, as it would read had they stayed. The gap moves on
    /// to where it is after the step.
    fn pass(&mut self, step: &Step) -> Vec<Step> {
        let (gap, n) = (self.at, self.count);
        let on = |tab: &str, axis: LineAxis| tab == self.tab && axis == self.axis;
        match step {
            Step::Insert {
                tab,
                axis,
                at,
                count,
            } if on(tab, *axis) => {
                // At the gap itself the lines that stayed come after the new ones.
                let at = if *at > gap {
                    at + n
                } else {
                    self.at += count;
                    *at
                };
                vec![Step::Insert {
                    tab: tab.clone(),
                    axis: *axis,
                    at,
                    count: *count,
                }]
            }
            Step::Delete {
                tab,
                axis,
                at,
                count,
            } if on(tab, *axis) => {
                let delete = |at, count| Step::Delete {
                    tab: tab.clone(),
                    axis: *axis,
                    at,
                    count,
                };
                if at + count <= gap {
                    self.at -= count;
                    vec![delete(*at, *count)]
                } else if *at >= gap {
                    vec![delete(at + n, *count)]
                } else {
                    // Around the gap: two deletes, the higher first.
                    let below = gap - at;
                    self.at = *at;
                    vec![delete(gap + n, count - below), delete(*at, below)]
                }
            }
            Step::Cells {
                tab,
                ranges,
                what,
                cleared,
            } if *tab == self.tab => vec![Step::Cells {
                tab: tab.clone(),
                ranges: ranges.iter().flat_map(|r| self.around(r)).collect(),
                what: *what,
                cleared: *cleared,
            }],
            Step::Merged {
                tab,
                added,
                removed,
            } if *tab == self.tab => vec![Step::Merged {
                tab: tab.clone(),
                added: added.iter().map(|r| self.stretched(r)).collect(),
                removed: removed.iter().map(|r| self.stretched(r)).collect(),
            }],
            Step::Unmerged { tab, ranges } if *tab == self.tab => vec![Step::Unmerged {
                tab: tab.clone(),
                ranges: ranges.iter().map(|r| self.stretched(r)).collect(),
            }],
            Step::Move { from, src, to, dst } => {
                let src = if *from == self.tab {
                    self.stretched(src)
                } else {
                    *src
                };
                let mut dst = *dst;
                if *to == self.tab {
                    match self.axis {
                        LineAxis::Rows if dst.r >= gap => dst.r += n,
                        LineAxis::Cols if dst.c >= gap => dst.c += n,
                        _ => {}
                    }
                }
                vec![Step::Move {
                    from: from.clone(),
                    src,
                    to: to.clone(),
                    dst,
                }]
            }
            Step::Band {
                tab,
                id,
                action,
                range,
            } if *tab == self.tab => vec![Step::Band {
                tab: tab.clone(),
                id: id.clone(),
                action: *action,
                range: self.stretched(range),
            }],
            Step::Rule {
                tab,
                object,
                id,
                action,
                at,
                len,
                ranges,
            } if *tab == self.tab => vec![Step::Rule {
                tab: tab.clone(),
                object: object.clone(),
                id: id.clone(),
                action: *action,
                at: *at,
                len: *len,
                ranges: ranges.iter().map(|r| self.stretched(r)).collect(),
            }],
            Step::Link {
                tab,
                id,
                object,
                range,
                header,
                action,
            } if *tab == self.tab => vec![Step::Link {
                tab: tab.clone(),
                id: id.clone(),
                object: object.clone(),
                range: self.stretched(range),
                header: *header,
                action: *action,
            }],
            Step::Object {
                tab,
                id,
                kind,
                action,
                from_tab,
                from,
                to,
                index,
                key,
                size,
            } if *tab == self.tab => {
                let shift = |a: Anchor| -> Anchor {
                    let mut a = a;
                    match self.axis {
                        LineAxis::Rows if a.r >= gap => a.r += n,
                        LineAxis::Cols if a.c >= gap => a.c += n,
                        _ => {}
                    }
                    a
                };
                vec![Step::Object {
                    tab: tab.clone(),
                    id: id.clone(),
                    kind: *kind,
                    action: *action,
                    from_tab: from_tab.clone(),
                    from: from.map(shift),
                    to: to.map(shift),
                    index: *index,
                    key: key.clone(),
                    size: *size,
                }]
            }
            Step::Layout {
                tab,
                rows,
                cols,
                frozen,
            } if *tab == self.tab => {
                let shift = |list: &[u32]| -> Vec<u32> {
                    list.iter()
                        .map(|l| match self.axis {
                            LineAxis::Rows if *l >= gap => *l + n,
                            LineAxis::Cols if *l >= gap => *l + n,
                            _ => *l,
                        })
                        .collect()
                };
                vec![Step::Layout {
                    tab: tab.clone(),
                    rows: shift(rows),
                    cols: shift(cols),
                    frozen: frozen.clone(),
                }]
            }
            Step::Kept { tab, ranges, by } if *tab == self.tab => vec![Step::Kept {
                tab: tab.clone(),
                ranges: ranges.iter().map(|r| self.stretched(r)).collect(),
                by: by.clone(),
            }],
            _ => vec![step.clone()],
        }
    }

    /// The cells of `r`, around the lines that stayed.
    fn around(&self, r: &CellRange) -> Vec<CellRange> {
        inserted(*r, self.axis, self.at, self.count)
    }

    /// The block `r`, with the lines that stayed inside it where they were.
    fn stretched(&self, r: &CellRange) -> CellRange {
        let mut r = *r;
        let (l0, l1) = match self.axis {
            LineAxis::Rows => (&mut r.r0, &mut r.r1),
            LineAxis::Cols => (&mut r.c0, &mut r.c1),
        };
        if *l0 >= self.at {
            *l0 += self.count;
        }
        if *l1 >= self.at {
            *l1 += self.count;
        }
        r
    }
}

// ── rectangles ──────────────────────────────────────────────────────────────

fn span(r: &CellRange, axis: LineAxis) -> (u32, u32) {
    match axis {
        LineAxis::Rows => (r.r0, r.r1),
        LineAxis::Cols => (r.c0, r.c1),
    }
}

fn spanning(mut r: CellRange, axis: LineAxis, l0: u32, l1: u32) -> CellRange {
    match axis {
        LineAxis::Rows => (r.r0, r.r1) = (l0, l1),
        LineAxis::Cols => (r.c0, r.c1) = (l0, l1),
    }
    r
}

/// `r` after `count` lines went in before `at`; the new lines are not part of it.
fn inserted(r: CellRange, axis: LineAxis, at: u32, count: u32) -> Vec<CellRange> {
    let (l0, l1) = span(&r, axis);
    if at > l1 {
        vec![r]
    } else if at <= l0 {
        vec![spanning(r, axis, l0 + count, l1 + count)]
    } else {
        vec![
            spanning(r, axis, l0, at - 1),
            spanning(r, axis, at + count, l1 + count),
        ]
    }
}

/// `r` after lines `at .. at + count` went.
fn deleted(r: CellRange, axis: LineAxis, at: u32, count: u32) -> Option<CellRange> {
    let (l0, l1) = span(&r, axis);
    let end = at + count;
    let n0 = if l0 >= end { l0 - count } else { l0.min(at) };
    let after = if l1 >= end {
        l1 + 1 - count
    } else {
        (l1 + 1).min(at)
    };
    (after > n0).then(|| spanning(r, axis, n0, after - 1))
}

fn overlap(a: &CellRange, b: &CellRange) -> Option<CellRange> {
    let r = CellRange {
        r0: a.r0.max(b.r0),
        c0: a.c0.max(b.c0),
        r1: a.r1.min(b.r1),
        c1: a.c1.min(b.c1),
    };
    (r.r0 <= r.r1 && r.c0 <= r.c1).then_some(r)
}

/// `r` without `cut`, in up to four blocks.
fn without(r: CellRange, cut: &CellRange) -> Vec<CellRange> {
    let Some(i) = overlap(&r, cut) else {
        return vec![r];
    };
    let mut out = Vec::new();
    if i.r0 > r.r0 {
        out.push(CellRange { r1: i.r0 - 1, ..r });
    }
    if i.r1 < r.r1 {
        out.push(CellRange { r0: i.r1 + 1, ..r });
    }
    let band = CellRange {
        r0: i.r0,
        r1: i.r1,
        ..r
    };
    if i.c0 > r.c0 {
        out.push(CellRange {
            c1: i.c0 - 1,
            ..band
        });
    }
    if i.c1 < r.c1 {
        out.push(CellRange {
            c0: i.c1 + 1,
            ..band
        });
    }
    out
}

fn cells_of(r: &CellRange) -> u64 {
    u64::from(r.r1 - r.r0 + 1) * u64::from(r.c1 - r.c0 + 1)
}

fn one(r: u32, c: u32) -> CellRange {
    CellRange {
        r0: r,
        c0: c,
        r1: r,
        c1: c,
    }
}

// ── what others changed ─────────────────────────────────────────────────────

/// Cells of a tab whose text or style is someone else's.
#[derive(Debug, Clone)]
struct Held {
    tab: String,
    range: CellRange,
    text: bool,
    by: Option<Person>,
    /// The cut that pasted over this place, counted from the start of the log: an op aimed here
    /// was aimed at what was there before it, so on the way back the block does not leave with
    /// that cut.
    pasted: Option<usize>,
    /// Set when the cells sit in lines added since the base, so they have no place among the
    /// other lines: only the lines of this axis mean anything. No write lands there, but a
    /// delete of these lines would take them along.
    only: Option<LineAxis>,
    /// Set on what someone else's cut carried to where it is now. A write of the carried cells
    /// follows them, so only a delete of lines, which would take them along, minds this.
    lines_only: bool,
    /// A non-text thing (merge, band, rule, link, size, object anchor): it stops a delete of
    /// lines, never a write of cells.
    pin: bool,
    /// A pin of a line as such: one cell in `dropped`, not its whole width.
    one_each: bool,
}

impl Held {
    /// The text of `range`, as `by`'s.
    fn text(tab: &str, range: CellRange, by: Option<Person>) -> Self {
        Self {
            tab: tab.to_string(),
            range,
            text: true,
            by,
            pasted: None,
            only: None,
            lines_only: false,
            pin: false,
            one_each: false,
        }
    }

    /// A non-text thing of `range`, as `by`'s.
    fn pin(tab: &str, range: CellRange, by: Option<Person>, only: Option<LineAxis>) -> Self {
        Self {
            tab: tab.to_string(),
            range,
            text: true,
            by,
            pasted: None,
            only,
            lines_only: false,
            pin: true,
            one_each: false,
        }
    }
}

/// What a delete of `back` leaves of the held cells: those on lines of the other axis, which a
/// delete of those lines must still go around.
fn orphaned(held: &[Held], back: &Step) -> Vec<Held> {
    let Step::Delete {
        tab,
        axis,
        at,
        count,
    } = back
    else {
        return Vec::new();
    };
    let whole = CellRange {
        r0: 0,
        c0: 0,
        r1: MAX_ROWS - 1,
        c1: MAX_COLS - 1,
    };
    let band = spanning(whole, *axis, *at, at + count - 1);
    let other = match axis {
        LineAxis::Rows => LineAxis::Cols,
        LineAxis::Cols => LineAxis::Rows,
    };
    held.iter()
        .filter(|h| h.text && !h.pin && h.only.is_none() && h.tab == *tab)
        .filter_map(|h| {
            Some(Held {
                range: overlap(&h.range, &band)?,
                only: Some(other),
                ..h.clone()
            })
        })
        .collect()
}

/// Where `held` is after `step`.
fn follow(held: Vec<Held>, step: &Step) -> Vec<Held> {
    if !matches!(
        step,
        Step::Insert { .. } | Step::Delete { .. } | Step::Move { .. }
    ) {
        return held;
    }
    held.into_iter()
        .flat_map(|h| {
            if let Some(only) = h.only {
                let on = matches!(step, Step::Insert { axis, .. } | Step::Delete { axis, .. } if *axis == only);
                if !on {
                    return vec![h];
                }
            }
            let ranges = match step {
                Step::Insert {
                    tab,
                    axis,
                    at,
                    count,
                } if *tab == h.tab => inserted(h.range, *axis, *at, *count),
                Step::Delete {
                    tab,
                    axis,
                    at,
                    count,
                } if *tab == h.tab => deleted(h.range, *axis, *at, *count).into_iter().collect(),
                Step::Move { from, src, to, dst } => return moved(h, from, src, to, *dst),
                _ => vec![h.range],
            };
            ranges
                .into_iter()
                .map(|range| Held { range, ..h.clone() })
                .collect()
        })
        .collect()
}

/// `held` after a block of `from` was cut and pasted at `dst` of `to`.
fn moved(h: Held, from: &str, src: &CellRange, to: &str, dst: CellAddr) -> Vec<Held> {
    let landing = CellRange {
        r0: dst.r,
        c0: dst.c,
        r1: dst.r + (src.r1 - src.r0),
        c1: dst.c + (src.c1 - src.c0),
    };
    let mut out = Vec::new();
    let mut stays = vec![h.range];
    if h.tab == from {
        if let Some(i) = overlap(&h.range, src) {
            stays = without(h.range, src);
            out.push(Held {
                tab: to.to_string(),
                range: CellRange {
                    r0: dst.r + (i.r0 - src.r0),
                    c0: dst.c + (i.c0 - src.c0),
                    r1: dst.r + (i.r1 - src.r0),
                    c1: dst.c + (i.c1 - src.c0),
                },
                ..h.clone()
            });
        }
    }
    if h.tab == to {
        stays = stays
            .into_iter()
            .flat_map(|r| without(r, &landing))
            .collect();
    }
    out.extend(stays.into_iter().map(|range| Held { range, ..h.clone() }));
    out
}

/// The part of a cut's landing that was not part of the cut block: what stood there is gone.
fn pasted_over(from: &str, src: &CellRange, to: &str, dst: CellAddr) -> Vec<CellRange> {
    let landing = CellRange {
        r0: dst.r,
        c0: dst.c,
        r1: dst.r + (src.r1 - src.r0),
        c1: dst.c + (src.c1 - src.c0),
    };
    if from == to {
        without(landing, src)
    } else {
        vec![landing]
    }
}

/// What others changed and the writer has not changed since, in the places the sheet had at the
/// base of the log. A cut moves what a later write is aimed at and leaves a later delete of lines
/// where it was, so the two are kept apart.
#[derive(Debug, Clone)]
struct Protected {
    /// For ops that write cells.
    cells: Vec<Held>,
    /// For ops that delete lines.
    lines: Vec<Held>,
}

/// `None` when that is more than [`MOST_LOOKS`] of work.
fn protected(log: &[Entry], who: Undoer, pins: Vec<Held>) -> Option<Protected> {
    let mut held = Blocks::default();
    let mut looks = 0usize;
    let mut cuts = 0usize;
    for entry in log {
        for step in &entry.steps {
            if let Step::Kept { tab, ranges, by } = step {
                for r in ranges {
                    held.push(Held::text(tab, *r, by.clone()));
                }
                continue;
            }
            let Step::Cells {
                tab, ranges, what, ..
            } = step
            else {
                held.follow(step, &mut looks);
                if let Step::Move { from, src, to, dst } = step {
                    if !who.wrote(entry) {
                        for range in pasted_over(from, src, to, *dst) {
                            for text in [true, false] {
                                held.push(Held {
                                    tab: to.clone(),
                                    range,
                                    text,
                                    by: entry.author.clone(),
                                    pasted: Some(cuts),
                                    only: None,
                                    lines_only: false,
                                    pin: false,
                                    one_each: false,
                                });
                            }
                        }
                        held.push(Held {
                            tab: to.clone(),
                            range: CellRange {
                                r0: dst.r,
                                c0: dst.c,
                                r1: dst.r + (src.r1 - src.r0),
                                c1: dst.c + (src.c1 - src.c0),
                            },
                            text: true,
                            by: entry.author.clone(),
                            pasted: None,
                            only: None,
                            lines_only: true,
                            pin: false,
                            one_each: false,
                        });
                    }
                    cuts += 1;
                }
                continue;
            };
            // A formula that only followed someone's lines is still its writer's.
            if *what == Some(CellChange::Rewrite) {
                continue;
            }
            for text in [true, false] {
                let other = if text {
                    CellChange::Style
                } else {
                    CellChange::Text
                };
                if *what == Some(other) {
                    continue;
                }
                for cut in ranges {
                    held.cut(cut, |h| h.tab == *tab && h.text == text, &mut looks);
                    if looks > MOST_LOOKS {
                        return None;
                    }
                    if !who.wrote(entry) {
                        held.push(Held {
                            tab: tab.clone(),
                            range: *cut,
                            text,
                            by: entry.author.clone(),
                            pasted: None,
                            only: None,
                            lines_only: false,
                            pin: false,
                            one_each: false,
                        });
                    }
                }
            }
        }
    }
    let held = held.into_vec();
    let written = held
        .iter()
        .filter(|h| !h.lines_only && !h.pin)
        .cloned()
        .collect();
    let mut lines = to_base(log, held, None, &mut looks)?;
    lines.extend(pins);
    Some(Protected {
        cells: to_base(log, written, Some(cuts), &mut looks)?,
        lines,
    })
}

/// Takes `held` from the places at the head back through the log. With `cuts`, the number of cuts
/// in the log, it goes where a write aimed at the base would land on it; without, where a delete
/// of lines would, which no cut moves.
fn to_base(
    log: &[Entry],
    mut held: Vec<Held>,
    mut cuts: Option<usize>,
    looks: &mut usize,
) -> Option<Vec<Held>> {
    for step in log.iter().rev().flat_map(|e| e.steps.iter().rev()) {
        if matches!(
            step,
            Step::Insert { .. } | Step::Delete { .. } | Step::Move { .. }
        ) {
            *looks += held.len();
        }
        if *looks > MOST_LOOKS {
            return None;
        }
        match step {
            Step::Insert {
                tab,
                axis,
                at,
                count,
            } => {
                let back = Step::Delete {
                    tab: tab.clone(),
                    axis: *axis,
                    at: *at,
                    count: *count,
                };
                let kept = match cuts {
                    Some(_) => Vec::new(),
                    None => orphaned(&held, &back),
                };
                held = follow(held, &back);
                held.extend(kept);
            }
            Step::Delete {
                tab,
                axis,
                at,
                count,
            } => {
                let back = Step::Insert {
                    tab: tab.clone(),
                    axis: *axis,
                    at: *at,
                    count: *count,
                };
                held = follow(held, &back);
            }
            Step::Move { from, src, to, dst } => {
                let Some(cut) = cuts.as_mut() else {
                    continue;
                };
                *cut -= 1;
                // A write aimed at the landing, outside the block, stays there. So what is held
                // there is held for it too, beside the place it came from.
                let landed = pasted_over(from, src, to, *dst);
                let mut stay = Vec::new();
                let mut back = Vec::new();
                for h in held {
                    if h.pasted == Some(*cut) {
                        stay.push(h);
                        continue;
                    }
                    if h.tab == *to {
                        stay.extend(landed.iter().filter_map(|l| {
                            Some(Held {
                                range: overlap(&h.range, l)?,
                                ..h.clone()
                            })
                        }));
                    }
                    back.push(h);
                }
                let undone = Step::Move {
                    from: to.clone(),
                    src: CellRange {
                        r0: dst.r,
                        c0: dst.c,
                        r1: dst.r + (src.r1 - src.r0),
                        c1: dst.c + (src.c1 - src.c0),
                    },
                    to: from.clone(),
                    dst: CellAddr {
                        r: src.r0,
                        c: src.c0,
                    },
                };
                held = follow(back, &undone);
                held.extend(stay);
            }
            _ => {}
        }
    }
    Some(held)
}

// ── the ops without what is someone else's ──────────────────────────────────

struct Kept {
    /// Each with the index of the sent op it came from.
    ops: Vec<(CellOp, usize)>,
    dropped: Vec<Dropped>,
}

/// The parts of `range` that no held block of the asked kinds covers, and how many cells and
/// whose.
fn free(
    held: &[Held],
    tab: &str,
    range: CellRange,
    text: bool,
    style: bool,
) -> (Vec<CellRange>, u64, Option<Person>) {
    let mut out = vec![range];
    let mut by = None;
    for h in held {
        if h.pin || h.tab != tab || !(h.text && text || !h.text && style) {
            continue;
        }
        if out.iter().any(|r| overlap(r, &h.range).is_some()) {
            by = h.by.clone();
            out = out.into_iter().flat_map(|r| without(r, &h.range)).collect();
        }
    }
    let lost = cells_of(&range) - out.iter().map(cells_of).sum::<u64>();
    (out, lost, by)
}

fn lost(dropped: &mut Vec<Dropped>, index: usize, cells: u64, by: Option<Person>) {
    if cells == 0 {
        return;
    }
    dropped.push(Dropped {
        index: index as u32,
        cells: u32::try_from(cells).unwrap_or(u32::MAX),
        reason: DropReason::ChangedByOther,
        by,
    });
}

/// Leaves out of `ops` what would write over `held`. The ops apply one after the other, so what is
/// held moves with their own lines.
fn keep_others(ops: Vec<CellOp>, default_tab: &str, held: Protected) -> Result<Kept, Rejected> {
    let Protected {
        cells: mut held,
        mut lines,
    } = held;
    let mut kept = Kept {
        ops: Vec::new(),
        dropped: Vec::new(),
    };
    for (index, op) in ops.into_iter().enumerate() {
        let on = |tab: &Option<String>| tab.clone().unwrap_or_else(|| default_tab.to_string());
        match op {
            CellOp::Set { ref tab, r, c, .. } => {
                let (left, n, by) = free(&held, &on(tab), one(r, c), true, false);
                lost(&mut kept.dropped, index, n, by);
                if !left.is_empty() {
                    kept.ops.push((op, index));
                }
            }
            CellOp::SetRange {
                tab,
                r,
                c,
                inputs,
                from_data_tab,
            } => {
                let (mut n, mut by) = (0, None);
                let at = on(&tab);
                // Only what is held where the block lands is looked at for each of its cells.
                let block = CellRange {
                    r0: r,
                    c0: c,
                    r1: r.saturating_add(inputs.len().saturating_sub(1) as u32),
                    c1: c.saturating_add(
                        inputs.iter().map(Vec::len).max().unwrap_or(1).max(1) as u32 - 1,
                    ),
                };
                let near: Vec<Held> = held
                    .iter()
                    .filter(|h| h.text && h.tab == at && overlap(&h.range, &block).is_some())
                    .cloned()
                    .collect();
                let mut runs = Vec::new();
                for (dr, row) in inputs.iter().enumerate() {
                    let line = r.saturating_add(dr as u32);
                    let mut run: Vec<String> = Vec::new();
                    let mut start = c;
                    for (dc, input) in row.iter().enumerate() {
                        let col = c.saturating_add(dc as u32);
                        let (left, one_lost, who) = free(&near, &at, one(line, col), true, false);
                        if left.is_empty() {
                            (n, by) = (n + one_lost, who);
                            if !run.is_empty() {
                                runs.push((line, start, std::mem::take(&mut run)));
                            }
                        } else {
                            if run.is_empty() {
                                start = col;
                            }
                            run.push(input.clone());
                        }
                    }
                    if !run.is_empty() {
                        runs.push((line, start, run));
                    }
                }
                lost(&mut kept.dropped, index, n, by);
                let set = |r, c, inputs| CellOp::SetRange {
                    tab: tab.clone(),
                    r,
                    c,
                    inputs,
                    from_data_tab: from_data_tab.clone(),
                };
                if n == 0 {
                    kept.ops.push((set(r, c, inputs), index));
                } else {
                    kept.ops.extend(
                        runs.into_iter()
                            .map(|(r, c, run)| (set(r, c, vec![run]), index)),
                    );
                }
            }
            CellOp::SetAll { tab, range, input } => {
                let (left, n, by) = free(&held, &on(&tab), range, true, false);
                lost(&mut kept.dropped, index, n, by);
                kept.ops.extend(left.into_iter().map(|range| {
                    let op = CellOp::SetAll {
                        tab: tab.clone(),
                        range,
                        input: input.clone(),
                    };
                    (op, index)
                }));
            }
            CellOp::Format { tab, range, style } => {
                let (left, n, by) = free(&held, &on(&tab), range, false, true);
                lost(&mut kept.dropped, index, n, by);
                kept.ops.extend(left.into_iter().map(|range| {
                    let op = CellOp::Format {
                        tab: tab.clone(),
                        range,
                        style: style.clone(),
                    };
                    (op, index)
                }));
            }
            CellOp::Borders { ref tab, range, .. } => {
                let (_, n, by) = free(&held, &on(tab), range, false, true);
                lost(&mut kept.dropped, index, n, by);
                // Part of a preset is another picture: all of it or nothing.
                if n == 0 {
                    kept.ops.push((op, index));
                }
            }
            CellOp::Clear { tab, range, what } => {
                let at = on(&tab);
                let (text, style) = match what {
                    ClearWhat::Contents => (true, false),
                    ClearWhat::Formats => (false, true),
                    ClearWhat::All => (true, true),
                };
                let (both, n, by) = free(&held, &at, range, text, style);
                lost(&mut kept.dropped, index, n, by);
                let clear = |range, what| {
                    let tab = tab.clone();
                    (CellOp::Clear { tab, range, what }, index)
                };
                kept.ops.extend(both.iter().map(|r| clear(*r, what)));
                if what == ClearWhat::All {
                    // Where only one of the two is someone else's, the other is still cleared.
                    for (one_kind, text) in
                        [(ClearWhat::Contents, true), (ClearWhat::Formats, false)]
                    {
                        let (mut left, ..) = free(&held, &at, range, text, !text);
                        for done in &both {
                            left = left.into_iter().flat_map(|r| without(r, done)).collect();
                        }
                        kept.ops
                            .extend(left.into_iter().map(|r| clear(r, one_kind)));
                    }
                }
            }
            CellOp::Move {
                ref tab,
                ref src,
                dst,
            } => {
                let landing = CellRange {
                    r0: dst.r,
                    c0: dst.c,
                    r1: dst.r.saturating_add(src.range.r1 - src.range.r0),
                    c1: dst.c.saturating_add(src.range.c1 - src.range.c0),
                };
                refuse_over(&held, &on(tab), landing, true, true, index)?;
                kept.ops.push((op, index));
            }
            CellOp::Copy {
                ref tab, dst, mode, ..
            } => {
                let (text, style) = match mode {
                    CopyMode::All => (true, true),
                    CopyMode::Formats => (false, true),
                    CopyMode::Formulas | CopyMode::Values => (true, false),
                };
                refuse_over(&held, &on(tab), dst, text, style, index)?;
                kept.ops.push((op, index));
            }
            CellOp::Fill { ref tab, dst, .. } => {
                refuse_over(&held, &on(tab), dst, true, true, index)?;
                kept.ops.push((op, index));
            }
            CellOp::DeleteRows { ref tab, at, count }
            | CellOp::DeleteCols { ref tab, at, count } => {
                let axis = if matches!(op, CellOp::DeleteRows { .. }) {
                    LineAxis::Rows
                } else {
                    LineAxis::Cols
                };
                let at_tab = || on(tab);
                let (theirs, n, by) = spare(&lines, &at_tab(), axis, at, count);
                lost(&mut kept.dropped, index, n, by);
                for (at, count) in theirs {
                    let tab = tab.clone();
                    let op = match axis {
                        LineAxis::Rows => CellOp::DeleteRows { tab, at, count },
                        LineAxis::Cols => CellOp::DeleteCols { tab, at, count },
                    };
                    kept.ops.push((op, index));
                    let step = Step::Delete {
                        tab: at_tab(),
                        axis,
                        at,
                        count,
                    };
                    held = follow(held, &step);
                    lines = follow(lines, &step);
                }
            }
            CellOp::InsertRows { ref tab, at, count }
            | CellOp::InsertCols { ref tab, at, count } => {
                let axis = if matches!(op, CellOp::InsertRows { .. }) {
                    LineAxis::Rows
                } else {
                    LineAxis::Cols
                };
                let step = Step::Insert {
                    tab: on(tab),
                    axis,
                    at,
                    count,
                };
                held = follow(held, &step);
                lines = follow(lines, &step);
                kept.ops.push((op, index));
            }
            other => kept.ops.push((other, index)),
        }
    }
    Ok(kept)
}

fn refuse_over(
    held: &[Held],
    tab: &str,
    landing: CellRange,
    text: bool,
    style: bool,
    index: usize,
) -> Result<(), Rejected> {
    let (_, n, by) = free(held, tab, landing, text, style);
    if n == 0 {
        return Ok(());
    }
    Err(Rejected::OpRejected(OpRejected {
        index: index as u32,
        reason: RejectReason::Changed,
        by,
    }))
}

/// The runs of `at .. at + count` that hold no one else's text, the higher first so that the
/// lower keep their places; and how many cells of theirs stay, and whose.
fn spare(
    held: &[Held],
    at_tab: &str,
    axis: LineAxis,
    at: u32,
    count: u32,
) -> (Vec<(u32, u32)>, u64, Option<Person>) {
    let whole = CellRange {
        r0: 0,
        c0: 0,
        r1: MAX_ROWS - 1,
        c1: MAX_COLS - 1,
    };
    let end = at.saturating_add(count);
    let mut theirs: Vec<(u32, u32)> = Vec::new();
    let (mut cells, mut by) = (0, None);
    let theirs_here = |h: &&Held| h.tab == at_tab && h.only.is_none_or(|a| a == axis);
    for h in held.iter().filter(theirs_here) {
        let band = spanning(whole, axis, at, end.saturating_sub(1));
        let Some(i) = overlap(&h.range, &band) else {
            continue;
        };
        theirs.push(span(&i, axis));
        cells += if h.one_each {
            u64::from(span(&i, axis).1 - span(&i, axis).0 + 1)
        } else {
            cells_of(&i)
        };
        by = h.by.clone();
    }
    theirs.sort_unstable();
    let mut runs = Vec::new();
    let mut from = at;
    for (l0, l1) in theirs {
        if l0 > from {
            runs.push((from, l0 - from));
        }
        from = from.max(l1 + 1);
    }
    if end > from {
        runs.push((from, end - from));
    }
    runs.reverse();
    (runs, cells, by)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_too_much_to_walk_is_too_old_and_not_walked_for_ever() {
        let other = Person {
            id: Uuid::new_v4(),
            name: "Lan".into(),
        };
        let cells = |seq: i64| {
            // Blocks of two cells are looked at one by one.
            let ranges = (0..200)
                .map(|i| CellRange {
                    r0: seq as u32,
                    c0: 2 * i,
                    r1: seq as u32,
                    c1: 2 * i + 1,
                })
                .collect();
            let step = Step::Cells {
                tab: "s1".into(),
                ranges,
                what: None,
                cleared: false,
            };
            Entry::new(seq, Some(other.clone()), vec![step])
        };
        let who = Undoer {
            author: Uuid::new_v4(),
            client: Uuid::new_v4(),
        };
        let log: Vec<Entry> = (1..=2_000).map(cells).collect();
        let names = Names::default();
        let got = rebase(Vec::new(), "s1", log, &[], &names, who);
        assert_eq!(got, Err(Rejected::VersionTooOld { current_rev: 2_000 }));
    }

    /// Undo keeps working, and is quick in the lane, however many cells others have typed.
    #[test]
    fn one_undo_past_five_thousand_scattered_writes_is_quick() {
        let other = Person {
            id: Uuid::new_v4(),
            name: "Lan".into(),
        };
        let write = |seq: i64| {
            let step = Step::Cells {
                tab: "s1".into(),
                ranges: vec![one((seq * 7 % 5_003) as u32, (seq % 26) as u32)],
                what: None,
                cleared: false,
            };
            Entry::new(seq, Some(other.clone()), vec![step])
        };
        let who = Undoer {
            author: Uuid::new_v4(),
            client: Uuid::new_v4(),
        };
        let log: Vec<Entry> = (1..=5_000).map(write).collect();
        let op = CellOp::Set {
            tab: None,
            r: 9_000,
            c: 0,
            input: "x".into(),
        };
        let names = Names::default();
        let started = std::time::Instant::now();
        let got = rebase(vec![op], "s1", log, &[], &names, who).map(|u| u.ops.len());
        let took = started.elapsed();
        println!("one undo past 5,000 cell writes: {took:?}");
        assert_eq!(got, Ok(1));
        // 50 ms is the promise of a release build.
        let most = if cfg!(debug_assertions) { 500 } else { 50 };
        assert!(took.as_millis() < most, "{took:?}");
    }
}
