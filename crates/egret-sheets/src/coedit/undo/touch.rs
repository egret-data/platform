//! What another author touched since the write an undo takes back, for every kind of step the
//! log knows: whole things (tabs, rules, bands, merges, objects, links, names) and the lines of
//! an inserted block (a style, merge, band, rule, note, size, hidden state or object anchor).

use std::collections::BTreeMap;

use crate::coedit::dto::{LineAxis, OpRejected, RejectReason};
use crate::coedit::steps::{
    BandAction, LinkAction, ObjectAction, ObjectKind, RenameKind, RuleAction, Step,
};
use crate::coedit::transform::{Entry, Rejected};
use crate::collab::dto::Person;
use crate::dto::{Anchor, CellOp, CellRange};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};

use super::{deleted, inserted as inserted_range, overlap, to_base, Held, Undoer, MOST_LOOKS};

/// Whose touch it is: another author's, or the writer's own later change.
#[derive(Debug, Clone, Default)]
struct By {
    by: Option<Person>,
    other: bool,
}

impl By {
    fn of(author: Option<Person>, other: bool) -> Self {
        Self { by: author, other }
    }
}

#[derive(Debug, Clone, Default)]
struct Thing {
    touch: By,
    alive: bool,
    ranges: Vec<CellRange>,
}

#[derive(Debug, Clone)]
struct RangeThing {
    touch: By,
    alive: bool,
    range: CellRange,
}

impl Default for RangeThing {
    fn default() -> Self {
        Self {
            touch: By::default(),
            alive: false,
            range: CellRange {
                r0: 0,
                c0: 0,
                r1: 0,
                c1: 0,
            },
        }
    }
}

#[derive(Debug, Clone)]
struct ObjTouch {
    tab: String,
    anchor: Anchor,
    kind: ObjectKind,
    touch: By,
    alive: bool,
}

#[derive(Debug, Clone)]
struct LinkTouch {
    tab: String,
    object: String,
    range: CellRange,
    touch: By,
    alive: bool,
}

#[derive(Debug, Clone)]
struct MergeTouch {
    tab: String,
    range: CellRange,
    touch: By,
}

/// What others touched at the head of the log, and the pins those things make at the base.
#[derive(Debug, Default)]
pub(super) struct Touches {
    rules: BTreeMap<(String, Option<String>, String), Thing>,
    bands: BTreeMap<(String, String), RangeThing>,
    objects: BTreeMap<String, ObjTouch>,
    object_rules: BTreeMap<String, By>,
    links: BTreeMap<String, LinkTouch>,
    merges: Vec<MergeTouch>,
    frozen: BTreeMap<String, By>,
    sizes: BTreeMap<(String, LineAxis, u32), By>,
    renames: BTreeMap<(String, String), By>,
    tab_renamed: BTreeMap<String, By>,
    tab_moved: BTreeMap<String, By>,
    merges_base: Vec<MergeTouch>,
    sizes_base: BTreeMap<(String, LineAxis, u32), By>,
    notes: Vec<super::Note>,
    /// Pins at the places of the base, for a delete of lines.
    pub(super) pins: Vec<Held>,
}

fn floating(axis: LineAxis, line: u32, at: u32, count: u32, insert: bool) -> u32 {
    let axis = match axis {
        LineAxis::Rows => crate::sheet::shift::Axis::Rows,
        LineAxis::Cols => crate::sheet::shift::Axis::Cols,
    };
    crate::sheet::objects::floating_line(axis, line, at, count, insert)
}

fn tab_of(tab: &Option<String>, default_tab: &str) -> String {
    tab.clone().unwrap_or_else(|| default_tab.to_string())
}

