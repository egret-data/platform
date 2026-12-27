//! Cells whose value is not known (G4): the output of a pivot that is pending, blocked or failed.
//!
//! They show nothing, and to IronCalc they are empty, so `=B2*10` would give 0 and `COUNT` a
//! number: an answer made of nothing. So a formula that reads one, or reads a formula that does,
//! is held at `#N/A` in the IronCalc model (the grid keeps what was typed) and gets its text back
//! when the cell is known. The whole formula is held, not the cell filled with an error, because
//! `COUNT`, `AGGREGATE` or `IFERROR` would skip that error and give a number after all.
//!
//! Which formulas those are is worked out from the references alone, before anything runs.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::dto::CellRange;
use crate::sheet::model::{same_name, SheetModel};
use crate::sheet::overlay::SheetOverlays;
use crate::sheet::shift;

/// The sentence of a held formula.
pub const NO_VALUES_YET: &str = "This formula reads a pivot table that has no values yet";

/// What a held formula is in the IronCalc model.
const HELD: &str = "=#N/A";

type Key = (u32, u32, u32);

/// Cells of one sheet a pivot without a result may fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    /// From the pivot's anchor.
    pub range: CellRange,
    pub reach: Reach,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// Every cell of the range that nothing fills.
    All,
    /// Only the cells an output that starts at the anchor can fill without meeting a filled cell
    /// or one of these ranges: an output that meets one is not shown at all.
    UntilFilled(Vec<CellRange>),
}

#[derive(Debug, Default)]
pub(super) struct UnknownCells {
    areas: BTreeMap<u32, Vec<Unknown>>,
    /// Formulas that are [`HELD`] in the IronCalc model.
    held: BTreeSet<Key>,
    /// The cells each formula points at. Filled when it is first needed.
    reads: HashMap<Key, Vec<(u32, CellRange)>>,
}

impl UnknownCells {
    /// The cell gets a new input.
    pub(super) fn forget(&mut self, k: &Key) {
        self.held.remove(k);
        self.reads.remove(k);
    }

    /// The formulas held because of a pivot without a result.
    pub(super) fn held(&self) -> impl Iterator<Item = &Key> + '_ {
        self.held.iter()
    }

    pub(super) fn holds(&self, k: &Key) -> bool {
        self.held.contains(k)
    }
}

/// Rows with something in them, in order, by sheet and column.
pub(super) type Columns = BTreeMap<(u32, u32), Vec<u32>>;

fn overlap(a: &CellRange, b: &CellRange) -> Option<CellRange> {
    let both = CellRange {
        r0: a.r0.max(b.r0),
        c0: a.c0.max(b.c0),
        r1: a.r1.min(b.r1),
        c1: a.c1.min(b.c1),
    };
    (both.r0 <= both.r1 && both.c0 <= both.c1).then_some(both)
}

/// How many of `rows` (in order) are in `r0..=r1`.
fn count(rows: Option<&Vec<u32>>, r0: u32, r1: u32) -> u32 {
    let Some(rows) = rows else { return 0 };
    let before = |r: u32| rows.partition_point(|x| *x < r);
    (before(r1.saturating_add(1)) - before(r0)) as u32
}

/// Adds the cells the pivots of a sheet show to its filled ones.
fn add_placed(o: &SheetOverlays, sheet: u32, filled: &mut Columns) {
    for (rows, cols) in o.placed() {
        for c in cols {
            let list = filled.entry((sheet, c)).or_default();
            list.extend(rows.clone());
            list.sort_unstable();
            list.dedup();
        }
    }
}

impl Unknown {
    /// Whether a cell of `range` on the same sheet is not known; `filled` are the known cells.
    fn meets(&self, sheet: u32, range: &CellRange, filled: &Columns) -> bool {
        let Some(at) = overlap(&self.range, range) else {
            return false;
        };
        match &self.reach {
            Reach::All => (at.c0..=at.c1)
                .any(|c| count(filled.get(&(sheet, c)), at.r0, at.r1) <= at.r1 - at.r0),
            Reach::UntilFilled(objects) => {
                // The nearest cell to the anchor: if an output cannot get there, it gets to none.
                let way = CellRange {
                    r0: self.range.r0,
                    c0: self.range.c0,
                    r1: at.r0,
                    c1: at.c0,
                };
                objects.iter().all(|o| overlap(o, &way).is_none())
                    && filled
                        .range((sheet, way.c0)..=(sheet, way.c1))
                        .all(|(_, rows)| count(Some(rows), way.r0, way.r1) == 0)
            }
        }
    }
}

