//! Edits around a pivot's output (G4 T6).
//!
//! A pivot's size is each viewer's own and not in the document, so the ops ask [`Pivots`] for it:
//! what the requester sees now, or saw within the hour. A pivot nobody can size counts as its
//! anchor alone; an edit under it is kept, and the pivot shows as blocked.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use uuid::Uuid;

use crate::dto::{Anchor, CellRange, PivotExtent, SheetObject, SheetViz};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::objects::{a1_range, footprint};

/// The setting that lists the closed groups by [`CollapseKeys::of`].
pub const COLLAPSED: &str = "pivot.collapsed";
/// The browser's older setting: the closed groups by their labels.
pub const COLLAPSED_LABELS: &str = "pivot.collapsedRows";
/// Groups of one pivot that can be closed.
const MAX_COLLAPSED: usize = 1_000;

/// Names a group of a pivot without its labels, which belong to one viewer's data.
///
/// Whoever may edit the workbook reads the keys in it, so nobody may learn the key of a name they
/// do not see: keys are made from a viewer's own result only, and `reads` is part of them, so a
/// source written to hold the name gives another key.
#[derive(Clone)]
pub struct CollapseKeys {
    key: [u8; 32],
    workbook: Uuid,
    reads: String,
}

impl CollapseKeys {
    /// `reads`: what the names come from, the same for every viewer (the source and the row
    /// fields).
    pub fn new(server_key: [u8; 32], workbook: Uuid, reads: String) -> Self {
        Self {
            key: server_key,
            workbook,
            reads,
        }
    }

    /// 16 hex digits, the same for everyone who has the group at `path` in this pivot.
    pub fn of(&self, pivot: &str, path: &[Value]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("hmac takes any key length");
        // Its own label, so it never equals a signature made with the same key.
        mac.update(b"egret-sheets-pivot-group-v1\0");
        mac.update(self.workbook.as_bytes());
        let what = serde_json::to_string(&(pivot, &self.reads, path)).unwrap_or_default();
        mac.update(what.as_bytes());
        hex::encode(&mac.finalize().into_bytes()[..8])
    }
}

fn list<'a>(viz: &'a SheetViz, setting: &str) -> impl Iterator<Item = &'a str> {
    let settings = viz.params.get("settings");
    let list = settings.and_then(|s| s.get(setting)?.as_array());
    list.into_iter().flatten().filter_map(Value::as_str)
}

/// `viz` with every group open: what its query and its result depend on.
pub fn without_collapse(viz: &SheetViz) -> SheetViz {
    let mut out = viz.clone();
    if let Some(Value::Object(s)) = out.params.get_mut("settings") {
        s.retain(|k, _| k != COLLAPSED && k != COLLAPSED_LABELS);
    }
    out
}

/// Whether `viz` closes groups by their labels.
pub fn has_labels(viz: &SheetViz) -> bool {
    list(viz, COLLAPSED_LABELS).next().is_some()
}

/// Opens or closes the group `key`. Groups that were closed by label are closed by key from then
/// on, so no label is left. `by_label` holds the ones the requester sees; the others are dropped:
/// the key of a name they cannot see would tell them that it exists.
pub fn toggle(viz: &mut SheetViz, key: &str, by_label: &BTreeSet<String>) -> Result<(), String> {
    let mut closed: BTreeSet<String> = list(viz, COLLAPSED).map(str::to_string).collect();
    closed.extend(by_label.iter().cloned());
    if !closed.remove(key) {
        closed.insert(key.to_string());
    }
    if closed.len() > MAX_COLLAPSED {
        return Err("At most 1,000 groups of a pivot can be collapsed".into());
    }
    *viz = without_collapse(viz);
    if closed.is_empty() {
        return Ok(());
    }
    let settings = viz.params.as_object_mut().map(|p| {
        p.entry("settings")
            .or_insert_with(|| Value::Object(Default::default()))
    });
    match settings.and_then(Value::as_object_mut) {
        Some(s) => {
            s.insert(COLLAPSED.into(), closed.into_iter().collect());
            Ok(())
        }
        None => Err("This pivot has no settings to change".into()),
    }
}

/// Whether `key` looks like one of [`CollapseKeys::of`].
pub fn is_key(key: &str) -> bool {
    key.len() == 16 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// One pivot as the requester sees it before the edit.
pub struct Seen {
    pub viz: SheetViz,
    /// `None`: only its anchor.
    pub extent: Option<PivotExtent>,
    /// The size it needs, also when it has no room for it.
    pub needs: Option<PivotExtent>,
    /// Not calculated yet.
    pub pending: bool,
    /// Its values are shown where it stood before the edit.
    pub shown: bool,
    /// The sheet and the anchor it had then.
    pub stood: (String, Anchor),
    /// The groups that open or close: where, from the anchor, and their key.
    pub groups: Vec<((u32, u32), String)>,
    /// The keys of the groups in the requester's result that `viz` closes by label.
    pub by_label: BTreeSet<String>,
}

/// A cell of a pivot's output as an input that pastes the same value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PivotCell {
    pub input: String,
    /// The pivot whose data it is; `None` for the error a pivot without output shows.
    pub data_of: Option<String>,
}