fn shift_ranges(
    ranges: &mut Vec<CellRange>,
    tab: &str,
    on: &str,
    axis: LineAxis,
    at: u32,
    count: u32,
    insert: bool,
) {
    if tab != on {
        return;
    }
    *ranges = ranges
        .iter()
        .flat_map(|r| {
            if insert {
                inserted_range(*r, axis, at, count)
            } else {
                deleted(*r, axis, at, count).into_iter().collect()
            }
        })
        .collect();
}

impl Touches {
    /// `log` is the entries after the undone write, after undo pairs were cancelled, with the
    /// writer's own steps still in (they say what the writer changed later).
    pub(super) fn build(log: &[Entry], who: Undoer, notes: &[super::Note]) -> Option<Self> {
        let mut t = Touches {
            notes: notes
                .iter()
                .filter(|n| n.by.as_ref().is_none_or(|p| p.id != who.author))
                .cloned()
                .collect(),
            ..Touches::default()
        };
        let mut looks = 0usize;
        for entry in log {
            let own = who.wrote(entry);
            let by = By::of(entry.author.clone(), !own);
            for step in &entry.steps {
                t.apply(step, &by);
                looks += 1;
                if looks > MOST_LOOKS {
                    return None;
                }
            }
        }
        // Where the other author's things are at the base, for the ops that name positions.
        for m in &t.merges {
            if !m.touch.other {
                continue;
            }
            let held = Held::pin(&m.tab, m.range, m.touch.by.clone(), None);
            let base = to_base(log, vec![held], None, &mut looks)?;
            for h in base {
                t.merges_base.push(MergeTouch {
                    tab: h.tab,
                    range: h.range,
                    touch: m.touch.clone(),
                });
            }
        }
        for ((tab, axis, line), by) in &t.sizes {
            if !by.other {
                continue;
            }
            if let Some(at) = line_to_base(log, tab, *axis, *line) {
                t.sizes_base.insert((tab.clone(), *axis, at), by.clone());
            }
        }
        // Pins at the head, moved back to the base.
        let pins = t.pins_head();
        t.pins = to_base(log, pins, None, &mut looks)?;
        Some(t)
    }