/// Where a walk over the formulas a formula reads has got to.
struct Walk {
    of: Key,
    read: usize,
    /// The next cell to look at in that read; `None`: its first one.
    at: Option<(u32, u32)>,
}

impl Walk {
    fn new(of: Key) -> Self {
        Self {
            of,
            read: 0,
            at: None,
        }
    }

    /// The formula the walk stands at.
    fn here(&mut self, reads: &[(u32, CellRange)], formulas: &Columns) -> Option<Key> {
        while let Some((sheet, range)) = reads.get(self.read) {
            let (mut c, mut r) = self.at.unwrap_or((range.c0, range.r0));
            while c <= range.c1 {
                let next = formulas.range((*sheet, c)..=(*sheet, range.c1)).next();
                let Some(((_, col), rows)) = next else { break };
                if *col > c {
                    (c, r) = (*col, range.r0);
                }
                let i = rows.partition_point(|x| *x < r);
                if let Some(row) = rows.get(i).filter(|x| **x <= range.r1) {
                    self.at = Some((c, *row));
                    return Some((*sheet, *row, c));
                }
                (c, r) = (c + 1, range.r0);
            }
            self.read += 1;
            self.at = None;
        }
        None
    }

    fn step(&mut self) {
        if let Some((_, r)) = &mut self.at {
            *r += 1;
        }
    }
}

impl SheetModel {
    /// Sets the unknown cells of each sheet in place of the ones it had, without evaluating:
    /// [`Self::settle`] or [`Self::sync`] must follow.
    pub fn put_unknown(&mut self, sheets: Vec<(String, Vec<Unknown>)>) -> Result<(), String> {
        for (tab, areas) in sheets {
            let Some(sheet) = self.tab(&tab).map(|t| t.sheet) else {
                return Err(format!("no sheet {tab} with a pivot"));
            };
            let old = self.unknown.areas.remove(&sheet).unwrap_or_default();
            self.stale |= old != areas;
            if !areas.is_empty() {
                self.unknown.areas.insert(sheet, areas);
            }
        }
        Ok(())
    }

    /// Whether `range` of `tab` has a cell that `area` leaves unknown.
    pub(crate) fn reads_unknown(&self, tab: &str, area: &Unknown, range: &CellRange) -> bool {
        let Some(t) = self.tab(tab) else { return false };
        let mut filled = Columns::new();
        for ((r, c), cell) in &t.grid.cells {
            if !cell.input.is_empty() {
                filled.entry((t.sheet, *c)).or_default().push(*r);
            }
        }
        if let Some(o) = self.overlays.get(&t.sheet) {
            add_placed(o, t.sheet, &mut filled);
        }
        area.meets(t.sheet, range, &filled)
    }

    /// Whether one of `ranges` (sheet, cells) has a cell a pivot without a result may fill.
    pub(super) fn meets_unknown(&self, ranges: &[(u32, CellRange)]) -> bool {
        ranges.iter().any(|(sheet, range)| {
            let areas = self.unknown.areas.get(sheet).into_iter().flatten();
            let tab = self.tabs.get(*sheet as usize).map(|t| t.key.as_str());
            areas
                .into_iter()
                .any(|a| tab.is_some_and(|t| self.reads_unknown(t, a, range)))
        })
    }

    /// Whether a formula in `range` of `tab` rests on a cell of `area`, which is on sheet `on`.
    pub(crate) fn rests_on(
        &mut self,
        tab: &str,
        range: &CellRange,
        on: &str,
        area: &Unknown,
    ) -> bool {
        let key = |m: &Self, t: &str| m.tab(t).map(|t| t.sheet);
        let (Some(tab), Some(on)) = (key(self, tab), key(self, on)) else {
            return false;
        };
        let resting = self.resting_on(
            |sheet| sheet == on,
            |sheet, read, filled| sheet == on && area.meets(sheet, read, filled),
        );
        resting.iter().any(|(s, r, c)| {
            *s == tab && (range.r0..=range.r1).contains(r) && (range.c0..=range.c1).contains(c)
        })
    }

