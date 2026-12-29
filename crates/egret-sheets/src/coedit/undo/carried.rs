//! A cut is taken back cell by cell. "Empty the place it went to" and "put it back where it was"
//! are one: where the second cannot be done and the text is not the writer's own, the first is
//! left out too, so the text is never gone from the sheet.

use std::collections::{BTreeMap, BTreeSet};

use crate::coedit::steps::{CellChange, Step};
use crate::coedit::transform::{self, Entry, Names};
use crate::collab::dto::Person;
use crate::dto::{CellOp, CellRange};

use super::{follow, keep_others, one, without, Held, Protected, Undoer, MOST_LOOKS};

type Cell = (String, u32, u32);

/// One cell of a cut, as the write being taken back left it.
pub(super) struct Pair {
    /// Where the text is, in the places after that write.
    holds: Cell,
    /// Where the undo writes it back, in the places of the undo's ops.
    back: Option<Cell>,
    /// The text was typed by the writer of the undo, so it is theirs to take away.
    own: bool,
    /// The log shows that there is a text.
    filled: bool,
    by: Option<Person>,
}

/// Who typed the text of each cell, as far as the log says.
#[derive(Default)]
struct Typed(Vec<Held>);

impl Typed {
    fn read(&mut self, entry: &Entry, step: &Step, looks: &mut usize) -> Option<()> {
        *looks += self.0.len() + 1;
        if *looks > MOST_LOOKS {
            return None;
        }
        let Step::Cells {
            tab,
            ranges,
            what,
            cleared,
        } = step
        else {
            self.0 = follow(std::mem::take(&mut self.0), step);
            return Some(());
        };
        if matches!(what, Some(CellChange::Style | CellChange::Rewrite)) {
            return Some(());
        }
        for range in ranges {
            *looks += self.0.len();
            self.0 = std::mem::take(&mut self.0)
                .into_iter()
                .flat_map(|h| {
                    if h.tab != *tab {
                        return vec![h];
                    }
                    without(h.range, range)
                        .into_iter()
                        .map(|range| Held { range, ..h.clone() })
                        .collect()
                })
                .collect();
            // What an undo wrote was typed by someone else, maybe: it stays unknown.
            if !cleared && entry.undoes.is_empty() {
                self.0.push(Held::text(tab, *range, entry.author.clone()));
            }
        }
        Some(())
    }

    fn at(&self, tab: &str, r: u32, c: u32) -> Option<&Held> {
        self.0.iter().find(|h| {
            h.tab == tab
                && (h.range.r0..=h.range.r1).contains(&r)
                && (h.range.c0..=h.range.c1).contains(&c)
        })
    }
}

/// Where the cell is after `steps`; `None` when it went.
fn after<'a>(cell: Cell, steps: impl Iterator<Item = &'a Step>) -> Option<Cell> {
    let mut held = vec![Held::text(&cell.0, one(cell.1, cell.2), None)];
    for step in steps {
        held = follow(held, step);
    }
    held.pop().map(|h| (h.tab, h.range.r0, h.range.c0))
}

fn is_cut(entry: &Entry) -> bool {
    entry.steps.iter().any(|s| matches!(s, Step::Move { .. }))
}

/// Whether [`pairs`] may find anything, so that the log before the undone write is worth reading.
pub(super) fn may_carry(undone: &Entry) -> bool {
    is_cut(undone) || !undone.undoes.is_empty()
}

/// The cells of the cut that `undone` made, or made again, or took back. `earlier` is the log
/// before it. `None` when that is more than [`MOST_LOOKS`] of work.
pub(super) fn pairs(undone: &Entry, earlier: &[Entry], who: Undoer) -> Option<Vec<Pair>> {
    // Back along "this took that back" to the cut itself.
    let (mut origin, mut at, mut depth) = (undone, earlier.len(), 0usize);
    while !is_cut(origin) {
        let Some(&of) = origin.undoes.first() else {
            return Some(Vec::new());
        };
        let Some(i) = earlier[..at].iter().position(|e| e.seq == of) else {
            return Some(Vec::new());
        };
        (origin, at, depth) = (&earlier[i], i, depth + 1);
    }
    let since: Vec<&Step> = earlier
        .iter()
        .skip(at + 1)
        .chain((depth > 0).then_some(undone))
        .flat_map(|e| &e.steps)
        .collect();

    let mut looks = 0usize;
    let mut typed = Typed::default();
    for entry in &earlier[..at] {
        for step in &entry.steps {
            typed.read(entry, step, &mut looks)?;
        }
    }
    let mut out = Vec::new();
    for (k, step) in origin.steps.iter().enumerate() {
        let Step::Move { from, src, to, dst } = step else {
            typed.read(origin, step, &mut looks)?;
            continue;
        };
        for r in src.r0..=src.r1 {
            for c in src.c0..=src.c1 {
                looks += typed.0.len() + since.len() + 1;
                if looks > MOST_LOOKS {
                    return None;
                }
                let was = typed.at(from, r, c);
                let own = was.is_some_and(|h| h.by.as_ref().is_some_and(|b| b.id == who.author));
                let filled = was.is_some();
                let by = was.and_then(|h| h.by.clone());
                let landed = (to.clone(), dst.r + (r - src.r0), dst.c + (c - src.c0));
                let landed = after(
                    landed,
                    origin.steps[k + 1..].iter().chain(since.iter().copied()),
                );
                let left = (from.clone(), r, c);
                let left = if depth == 0 {
                    Some(left)
                } else {
                    after(left, since.iter().copied())
                };
                // A redo cuts again and an undo of it puts back: the ends change places.
                let (holds, back) = if depth % 2 == 0 {
                    (landed, left)
                } else {
                    (left, landed)
                };
                if let Some(holds) = holds {
                    out.push(Pair {
                        holds,
                        back,
                        own,
                        filled,
                        by,
                    });
                }
            }
        }
        typed.read(origin, step, &mut looks)?;
    }
    Some(out)
}