    fn apply(&mut self, step: &Step, who: &By) {
        match step {
            Step::Insert {
                tab,
                axis,
                at,
                count,
            } => self.lines(tab, *axis, *at, *count, true),
            Step::Delete {
                tab,
                axis,
                at,
                count,
            } => self.lines(tab, *axis, *at, *count, false),
            Step::Move { from, src, to, dst } => {
                let dst_rect = CellRange {
                    r0: dst.r,
                    c0: dst.c,
                    r1: dst.r + (src.r1 - src.r0),
                    c1: dst.c + (src.c1 - src.c0),
                };
                for ((rtab, _, _), thing) in self.rules.iter_mut() {
                    shift_rules_on_move(&mut thing.ranges, rtab, from, src, to, &dst_rect);
                }
                for ((btab, _), b) in self.bands.iter_mut() {
                    if !b.alive {
                        continue;
                    }
                    let mut ranges = vec![b.range];
                    shift_rules_on_move(&mut ranges, btab, from, src, to, &dst_rect);
                    if let Some(r) = ranges.into_iter().next() {
                        b.range = r;
                    } else {
                        b.alive = false;
                    }
                }
                for l in self.links.values_mut() {
                    if !l.alive {
                        continue;
                    }
                    let mut ranges = vec![l.range];
                    let mut tab = l.tab.clone();
                    move_range_on_block(&mut ranges, &mut tab, from, src, to, &dst_rect);
                    if let Some(r) = ranges.into_iter().next() {
                        l.range = r;
                        l.tab = tab;
                    } else {
                        l.alive = false;
                    }
                }
                let mut next = Vec::new();
                for m in self.merges.drain(..) {
                    let mut ranges = vec![m.range];
                    let mut tab = m.tab.clone();
                    move_range_on_block(&mut ranges, &mut tab, from, src, to, &dst_rect);
                    for r in ranges {
                        next.push(MergeTouch {
                            tab: tab.clone(),
                            range: r,
                            touch: m.touch.clone(),
                        });
                    }
                }
                self.merges = next;
            }
            Step::Cells { .. } => {}
            Step::Merged {
                tab,
                added,
                removed,
            } => {
                for r in removed {
                    self.merges.retain(|m| !(m.tab == *tab && m.range == *r));
                }
                for r in added {
                    self.merges.push(MergeTouch {
                        tab: tab.clone(),
                        range: *r,
                        touch: who.clone(),
                    });
                }
            }
            Step::Unmerged { tab, ranges } => {
                self.merges.retain(|m| {
                    !(m.tab == *tab && ranges.iter().any(|r| overlap(&m.range, r).is_some()))
                });
            }
            Step::Layout {
                tab,
                rows,
                cols,
                frozen,
            } => {
                for r in rows {
                    self.sizes
                        .insert((tab.clone(), LineAxis::Rows, *r), who.clone());
                }
                for c in cols {
                    self.sizes
                        .insert((tab.clone(), LineAxis::Cols, *c), who.clone());
                }
                if frozen.is_some() {
                    self.frozen.insert(tab.clone(), who.clone());
                }
            }
            Step::Object {
                tab,
                id,
                kind,
                action,
                from_tab,
                from,
                to,
                ..
            } => {
                if *action != ObjectAction::Deleted {
                    self.object_rules.remove(id);
                }
                let rec = self.objects.entry(id.clone()).or_insert_with(|| ObjTouch {
                    tab: tab.clone(),
                    anchor: to.or(*from).unwrap_or(Anchor { r: 0, c: 0 }),
                    kind: *kind,
                    touch: who.clone(),
                    alive: true,
                });
                match action {
                    ObjectAction::Inserted => {
                        *rec = ObjTouch {
                            tab: tab.clone(),
                            anchor: to.unwrap_or(Anchor { r: 0, c: 0 }),
                            kind: *kind,
                            touch: who.clone(),
                            alive: true,
                        };
                    }
                    ObjectAction::Moved => {
                        rec.tab = from_tab.clone().unwrap_or_else(|| tab.clone());
                        rec.anchor = to.unwrap_or(rec.anchor);
                        rec.alive = true;
                        rec.touch = who.clone();
                    }
                    ObjectAction::Deleted => {
                        rec.alive = false;
                        rec.tab = tab.clone();
                        rec.anchor = from.unwrap_or(rec.anchor);
                        rec.touch = who.clone();
                    }
                    _ => {
                        rec.kind = *kind;
                        rec.anchor = to.unwrap_or(rec.anchor);
                        rec.alive = true;
                        rec.touch = who.clone();
                    }
                }
            }
            Step::Rule {
                tab,
                object,
                id,
                action,
                ranges,
                ..
            } => {
                let key = (tab.clone(), object.clone(), id.clone());
                let thing = self.rules.entry(key).or_default();
                thing.touch = who.clone();
                if *action == RuleAction::Deleted {
                    thing.alive = false;
                } else {
                    thing.alive = true;
                    if !ranges.is_empty() {
                        thing.ranges = ranges.clone();
                    }
                }
                if let Some(obj) = object {
                    self.object_rules.insert(obj.clone(), who.clone());
                }
            }
            Step::Band {
                tab,
                id,
                action,
                range,
            } => {
                let band = self.bands.entry((tab.clone(), id.clone())).or_default();
                band.touch = who.clone();
                band.range = *range;
                band.alive = *action == BandAction::Set;
            }
            Step::Link {
                tab,
                id,
                object,
                range,
                action,
                ..
            } => {
                let link = self.links.entry(id.clone()).or_insert_with(|| LinkTouch {
                    tab: tab.clone(),
                    object: object.clone(),
                    range: *range,
                    touch: who.clone(),
                    alive: true,
                });
                link.tab = tab.clone();
                link.object = object.clone();
                link.range = *range;
                link.touch = who.clone();
                link.alive = *action != LinkAction::Removed;
            }
            Step::Renamed {
                kind,
                from: _,
                to: _,
                tab,
                object,
            } => {
                let kind_name = match kind {
                    RenameKind::Tab => "tab",
                    RenameKind::Table => "table",
                    RenameKind::Column => "column",
                };
                if let Some(id) = object {
                    self.renames
                        .insert((kind_name.into(), id.clone()), who.clone());
                }
                if let (RenameKind::Tab, Some(key)) = (kind, tab) {
                    self.renames
                        .insert(("tab".into(), key.clone()), who.clone());
                    self.tab_renamed.insert(key.clone(), who.clone());
                }
            }
            Step::Tab {
                deleted,
                inserted,
                restored,
                moved,
                chart_own,
                chart_back,
            } => {
                if let Some(d) = deleted {
                    self.clear_tab(&d.tab.key);
                    self.tab_renamed.remove(&d.tab.key);
                    self.tab_moved.remove(&d.tab.key);
                }
                if let Some(t) = inserted {
                    self.clear_tab(&t.key);
                    self.tab_renamed.remove(&t.key);
                    self.tab_moved.remove(&t.key);
                }
                if let Some(t) = restored {
                    self.clear_tab(&t.key);
                    self.tab_renamed.remove(&t.key);
                    self.tab_moved.remove(&t.key);
                }
                if let Some(m) = moved {
                    self.tab_moved.insert(m.key.clone(), who.clone());
                }
                if let Some(c) = chart_own {
                    self.clear_tab(&c.tab);
                    self.tab_renamed.remove(&c.tab);
                    self.tab_moved.remove(&c.tab);
                }
                if let Some(c) = chart_back {
                    self.clear_tab(&c.from_tab);
                    self.tab_renamed.remove(&c.from_tab);
                    self.tab_moved.remove(&c.from_tab);
                }
            }
            Step::Kept { .. } => {}
            Step::Reset => {}
        }
    }