    /// The other sheets the formulas of each sheet point at, by key, for a model with unknown
    /// cells; empty for any other.
    pub(crate) fn sheets_read(&self) -> BTreeMap<String, BTreeSet<String>> {
        let key = |s: u32| self.tabs.get(s as usize).map(|t| t.key.clone());
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for ((sheet, ..), reads) in &self.unknown.reads {
            for (to, _) in reads.iter().filter(|(to, _)| to != sheet) {
                if let (Some(from), Some(to)) = (key(*sheet), key(*to)) {
                    out.entry(from).or_default().insert(to);
                }
            }
        }
        out
    }

    /// Holds the formulas that read an unknown cell and lets go of those that no longer do.
    /// Runs before an evaluation.
    pub(super) fn hold_unknown(&mut self) -> Result<(), String> {
        let now = self.reading_unknown();
        let back: Vec<Key> = self.unknown.held.difference(&now).copied().collect();
        for k in back {
            let reads = self.unknown.reads.remove(&k);
            let grid = &self.tabs[k.0 as usize].grid;
            let cell = grid.cells.get(&(k.1, k.2)).cloned();
            // Written like a new input: its format, its note and its lifted parts come back.
            self.write_cell(k.0, k.1, k.2, cell.as_ref())?;
            self.unknown.reads.extend(reads.map(|r| (k, r)));
        }
        for k in now {
            if self.unknown.holds(&k) {
                continue;
            }
            let (row, col) = (k.1 as i32 + 1, k.2 as i32 + 1);
            let fed = self.model.get_cell_formula(k.0, row, col).ok().flatten();
            // A refused formula is an error already and says why. One set aside by the cost guard
            // or the quarantine is not refused: that is looked at again when it is let go.
            let aside = self.too_costly.contains_key(&k) || self.quarantined.contains_key(&k);
            if !aside && fed.is_none_or(|f| f.starts_with("=#")) {
                continue;
            }
            self.too_costly.remove(&k);
            self.quarantined.remove(&k);
            self.costs.remove(&k);
            // Nothing is asked of the engine for it either.
            self.unlift_cell(k);
            self.set_model_input(k, HELD);
            self.notes.insert(k, NO_VALUES_YET.into());
            self.unknown.held.insert(k);
        }
        Ok(())
    }

    /// Every formula whose value rests on an unknown cell.
    fn reading_unknown(&mut self) -> BTreeSet<Key> {
        if self.unknown.areas.is_empty() {
            return BTreeSet::new();
        }
        let areas = std::mem::take(&mut self.unknown.areas);
        let out = self.resting_on(
            |sheet| areas.contains_key(&sheet),
            |sheet, range, filled| {
                let areas = areas.get(&sheet).into_iter().flatten();
                areas.into_iter().any(|u| u.meets(sheet, range, filled))
            },
        );
        self.unknown.areas = areas;
        out
    }

    /// The formulas whose value rests on the output of a pivot, with the pivot: copied as values
    /// they are its data. `wanted`: the cells somebody copies.
    pub(crate) fn resting_on_pivots(
        &mut self,
        wanted: &[(String, CellRange)],
    ) -> BTreeMap<String, BTreeMap<(u32, u32), String>> {
        let mut out: BTreeMap<String, BTreeMap<_, _>> = BTreeMap::new();
        let mut placed: Vec<(u32, CellRange, String)> = Vec::new();
        for (sheet, o) in &self.overlays {
            placed.extend(
                o.placed_by()
                    .map(|(id, range)| (*sheet, range, id.to_string())),
            );
        }
        if placed.is_empty() {
            return out;
        }
        let wanted: Vec<(u32, &str, CellRange)> = wanted
            .iter()
            .filter_map(|(tab, range)| Some((self.tab(tab)?.sheet, tab.as_str(), *range)))
            .collect();
        let copied = |k: &Key| {
            let at = wanted.iter().find(|(s, _, r)| {
                *s == k.0 && r.r0 <= k.1 && k.1 <= r.r1 && r.c0 <= k.2 && k.2 <= r.c1
            });
            at.map(|(_, tab, _)| *tab)
        };
        let reads = |of: &[(u32, CellRange, String)], sheet: u32, range: &CellRange| {
            let mut on = of.iter().filter(|p| p.0 == sheet);
            on.any(|p| overlap(&p.1, range).is_some())
        };
        // All at once first: most copies have none.
        let any = self.resting_on(|_| false, |s, r, _| reads(&placed, s, r));
        if !any.iter().any(|k| copied(k).is_some()) {
            return out;
        }
        for one in &placed {
            let of = std::slice::from_ref(one);
            for k in self.resting_on(|_| false, |s, r, _| reads(of, s, r)) {
                if let Some(tab) = copied(&k) {
                    let cells = out.entry(tab.to_string()).or_default();
                    cells.entry((k.1, k.2)).or_insert_with(|| one.2.clone());
                }
            }
        }
        out
    }