pub type Remembered = Arc<dyn Fn(&SheetObject) -> Option<PivotExtent> + Send + Sync>;

/// The requester's pivots, for the ops of one request.
#[derive(Default)]
pub struct Pivots {
    /// By object id.
    pub seen: BTreeMap<String, Seen>,
    /// The size of a pivot that is not on a sheet now (undo of a delete or of a change).
    pub remembered: Option<Remembered>,
    /// The cells of pivots that `copy` reads: by object id, then from the pivot's anchor, because
    /// an op before the copy may move it.
    pub cells: BTreeMap<String, BTreeMap<(u32, u32), PivotCell>>,
    /// The formulas over a pivot whose values `copy` pastes, by sheet and cell before the edit (as
    /// the values are): the pivot's object id.
    pub derived: BTreeMap<String, BTreeMap<(u32, u32), String>>,
}

impl std::fmt::Debug for Pivots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Sizes and values are one viewer's: never in a log.
        f.debug_struct("Pivots").finish_non_exhaustive()
    }
}

fn meets(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1
}

impl Pivots {
    /// For documents without pivots.
    pub fn none() -> &'static Pivots {
        static NONE: LazyLock<Pivots> = LazyLock::new(Pivots::default);
        &NONE
    }

    /// What is known of `o` as it is defined now; a changed one is not what was seen.
    fn seen(&self, o: &SheetObject) -> Option<&Seen> {
        let SheetObject::Pivot { id, viz, .. } = o else {
            return None;
        };
        self.seen.get(id).filter(|s| s.viz == *viz)
    }

    /// The cells `o` takes for this requester ([`footprint`] for everything but pivots).
    pub fn footprint(&self, o: &SheetObject) -> Option<CellRange> {
        let at = footprint(o, (MAX_ROWS, MAX_COLS))?;
        if !matches!(o, SheetObject::Pivot { .. }) {
            return Some(at);
        }
        let extent = match (self.seen(o), &self.remembered) {
            (Some(s), _) => s.extent,
            (None, Some(f)) => f(o),
            (None, None) => None,
        };
        Some(extent.map_or(at, |e| CellRange {
            r1: at.r0.saturating_add(e.rows.max(1) - 1),
            c1: at.c0.saturating_add(e.cols.max(1) - 1),
            ..at
        }))
    }

    /// The first of `objs` but `skip` that takes a cell of `range`, and what it takes.
    pub fn first_overlap<'a>(
        &self,
        objs: &'a [SheetObject],
        range: &CellRange,
        skip: Option<&str>,
    ) -> Option<(&'a SheetObject, CellRange)> {
        objs.iter()
            .filter(|o| Some(o.id()) != skip)
            .filter_map(|o| Some((o, self.footprint(o)?)))
            .find(|(_, at)| meets(at, range))
    }

    fn pivot_in<'a>(
        &self,
        objs: &'a [SheetObject],
        range: &CellRange,
    ) -> impl Iterator<Item = (&'a SheetObject, CellRange)> + use<'a, '_> {
        let range = *range;
        objs.iter()
            .filter(|o| matches!(o, SheetObject::Pivot { .. }))
            .filter_map(|o| Some((o, self.footprint(o)?)))
            .filter(move |(_, at)| meets(at, &range))
    }

    /// Why cells of `range` cannot be `what` (`moved`, `filled from`): the pivot's name and a
    /// sentence.
    pub fn refuse_source(
        &self,
        objs: &[SheetObject],
        range: &CellRange,
        what: &str,
    ) -> Option<(String, String)> {
        let (o, at) = self.pivot_in(objs, range).next()?;
        let (name, at) = (o.name().to_string(), a1_range(&at));
        let why = format!(
            "Cells of the pivot \"{name}\" ({at}) cannot be {what}. Copy them, or move the pivot."
        );
        Some((name, why))
    }

    /// Whether pivot `o` has the room it needs, as far as the requester sees or saw.
    pub fn has_room(&self, o: &SheetObject) -> bool {
        let saw = |s: &Seen| s.pending && s.extent.is_some();
        self.seen(o).is_some_and(|s| s.shown || saw(s))
    }

    /// Whether what `o` shows on sheet `tab` is known: its values, or the error it had there.
    fn known(&self, tab: &str, o: &SheetObject) -> bool {
        let SheetObject::Pivot { anchor, .. } = o else {
            return true;
        };
        self.seen(o)
            .is_some_and(|s| s.shown || (!s.pending && s.stood.0 == tab && s.stood.1 == *anchor))
    }

    /// The cells of the pivots of sheet `tab` in `range` as they stand when it is copied, or why
    /// it cannot be: a pivot in it is not calculated, or not where or as the request put it.
    #[allow(clippy::type_complexity)]
    pub fn copied(
        &self,
        tab: &str,
        objs: &[SheetObject],
        range: &CellRange,
    ) -> Result<BTreeMap<(u32, u32), &PivotCell>, (String, String)> {
        let mut out = BTreeMap::new();
        let pivots = objs
            .iter()
            .filter(|o| matches!(o, SheetObject::Pivot { .. }));
        for o in pivots {
            let Some(mut at) = self.footprint(o) else {
                continue;
            };
            let known = self.known(tab, o);
            // Where the request put it there may be room for all of it.
            if let Some(e) = self.seen(o).filter(|_| !known).and_then(|s| s.needs) {
                at.r1 = at.r1.max(at.r0.saturating_add(e.rows.max(1) - 1));
                at.c1 = at.c1.max(at.c0.saturating_add(e.cols.max(1) - 1));
            }
            if !meets(&at, range) {
                continue;
            }
            if !known {
                let name = o.name().to_string();
                let why = format!(
                    "The pivot \"{name}\" has no values yet. Try again when it has been calculated."
                );
                return Err((name, why));
            }
            // None: it has nothing to show.
            for ((r, c), cell) in self.cells.get(o.id()).into_iter().flatten() {
                out.entry((at.r0 + r, at.c0 + c)).or_insert(cell);
            }
        }
        Ok(out)
    }

    /// The groups of `o` closed by label that the requester sees, by key.
    pub fn by_label(&self, o: &SheetObject) -> BTreeSet<String> {
        self.seen(o).map(|s| s.by_label.clone()).unwrap_or_default()
    }

    /// The key of the group whose label is at `at` from the anchor of `o`.
    pub fn group(&self, o: &SheetObject, at: Anchor) -> Option<&str> {
        let groups = &self.seen(o)?.groups;
        let found = groups.iter().find(|(p, _)| *p == (at.r, at.c));
        found.map(|(_, k)| k.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn keys(server: u8, wb: u128) -> CollapseKeys {
        reading(server, wb, "orders by region")
    }

    fn reading(server: u8, wb: u128, reads: &str) -> CollapseKeys {
        CollapseKeys::new([server; 32], Uuid::from_u128(wb), reads.into())
    }

    #[test]
    fn a_group_key_depends_on_the_server_the_workbook_the_pivot_what_it_reads_and_the_path() {
        let path = [json!("North"), json!(null)];
        let k = keys(1, 1).of("p1", &path);
        assert!(is_key(&k), "{k}");
        assert_eq!(k, keys(1, 1).of("p1", &path));
        for other in [
            keys(2, 1).of("p1", &path),
            keys(1, 2).of("p1", &path),
            keys(1, 1).of("p2", &path),
            reading(1, 1, "my own by region").of("p1", &path),
            keys(1, 1).of("p1", &path[..1]),
            keys(1, 1).of("p1", &[json!("North"), json!("null")]),
            keys(1, 1).of("p1", &[json!("North,null")]),
        ] {
            assert_ne!(k, other);
        }
        assert!(!is_key("0123456789ABCDEF") && !is_key("0123") && !is_key("0123456789abcdeg"));
    }

    #[test]
    fn a_pivot_can_have_a_thousand_closed_groups() {
        let mut viz: SheetViz = serde_json::from_value(json!({
            "source": { "tab": "t1" }, "viz_type": "pivot_table", "params": { "version": 2 }
        }))
        .unwrap();
        let (before, none) = (viz.clone(), BTreeSet::new());
        for i in 0..1_000u32 {
            toggle(&mut viz, &format!("{i:016x}"), &none).unwrap();
        }
        let full = viz.clone();
        assert!(toggle(&mut viz, "ffffffffffffffff", &none).is_err());
        assert_eq!(viz, full);
        for i in 0..1_000u32 {
            toggle(&mut viz, &format!("{i:016x}"), &none).unwrap();
        }
        assert_eq!(without_collapse(&viz), before_with_settings(before));
    }

    /// The first toggle gives a definition without settings an empty object.
    fn before_with_settings(mut viz: SheetViz) -> SheetViz {
        viz.params["settings"] = json!({});
        viz
    }
}