    fn lines(&mut self, tab: &str, axis: LineAxis, at: u32, count: u32, insert: bool) {
        for ((rtab, _, _), thing) in self.rules.iter_mut() {
            shift_ranges(&mut thing.ranges, rtab, tab, axis, at, count, insert);
        }
        for ((btab, _), b) in self.bands.iter_mut() {
            if !b.alive {
                continue;
            }
            let mut ranges = vec![b.range];
            shift_ranges(&mut ranges, btab, tab, axis, at, count, insert);
            if let Some(r) = ranges.into_iter().next() {
                b.range = r;
            } else {
                b.alive = false;
            }
        }
        for l in self.links.values_mut() {
            if !l.alive {
                continue;
            }
            let mut ranges = vec![l.range];
            shift_ranges(&mut ranges, &l.tab, tab, axis, at, count, insert);
            if let Some(r) = ranges.into_iter().next() {
                l.range = r;
            } else {
                l.alive = false;
            }
        }
        let mut next = Vec::new();
        for m in self.merges.drain(..) {
            let mut ranges = vec![m.range];
            shift_ranges(&mut ranges, &m.tab, tab, axis, at, count, insert);
            for r in ranges {
                next.push(MergeTouch {
                    tab: m.tab.clone(),
                    range: r,
                    touch: m.touch.clone(),
                });
            }
        }
        self.merges = next;
        for o in self.objects.values_mut() {
            if o.tab != tab {
                continue;
            }
            let line = match axis {
                LineAxis::Rows => o.anchor.r,
                LineAxis::Cols => o.anchor.c,
            };
            let next = floating(axis, line, at, count, insert);
            match axis {
                LineAxis::Rows => o.anchor.r = next,
                LineAxis::Cols => o.anchor.c = next,
            }
        }
        let keys: Vec<_> = self
            .sizes
            .keys()
            .filter(|(t, a, _)| t == tab && *a == axis)
            .cloned()
            .collect();
        for key in keys {
            let Some(by) = self.sizes.remove(&key) else {
                continue;
            };
            let line = key.2;
            let end = at + count;
            let next = if insert {
                Some(if line >= at { line + count } else { line })
            } else if line >= end {
                Some(line - count)
            } else if line >= at {
                None
            } else {
                Some(line)
            };
            if let Some(n) = next {
                self.sizes.insert((tab.to_string(), axis, n), by);
            }
        }
    }