    /// The formulas that read a cell for which `direct` holds (sheet, range, the filled cells of
    /// the `watched` sheets), or read a formula that does.
    pub(super) fn resting_on(
        &mut self,
        watched: impl Fn(u32) -> bool,
        direct: impl Fn(u32, &CellRange, &Columns) -> bool,
    ) -> BTreeSet<Key> {
        let mut out = BTreeSet::new();
        let (mut filled, mut formulas) = (Columns::new(), Columns::new());
        for t in &self.tabs {
            let watched = watched(t.sheet);
            for ((r, c), cell) in &t.grid.cells {
                if cell.input.is_empty() {
                    continue;
                }
                if watched {
                    filled.entry((t.sheet, *c)).or_default().push(*r);
                }
                let covered = |o: &SheetOverlays| o.covers(*r, *c);
                if self.overlays.get(&t.sheet).is_some_and(covered) {
                    continue;
                }
                let Some(formula) = shift::as_formula(&cell.input) else {
                    continue;
                };
                formulas.entry((t.sheet, *c)).or_default().push(*r);
                let names = &self.names;
                self.unknown
                    .reads
                    .entry((t.sheet, *r, *c))
                    .or_insert_with(|| {
                        let refs = shift::refs(&formula).into_iter();
                        refs.filter_map(|(name, range)| {
                            let sheet = match name {
                                None => t.sheet,
                                Some(n) => names.iter().position(|x| same_name(x, &n))? as u32,
                            };
                            Some((sheet, range))
                        })
                        .collect()
                    });
            }
            if let Some(o) = self.overlays.get(&t.sheet).filter(|_| watched) {
                add_placed(o, t.sheet, &mut filled);
            }
        }

        // Whether each formula rests on an unknown cell; `None` while that is being worked out.
        let mut known: HashMap<Key, Option<bool>> = HashMap::new();
        let keys: Vec<Key> = formulas
            .iter()
            .flat_map(|((s, c), rows)| rows.iter().map(|r| (*s, *r, *c)))
            .collect();
        let reads = &self.unknown.reads;
        for k in &keys {
            let found = reads[k].iter().any(|(s, range)| direct(*s, range, &filled));
            if found {
                known.insert(*k, Some(true));
            }
        }
        if known.is_empty() {
            return out;
        }
        // Depth first and without recursion, as a chain can be as long as the sheet. Each range
        // is walked once, which is no more than evaluating it costs. In a circle one member may
        // be taken for known: IronCalc makes all of those errors anyway.
        for k in keys {
            let mut path = Vec::new();
            if let Entry::Vacant(new) = known.entry(k) {
                new.insert(None);
                path.push(Walk::new(k));
            }
            while let Some(top) = path.last_mut() {
                let of = top.of;
                let next = top.here(&reads[&of], &formulas);
                let rests = match next.map(|n| (n, known.get(&n))) {
                    None => false,
                    Some((_, Some(Some(true)))) => true,
                    Some((_, Some(_))) => {
                        top.step();
                        continue;
                    }
                    Some((n, None)) => {
                        known.insert(n, None);
                        path.push(Walk::new(n));
                        continue;
                    }
                };
                known.insert(of, Some(rests));
                path.pop();
            }
        }
        out.extend(known.into_iter().filter(|x| x.1 == Some(true)).map(|x| x.0));
        out
    }
}