/// The inputs `ops` write, each with its cell in the places of the op itself.
fn inputs(ops: &mut [CellOp], default_tab: &str, mut visit: impl FnMut(Cell, &mut String)) {
    for op in ops {
        match op {
            CellOp::Set {
                tab, r, c, input, ..
            } => {
                let tab = tab.clone().unwrap_or_else(|| default_tab.to_string());
                visit((tab, *r, *c), input);
            }
            CellOp::SetRange {
                tab, r, c, inputs, ..
            } => {
                let tab = tab.clone().unwrap_or_else(|| default_tab.to_string());
                for (dr, row) in inputs.iter_mut().enumerate() {
                    for (dc, input) in row.iter_mut().enumerate() {
                        let at = (r.saturating_add(dr as u32), c.saturating_add(dc as u32));
                        visit((tab.clone(), at.0, at.1), input);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The cells an undo must not write over, since what is there could not be put back where it was.
/// `parts` are the cells earlier requests of this undo wrote.
#[allow(clippy::too_many_arguments)]
pub(super) fn holds(
    pairs: &[Pair],
    ops: &[CellOp],
    default_tab: &str,
    held: &Protected,
    parts: &[(String, CellRange)],
    log: &[Entry],
    names: &Names,
) -> Vec<Held> {
    let by_back: BTreeMap<&Cell, usize> = pairs
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.back.as_ref()?, i)))
        .collect();
    // Each text the ops put back is marked, to see which of them arrive.
    let mut marked = ops.to_vec();
    let mut sent = BTreeSet::new();
    inputs(&mut marked, default_tab, |cell, input| {
        if let Some(&i) = by_back.get(&cell) {
            if !input.is_empty() {
                *input = format!("\u{1}{i}");
                sent.insert(i);
            }
        }
    });
    let wanted: Vec<usize> = (0..pairs.len())
        .filter(|&i| !pairs[i].own && (pairs[i].filled || sent.contains(&i)))
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    // When the ops are refused here, they are refused for real too.
    let Ok(kept) = keep_others(marked, default_tab, held.clone()) else {
        return Vec::new();
    };
    let ops: Vec<CellOp> = kept.ops.into_iter().map(|(op, _)| op).collect();
    let Ok(mut done) = transform::rebase_in(ops, default_tab, log, names) else {
        return Vec::new();
    };
    let mut arrived: BTreeSet<usize> = BTreeSet::new();
    inputs(&mut done.ops, default_tab, |_, input| {
        if let Some(i) = input.strip_prefix('\u{1}').and_then(|i| i.parse().ok()) {
            arrived.insert(i);
        }
    });
    let by_parts = |cell: &Cell| {
        parts.iter().any(|(tab, r)| {
            *tab == cell.0 && (r.r0..=r.r1).contains(&cell.1) && (r.c0..=r.c1).contains(&cell.2)
        })
    };

    // A text that stays keeps the one that was under it from coming back, and so on.
    let mut lost: Vec<usize> = wanted
        .iter()
        .copied()
        .filter(|&i| !arrived.contains(&i) && !pairs[i].back.as_ref().is_some_and(by_parts))
        .collect();
    let wanted: BTreeSet<usize> = wanted.into_iter().collect();
    let mut seen: BTreeSet<usize> = lost.iter().copied().collect();
    let mut out = Vec::new();
    while let Some(i) = lost.pop() {
        let pair = &pairs[i];
        let (tab, r, c) = &pair.holds;
        out.push(Held::text(tab, one(*r, *c), pair.by.clone()));
        if let Some(&next) = by_back.get(&pair.holds) {
            if wanted.contains(&next) && seen.insert(next) {
                lost.push(next);
            }
        }
    }
    out
}