    fn clear_tab(&mut self, key: &str) {
        self.rules.retain(|(tab, _, _), _| tab != key);
        self.bands.retain(|(tab, _), _| tab != key);
        self.links.retain(|_, l| l.tab != key);
        self.objects.retain(|_, o| o.tab != key);
        self.merges.retain(|m| m.tab != key);
        self.frozen.remove(key);
        self.sizes.retain(|(tab, _, _), _| tab != key);
    }

    fn pins_head(&self) -> Vec<Held> {
        let mut out = Vec::new();
        fn axis_pins(out: &mut Vec<Held>, tab: &str, range: CellRange, by: Option<Person>) {
            let row = CellRange {
                r0: range.r0,
                c0: 0,
                r1: range.r1,
                c1: MAX_COLS - 1,
            };
            let col = CellRange {
                r0: 0,
                c0: range.c0,
                r1: MAX_ROWS - 1,
                c1: range.c1,
            };
            out.push(Held {
                pin: true,
                one_each: true,
                ..Held::pin(tab, row, by.clone(), Some(LineAxis::Rows))
            });
            out.push(Held {
                pin: true,
                one_each: true,
                ..Held::pin(tab, col, by, Some(LineAxis::Cols))
            });
        }
        for m in &self.merges {
            if m.touch.other {
                axis_pins(&mut out, &m.tab, m.range, m.touch.by.clone());
            }
        }
        for ((tab, _), b) in &self.bands {
            if b.alive && b.touch.other {
                axis_pins(&mut out, tab, b.range, b.touch.by.clone());
            }
        }
        for ((tab, _, _), r) in &self.rules {
            if r.alive && r.touch.other {
                for range in &r.ranges {
                    axis_pins(&mut out, tab, *range, r.touch.by.clone());
                }
            }
        }
        for l in self.links.values() {
            if l.alive && l.touch.other {
                axis_pins(&mut out, &l.tab, l.range, l.touch.by.clone());
            }
        }
        for o in self.objects.values() {
            if !o.alive || !o.touch.other {
                continue;
            }
            let row = CellRange {
                r0: o.anchor.r,
                c0: 0,
                r1: o.anchor.r,
                c1: MAX_COLS - 1,
            };
            let col = CellRange {
                r0: 0,
                c0: o.anchor.c,
                r1: MAX_ROWS - 1,
                c1: o.anchor.c,
            };
            out.push(Held {
                pin: true,
                one_each: true,
                ..Held::pin(&o.tab, row, o.touch.by.clone(), Some(LineAxis::Rows))
            });
            out.push(Held {
                pin: true,
                one_each: true,
                ..Held::pin(&o.tab, col, o.touch.by.clone(), Some(LineAxis::Cols))
            });
        }
        for n in &self.notes {
            let row = CellRange {
                r0: n.r,
                c0: 0,
                r1: n.r,
                c1: MAX_COLS - 1,
            };
            let col = CellRange {
                r0: 0,
                c0: n.c,
                r1: MAX_ROWS - 1,
                c1: n.c,
            };
            out.push(Held {
                pin: true,
                one_each: true,
                ..Held::pin(&n.tab, row, n.by.clone(), Some(LineAxis::Rows))
            });
            out.push(Held {
                pin: true,
                one_each: true,
                ..Held::pin(&n.tab, col, n.by.clone(), Some(LineAxis::Cols))
            });
        }
        for ((tab, axis, line), by) in &self.sizes {
            if !by.other {
                continue;
            }
            let range = match axis {
                LineAxis::Rows => CellRange {
                    r0: *line,
                    c0: 0,
                    r1: *line,
                    c1: MAX_COLS - 1,
                },
                LineAxis::Cols => CellRange {
                    r0: 0,
                    c0: *line,
                    r1: MAX_ROWS - 1,
                    c1: *line,
                },
            };
            out.push(Held {
                pin: true,
                one_each: true,
                ..Held::pin(tab, range, by.by.clone(), Some(*axis))
            });
        }
        out
    }

