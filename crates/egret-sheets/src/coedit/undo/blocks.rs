//! The blocks an undo holds, found by cell: cutting one cell out does not look at all the others.

use std::collections::BTreeMap;

use crate::coedit::steps::Step;
use crate::dto::CellRange;

use super::{follow, overlap, without, Held};

/// Blocks in the order they were held. Those of one cell are kept by place, and only while no step
/// moves places: after one they are a plain list again until the next cut.
#[derive(Default)]
pub(super) struct Blocks {
    cells: BTreeMap<(u32, u32), Vec<(u64, Held)>>,
    wide: Vec<(u64, Held)>,
    plain: Vec<Held>,
    next: u64,
}

impl Blocks {
    pub(super) fn push(&mut self, held: Held) {
        if !self.plain.is_empty() {
            self.plain.push(held);
            return;
        }
        self.next += 1;
        self.put(self.next, held);
    }

    fn put(&mut self, order: u64, held: Held) {
        let r = &held.range;
        if r.r0 == r.r1 && r.c0 == r.c1 {
            self.cells
                .entry((r.r0, r.c0))
                .or_default()
                .push((order, held));
        } else {
            self.wide.push((order, held));
        }
    }

    fn index(&mut self, looks: &mut usize) {
        *looks += self.plain.len();
        for held in std::mem::take(&mut self.plain) {
            self.next += 1;
            self.put(self.next, held);
        }
    }

    fn list(&mut self) {
        if self.cells.is_empty() && self.wide.is_empty() {
            return;
        }
        let mut all: Vec<(u64, Held)> = std::mem::take(&mut self.wide);
        all.extend(std::mem::take(&mut self.cells).into_values().flatten());
        all.sort_by_key(|(order, _)| *order);
        self.plain = all.into_iter().map(|(_, held)| held).collect();
    }

    /// Takes `cut` out of every block `of` picks. Counts the blocks looked at in `looks`.
    pub(super) fn cut(&mut self, cut: &CellRange, of: impl Fn(&Held) -> bool, looks: &mut usize) {
        self.index(looks);
        let hit = |held: &Held| of(held) && overlap(&held.range, cut).is_some();
        *looks += self.wide.len() + 1;
        let mut taken: Vec<(u64, Held)> = Vec::new();
        self.wide.retain(|(order, held)| {
            let hit = hit(held);
            if hit {
                taken.push((*order, held.clone()));
            }
            !hit
        });
        let mut emptied = Vec::new();
        for (at, list) in self.cells.range_mut((cut.r0, cut.c0)..=(cut.r1, cut.c1)) {
            *looks += list.len();
            list.retain(|(_, held)| !hit(held));
            if list.is_empty() {
                emptied.push(*at);
            }
        }
        for at in emptied {
            self.cells.remove(&at);
        }
        for (order, held) in taken {
            for range in without(held.range, cut) {
                self.put(
                    order,
                    Held {
                        range,
                        ..held.clone()
                    },
                );
            }
        }
    }

    /// Moves what is held with `step`, when it is one that moves places.
    pub(super) fn follow(&mut self, step: &Step, looks: &mut usize) {
        if !matches!(
            step,
            Step::Insert { .. } | Step::Delete { .. } | Step::Move { .. }
        ) {
            return;
        }
        self.list();
        *looks += self.plain.len();
        self.plain = follow(std::mem::take(&mut self.plain), step);
    }

    /// A block over the cell `(r, c)` that `of` picks.
    pub(super) fn find(&mut self, r: u32, c: u32, of: impl Fn(&Held) -> bool) -> Option<&Held> {
        let mut looks = 0;
        self.index(&mut looks);
        let over = |h: &Held| {
            (h.range.r0..=h.range.r1).contains(&r)
                && (h.range.c0..=h.range.c1).contains(&c)
                && of(h)
        };
        let one = self.cells.get(&(r, c)).into_iter().flatten();
        one.chain(&self.wide).map(|(_, h)| h).find(|h| over(h))
    }

    pub(super) fn into_vec(mut self) -> Vec<Held> {
        self.list();
        self.plain
    }
}