    /// Whole things and positions an undo op would remove or replace: `changed`, naming the person.
    pub(super) fn guard(
        &self,
        ops: &[CellOp],
        default_tab: &str,
        held: &super::Protected,
    ) -> Result<(), Rejected> {
        for (index, op) in ops.iter().enumerate() {
            match op {
                CellOp::CondDelete {
                    tab, object, id, ..
                }
                | CellOp::CondMove {
                    tab, object, id, ..
                } => {
                    let key = (tab_of(tab, default_tab), object.clone(), id.clone());
                    if let Some(thing) = self.rules.get(&key) {
                        if thing.alive && thing.touch.other {
                            return Err(reject(index, &thing.touch));
                        }
                    }
                }
                CellOp::CondUpdate { tab, object, rule } => {
                    let key = (tab_of(tab, default_tab), object.clone(), rule.id.clone());
                    if let Some(thing) = self.rules.get(&key) {
                        if thing.alive && thing.touch.other {
                            return Err(reject(index, &thing.touch));
                        }
                    }
                }
                CellOp::BandDelete { tab, id } => {
                    if let Some(b) = self.bands.get(&(tab_of(tab, default_tab), id.clone())) {
                        if b.alive && b.touch.other {
                            return Err(reject(index, &b.touch));
                        }
                    }
                }
                CellOp::BandSet { tab, band } => {
                    if let Some(b) = self.bands.get(&(tab_of(tab, default_tab), band.id.clone())) {
                        if b.alive && b.touch.other {
                            return Err(reject(index, &b.touch));
                        }
                    }
                }
                CellOp::ObjectInsert { object, .. } | CellOp::ObjectUpdate { object, .. } => {
                    if let Some(by) = self.object_touch(object.id(), true) {
                        return Err(reject(index, &by));
                    }
                }
                CellOp::ObjectMove { id, .. }
                | CellOp::ObjectOrder { id, .. }
                | CellOp::ObjectResize { id, .. }
                | CellOp::ObjectDelete { id, .. }
                | CellOp::PivotToggle { id, .. } => {
                    if let Some(by) = self.object_touch(id, true) {
                        return Err(reject(index, &by));
                    }
                }
                CellOp::ExtractUnlink { id, .. } | CellOp::ExtractUpdate { id, .. } => {
                    if let Some(l) = self.links.get(id) {
                        if l.alive && l.touch.other {
                            return Err(reject(index, &l.touch));
                        }
                    }
                }
                CellOp::ExtractRelink {
                    step: Some(inner), ..
                } => {
                    if let Some(l) = self.links.get(&inner.link.id) {
                        if l.alive && l.touch.other {
                            return Err(reject(index, &l.touch));
                        }
                    }
                }
                CellOp::Extract { object, .. } | CellOp::Explode { object, .. } => {
                    if let Some(by) = self.object_touch(object, true) {
                        return Err(reject(index, &by));
                    }
                }
                CellOp::TabDelete { key, .. } => {
                    if let Some(by) = self.tab_touch(key, held) {
                        return Err(reject(index, &by));
                    }
                }
                CellOp::TabRestore { key, .. } => {
                    if let Some(by) = self.tab_touch(key, held) {
                        return Err(reject(index, &by));
                    }
                }
                CellOp::TabRename { key, .. } => {
                    if let Some(by) = self.renames.get(&("tab".into(), key.clone())) {
                        if by.other {
                            return Err(reject(index, by));
                        }
                    }
                }
                CellOp::TabMove { key, .. } => {
                    if let Some(by) = self.tab_moved.get(key) {
                        if by.other {
                            return Err(reject(index, by));
                        }
                    }
                }
                CellOp::ChartOwnSheet { id, .. } => {
                    if let Some(by) = self.object_touch(id, true) {
                        return Err(reject(index, &by));
                    }
                }
                CellOp::ChartMoveBack { id, to_tab, .. } => {
                    if let Some(by) = self.object_touch(id, true) {
                        return Err(reject(index, &by));
                    }
                    if let Some(by) = self.tab_touch(to_tab, held) {
                        return Err(reject(index, &by));
                    }
                }
                CellOp::Merge { tab, range, mode } => {
                    let tab = tab_of(tab, default_tab);
                    let areas = crate::sheet::merges::areas(range, *mode);
                    if let Some(m) = self.merges_base.iter().find(|m| {
                        m.touch.other
                            && m.tab == tab
                            && areas.iter().any(|a| overlap(a, &m.range).is_some())
                    }) {
                        return Err(reject(index, &m.touch));
                    }
                }
                CellOp::Unmerge { tab, range } => {
                    let tab = tab_of(tab, default_tab);
                    if let Some(m) = self.merges_base.iter().find(|m| {
                        m.touch.other && m.tab == tab && overlap(&m.range, range).is_some()
                    }) {
                        return Err(reject(index, &m.touch));
                    }
                }
                CellOp::Resize { tab, rows, cols } => {
                    let tab = tab_of(tab, default_tab);
                    if let Some(rows) = rows {
                        for line in rows.keys() {
                            if let Ok(n) = line.parse::<u32>() {
                                if let Some(by) =
                                    self.sizes_base.get(&(tab.clone(), LineAxis::Rows, n))
                                {
                                    if by.other {
                                        return Err(reject(index, by));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(cols) = cols {
                        for line in cols.keys() {
                            if let Ok(n) = line.parse::<u32>() {
                                if let Some(by) =
                                    self.sizes_base.get(&(tab.clone(), LineAxis::Cols, n))
                                {
                                    if by.other {
                                        return Err(reject(index, by));
                                    }
                                }
                            }
                        }
                    }
                }
                CellOp::Freeze { tab, .. } => {
                    let tab = tab_of(tab, default_tab);
                    if let Some(by) = self.frozen.get(&tab) {
                        if by.other {
                            return Err(reject(index, by));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn object_touch(&self, id: &str, alive_only: bool) -> Option<By> {
        if let Some(o) = self.objects.get(id) {
            if o.touch.other && (o.alive || !alive_only) {
                return Some(o.touch.clone());
            }
        }
        if let Some(by) = self.object_rules.get(id) {
            if by.other {
                return Some(by.clone());
            }
        }
        for kind in ["table", "column"] {
            if let Some(by) = self.renames.get(&(kind.into(), id.to_string())) {
                if by.other {
                    return Some(by.clone());
                }
            }
        }
        None
    }

    fn tab_touch(&self, key: &str, held: &super::Protected) -> Option<By> {
        if let Some(by) = self.tab_renamed.get(key) {
            if by.other {
                return Some(by.clone());
            }
        }
        if let Some(by) = self.tab_moved.get(key) {
            if by.other {
                return Some(by.clone());
            }
        }
        if let Some(by) = self.frozen.get(key) {
            if by.other {
                return Some(by.clone());
            }
        }
        if let Some((_, by)) = self
            .sizes
            .iter()
            .find(|((tab, _, _), by)| tab == key && by.other)
        {
            return Some(by.clone());
        }
        for ((tab, _, _), thing) in &self.rules {
            if tab == key && thing.alive && thing.touch.other {
                return Some(thing.touch.clone());
            }
        }
        for ((tab, _), b) in &self.bands {
            if tab == key && b.alive && b.touch.other {
                return Some(b.touch.clone());
            }
        }
        for l in self.links.values() {
            if l.tab == key && l.alive && l.touch.other {
                return Some(l.touch.clone());
            }
        }
        for o in self.objects.values() {
            if o.tab == key && o.alive && o.touch.other {
                return Some(o.touch.clone());
            }
        }
        for m in &self.merges {
            if m.tab == key && m.touch.other {
                return Some(m.touch.clone());
            }
        }
        if held
            .cells
            .iter()
            .chain(held.lines.iter())
            .any(|h| h.tab == key)
        {
            let by = held
                .cells
                .iter()
                .chain(held.lines.iter())
                .find(|h| h.tab == key)
                .and_then(|h| h.by.clone());
            return Some(By::of(by, true));
        }
        if let Some(n) = self.notes.iter().find(|n| n.tab == key) {
            return Some(By::of(n.by.clone(), true));
        }
        None
    }
}

fn reject(index: usize, by: &By) -> Rejected {
    Rejected::OpRejected(OpRejected {
        index: index as u32,
        reason: RejectReason::Changed,
        by: by.by.clone(),
    })
}

/// A range of a rule or band after a block was cut from `from` and pasted at `to`.
fn shift_rules_on_move(
    ranges: &mut [CellRange],
    rtab: &str,
    from: &str,
    src: &CellRange,
    to: &str,
    dst_rect: &CellRange,
) {
    if rtab != from || from != to {
        return;
    }
    let contains = |outer: &CellRange, inner: &CellRange| {
        inner.r0 >= outer.r0 && inner.r1 <= outer.r1 && inner.c0 >= outer.c0 && inner.c1 <= outer.c1
    };
    for r in ranges.iter_mut() {
        if contains(src, r) {
            *r = CellRange {
                r0: dst_rect.r0 + (r.r0 - src.r0),
                c0: dst_rect.c0 + (r.c0 - src.c0),
                r1: dst_rect.r0 + (r.r1 - src.r0),
                c1: dst_rect.c0 + (r.c1 - src.c0),
            };
        }
    }
}

fn move_range_on_block(
    ranges: &mut Vec<CellRange>,
    tab: &mut String,
    from: &str,
    src: &CellRange,
    to: &str,
    dst_rect: &CellRange,
) {
    let mut out = Vec::new();
    for r in ranges.iter().copied() {
        if tab.as_str() == from {
            if let Some(i) = overlap(&r, src) {
                if i == r {
                    out.push(CellRange {
                        r0: dst_rect.r0 + (i.r0 - src.r0),
                        c0: dst_rect.c0 + (i.c0 - src.c0),
                        r1: dst_rect.r0 + (i.r1 - src.r0),
                        c1: dst_rect.c0 + (i.c1 - src.c0),
                    });
                    *tab = to.to_string();
                    continue;
                }
            }
        }
        if tab.as_str() == to && overlap(&r, dst_rect).is_some() {
            continue;
        }
        out.push(r);
    }
    *ranges = out;
}

/// A line at the head, in the places of the base log; `None` when it came in since.
fn line_to_base(log: &[Entry], tab: &str, axis: LineAxis, mut line: u32) -> Option<u32> {
    for entry in log.iter().rev() {
        for step in entry.steps.iter().rev() {
            match step {
                Step::Insert {
                    tab: t,
                    axis: a,
                    at,
                    count,
                } if t == tab && *a == axis => {
                    if line >= at + count {
                        line -= count;
                    } else if line >= *at {
                        return None;
                    }
                }
                Step::Delete {
                    tab: t,
                    axis: a,
                    at,
                    count,
                } if t == tab && *a == axis && line >= *at => {
                    line += count;
                }
                _ => {}
            }
        }
    }
    Some(line)
}
