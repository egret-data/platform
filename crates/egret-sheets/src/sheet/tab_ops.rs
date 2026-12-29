//! Sheets and a chart's own sheet as ops (co-editing T8, plan
//! 2026-12-28-r5-sheets-coedit-plan.md).
//!
//! Pure edits of a workbook document. The route checks the stored content and the caller's
//! right to every source; the store keeps a deleted sheet for `tab_restore`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::dto::{
    Anchor, CellOp, ChartBackRestore, ChartHome, ChartOwnRestore, SheetObject, SheetTab, TabKind,
    VizSource, WorkbookDoc,
};
use crate::sheet::model::fold_tab_name;
use crate::sheet::objects::MAX_OBJECTS_PER_SHEET;
use crate::sheet::ops::OpFailure;

/// What `tab_delete` took away, kept so `tab_restore` can put it back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeletedTabRecord {
    pub tab: SheetTab,
    /// Its place in the list before it went.
    pub index: u32,
    /// It was the active tab at the time.
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct TabApplied {
    pub doc: WorkbookDoc,
    pub inverse: Vec<CellOp>,
    pub deleted: Vec<DeletedTabRecord>,
}

fn invalid(index: usize, reason: impl Into<String>) -> OpFailure {
    OpFailure::Invalid {
        index,
        reason: reason.into(),
    }
}

fn taken_ids(doc: &WorkbookDoc) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for tab in &doc.tabs {
        ids.insert(tab.key.clone());
        for object in &tab.objects {
            ids.insert(object.id().to_string());
        }
    }
    ids
}

fn tab_index(doc: &WorkbookDoc, key: &str) -> Option<usize> {
    doc.tabs.iter().position(|t| t.key == key)
}

/// The tab `tab_delete` leaves active after removing `key` at `at`: the next one, or the last.
fn delete_active(doc: &WorkbookDoc, key: &str, at: usize) -> Option<String> {
    let rest: Vec<&SheetTab> = doc.tabs.iter().filter(|t| t.key != key).collect();
    let last = rest.len().checked_sub(1)?;
    Some(rest[at.min(last)].key.clone())
}

fn check_new_id(index: usize, doc: &WorkbookDoc, key: &str) -> Result<(), OpFailure> {
    if !crate::doc::valid_tab_key(key) {
        return Err(invalid(
            index,
            format!("`{key}` must match [a-z0-9]{{1,16}}"),
        ));
    }
    if taken_ids(doc).contains(key) {
        return Err(invalid(index, format!("The id `{key}` is already in use")));
    }
    Ok(())
}

fn tab_names(doc: &WorkbookDoc) -> Vec<String> {
    let mut names: Vec<String> = doc
        .tabs
        .iter()
        .flat_map(|t| {
            let mut v = vec![fold_tab_name(&t.name)];
            v.extend(t.objects.iter().filter_map(|o| match o {
                SheetObject::Table { name, .. } => Some(fold_tab_name(name)),
                _ => None,
            }));
            v
        })
        .collect();
    names.dedup();
    names
}

/// Apply the sheet ops of one request, in order.
pub fn apply(
    before: &WorkbookDoc,
    ops: &[CellOp],
    restores: &BTreeMap<i64, Vec<DeletedTabRecord>>,
    known_content: &BTreeSet<String>,
) -> Result<TabApplied, OpFailure> {
    let mut doc = before.clone();
    let mut undo: Vec<Vec<CellOp>> = Vec::with_capacity(ops.len());
    let mut deleted = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let (inverse, gone) = apply_one(index, op, &mut doc, restores, known_content)?;
        undo.push(inverse);
        if let Some(record) = gone {
            deleted.push(record);
        }
    }
    Ok(TabApplied {
        doc,
        inverse: undo.into_iter().rev().flatten().collect(),
        deleted,
    })
}

fn apply_one(
    index: usize,
    op: &CellOp,
    doc: &mut WorkbookDoc,
    restores: &BTreeMap<i64, Vec<DeletedTabRecord>>,
    known_content: &BTreeSet<String>,
) -> Result<(Vec<CellOp>, Option<DeletedTabRecord>), OpFailure> {
    let inverse = match op {
        CellOp::TabInsert {
            key,
            name,
            index: at,
            content,
        } => {
            check_new_id(index, doc, key)?;
            if let Some(c) = content {
                if crate::sheet::content::parse_ref(c).is_none() || !known_content.contains(c) {
                    return Err(invalid(
                        index,
                        "This content is not stored for this workbook",
                    ));
                }
            }
            let at = (*at as usize).min(doc.tabs.len());
            let active_before = doc.active_tab.clone();
            let tab = SheetTab {
                key: key.clone(),
                name: name.clone(),
                kind: TabKind::Sheet,
                source: None,
                calculated: Vec::new(),
                content: content.clone(),
                columns: Vec::new(),
                order: Vec::new(),
                frozen: Default::default(),
                sort: Vec::new(),
                filters: Vec::new(),
                viz: None,
                objects: Vec::new(),
            };
            doc.tabs.insert(at, tab);
            doc.active_tab = key.clone();
            let active = (delete_active(doc, key, at).as_deref() != Some(active_before.as_str()))
                .then_some(active_before);
            vec![CellOp::TabDelete {
                key: key.clone(),
                active,
            }]
        }
        CellOp::TabDuplicate {
            from,
            key,
            name,
            ids,
        } => {
            let Some(from_at) = tab_index(doc, from) else {
                return Err(invalid(
                    index,
                    format!("No sheet tab `{from}` in this workbook"),
                ));
            };
            if doc.tabs[from_at].kind != TabKind::Sheet {
                return Err(invalid(index, "Only a sheet tab can be copied"));
            }
            check_new_id(index, doc, key)?;
            let src = doc.tabs[from_at].clone();
            let old_ids: BTreeSet<String> =
                src.objects.iter().map(|o| o.id().to_string()).collect();
            let given: BTreeSet<String> = ids.keys().cloned().collect();
            if old_ids != given {
                return Err(invalid(
                    index,
                    "Give the new id of every object of the sheet",
                ));
            }
            let mut taken = taken_ids(doc);
            taken.insert(key.clone());
            let mut fresh: BTreeSet<String> = BTreeSet::new();
            for new_id in ids.values() {
                if !crate::doc::valid_tab_key(new_id) {
                    return Err(invalid(
                        index,
                        format!("`{new_id}` must match [a-z0-9]{{1,16}}"),
                    ));
                }
                if taken.contains(new_id) || !fresh.insert(new_id.clone()) {
                    return Err(invalid(
                        index,
                        format!("The id `{new_id}` is already in use"),
                    ));
                }
            }
            let mut names = tab_names(doc);
            names.push(fold_tab_name(name));
            let mut objects = Vec::with_capacity(src.objects.len());
            for object in &src.objects {
                let mut object = object.clone();
                let new_id = &ids[object.id()];
                if let SheetObject::Chart { id, viz, .. } = &mut object {
                    *id = new_id.clone();
                    if let VizSource::Range(range) = &mut viz.source {
                        if range.tab == *from {
                            range.tab = key.clone();
                        }
                    }
                } else {
                    match &mut object {
                        SheetObject::Table {
                            id,
                            name: table_name,
                            fill_sheet,
                            cond_formats,
                            ..
                        } => {
                            *id = new_id.clone();
                            cond_formats.clear();
                            if *fill_sheet {
                                *table_name = name.clone();
                            } else {
                                *table_name = crate::doc::unique_tab_name(table_name, &mut names);
                            }
                        }
                        SheetObject::Pivot { id, .. } => *id = new_id.clone(),
                        SheetObject::Chart { .. } => unreachable!("handled above"),
                    }
                }
                objects.push(object);
            }
            let active_before = doc.active_tab.clone();
            let copy = SheetTab {
                key: key.clone(),
                name: name.clone(),
                content: src.content.clone(),
                objects,
                ..src
            };
            let at = from_at + 1;
            doc.tabs.insert(at, copy);
            doc.active_tab = key.clone();
            let active = (delete_active(doc, key, at).as_deref() != Some(active_before.as_str()))
                .then_some(active_before);
            vec![CellOp::TabDelete {
                key: key.clone(),
                active,
            }]
        }
        CellOp::TabRename { key, name } => {
            let Some(at) = tab_index(doc, key) else {
                return Err(invalid(
                    index,
                    format!("No sheet tab `{key}` in this workbook"),
                ));
            };
            let old = doc.tabs[at].name.clone();
            doc.tabs[at].name = name.clone();
            for object in &mut doc.tabs[at].objects {
                if let SheetObject::Table {
                    name: table_name,
                    fill_sheet: true,
                    ..
                } = object
                {
                    *table_name = name.clone();
                }
            }
            vec![CellOp::TabRename {
                key: key.clone(),
                name: old,
            }]
        }
        CellOp::TabMove { key, index: at } => {
            let Some(from) = tab_index(doc, key) else {
                return Err(invalid(
                    index,
                    format!("No sheet tab `{key}` in this workbook"),
                ));
            };
            let old = from as u32;
            let tab = doc.tabs.remove(from);
            let to = (*at as usize).min(doc.tabs.len());
            doc.tabs.insert(to, tab);
            vec![CellOp::TabMove {
                key: key.clone(),
                index: old,
            }]
        }
        CellOp::TabDelete {
            key,
            active: restore_active,
        } => {
            let Some(at) = tab_index(doc, key) else {
                return Err(invalid(
                    index,
                    format!("No sheet tab `{key}` in this workbook"),
                ));
            };
            if doc.tabs.len() <= 1 {
                return Err(invalid(index, "A workbook needs at least one sheet"));
            }
            let tab = doc.tabs.remove(at);
            let active = doc.active_tab == *key;
            if active {
                let next = at.min(doc.tabs.len() - 1);
                doc.active_tab = doc.tabs[next].key.clone();
            }
            if let Some(want) = restore_active {
                if !doc.tabs.iter().any(|t| t.key == *want) {
                    return Err(invalid(
                        index,
                        format!("No sheet tab `{want}` in this workbook"),
                    ));
                }
                doc.active_tab = want.clone();
            }
            let record = DeletedTabRecord {
                tab,
                index: at as u32,
                active,
            };
            return Ok((
                vec![CellOp::TabRestore {
                    key: key.clone(),
                    seq: 0,
                }],
                Some(record),
            ));
        }
        CellOp::TabRestore { key, seq } => {
            if taken_ids(doc).contains(key) {
                return Err(invalid(index, format!("The id `{key}` is already in use")));
            }
            let Some(record) = restores
                .get(seq)
                .and_then(|list| list.iter().find(|r| r.tab.key == *key))
            else {
                return Err(invalid(
                    index,
                    "That sheet was not deleted by the change named",
                ));
            };
            if let Some(c) = record.tab.content.as_deref() {
                if !known_content.contains(c) {
                    return Err(invalid(index, "The sheet's content is no longer stored"));
                }
            }
            let at = (record.index as usize).min(doc.tabs.len());
            let active_before = doc.active_tab.clone();
            // The restored sheet keeps its name when it is free; another tab or table that took
            // it since gets it first, so the sheet comes back as "Name (2)". Formulas are not
            // rewritten by this op (E8): they keep the name they were written with.
            let mut restored = record.tab.clone();
            let mut taken = tab_names(doc);
            for o in &restored.objects {
                if let SheetObject::Table { name, .. } = o {
                    taken.push(fold_tab_name(name));
                }
            }
            restored.name = crate::doc::unique_tab_name(&restored.name, &mut taken);
            doc.tabs.insert(at, restored);
            if record.active {
                doc.active_tab = key.clone();
            }
            let active = (delete_active(doc, key, at).as_deref() != Some(active_before.as_str()))
                .then_some(active_before);
            vec![CellOp::TabDelete {
                key: key.clone(),
                active,
            }]
        }
        CellOp::ChartOwnSheet {
            id,
            key,
            name,
            restore,
        } => {
            let mut found = None;
            for (host, tab) in doc.tabs.iter().enumerate() {
                for (place, object) in tab.objects.iter().enumerate() {
                    if object.id() == id {
                        found = Some((host, place, object.clone()));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            let Some((host_idx, place, object)) = found else {
                return Err(invalid(index, format!("No chart `{id}` in this workbook")));
            };
            let SheetObject::Chart {
                fill_sheet, anchor, ..
            } = &object
            else {
                return Err(invalid(index, format!("`{id}` is not a chart")));
            };
            if *fill_sheet {
                return Err(invalid(index, "That chart already has a sheet of its own"));
            }
            let old_anchor = *anchor;
            let active_before = doc.active_tab.clone();
            check_new_id(index, doc, key)?;
            let host_key = doc.tabs[host_idx].key.clone();
            doc.tabs[host_idx].objects.remove(place);
            let remaining = doc.tabs[host_idx].objects.len() as u32;
            let mut own = object;
            let restoring = restore.is_some();
            if let Some(r) = restore {
                if let SheetObject::Chart {
                    anchor,
                    fill_sheet,
                    home,
                    ..
                } = &mut own
                {
                    *anchor = r.anchor;
                    *fill_sheet = true;
                    *home = r.home.clone();
                }
                let at = (r.index as usize).min(doc.tabs.len());
                doc.tabs.insert(
                    at,
                    SheetTab {
                        key: key.clone(),
                        name: name.clone(),
                        kind: TabKind::Sheet,
                        source: None,
                        calculated: Vec::new(),
                        content: None,
                        columns: Vec::new(),
                        order: Vec::new(),
                        frozen: Default::default(),
                        sort: Vec::new(),
                        filters: Vec::new(),
                        viz: None,
                        objects: vec![own],
                    },
                );
                if !doc.tabs.iter().any(|t| t.key == r.active) {
                    return Err(invalid(
                        index,
                        format!("No sheet tab `{}` in this workbook", r.active),
                    ));
                }
                doc.active_tab = r.active.clone();
            } else {
                if let SheetObject::Chart {
                    anchor,
                    fill_sheet,
                    home,
                    ..
                } = &mut own
                {
                    *anchor = Anchor { r: 0, c: 0 };
                    *fill_sheet = true;
                    *home = Some(ChartHome {
                        tab: host_key.clone(),
                        anchor: old_anchor,
                    });
                }
                doc.tabs.push(SheetTab {
                    key: key.clone(),
                    name: name.clone(),
                    kind: TabKind::Sheet,
                    source: None,
                    calculated: Vec::new(),
                    content: None,
                    columns: Vec::new(),
                    order: Vec::new(),
                    frozen: Default::default(),
                    sort: Vec::new(),
                    filters: Vec::new(),
                    viz: None,
                    objects: vec![own],
                });
                doc.active_tab = key.clone();
            }
            let restore_back = (!restoring
                && (place as u32 != remaining || active_before != host_key))
                .then_some(ChartBackRestore {
                    index: place as u32,
                    active: active_before,
                });
            vec![CellOp::ChartMoveBack {
                id: id.clone(),
                to_tab: host_key,
                anchor: old_anchor,
                restore: restore_back,
            }]
        }
        CellOp::ChartMoveBack {
            id,
            to_tab,
            anchor,
            restore,
        } => {
            let mut found = None;
            for (host, tab) in doc.tabs.iter().enumerate() {
                for (place, object) in tab.objects.iter().enumerate() {
                    if object.id() == id {
                        found = Some((host, place, object.clone()));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            let Some((host_idx, _place, object)) = found else {
                return Err(invalid(index, format!("No chart `{id}` in this workbook")));
            };
            let SheetObject::Chart {
                fill_sheet: true,
                anchor: orig_anchor,
                home: orig_home,
                ..
            } = &object
            else {
                return Err(invalid(
                    index,
                    "Only a chart with a sheet of its own moves back",
                ));
            };
            let orig_anchor = *orig_anchor;
            let orig_home = orig_home.clone();
            let Some(target_at) = tab_index(doc, to_tab) else {
                return Err(invalid(
                    index,
                    format!("No sheet tab `{to_tab}` in this workbook"),
                ));
            };
            if target_at == host_idx {
                return Err(invalid(
                    index,
                    "Pick a sheet other than the chart's own to move it back to",
                ));
            }
            if doc.tabs[target_at].kind != TabKind::Sheet {
                return Err(invalid(index, "Pick a sheet tab to move the chart back to"));
            }
            if let Some(over) = doc.tabs[target_at].objects.iter().find(|o| {
                matches!(
                    o,
                    SheetObject::Chart {
                        fill_sheet: true,
                        ..
                    }
                ) || matches!(
                    o,
                    SheetObject::Table {
                        fill_sheet: true,
                        ..
                    }
                )
            }) {
                return Err(invalid(
                    index,
                    format!("“{}” fills this sheet", over.name()),
                ));
            }
            if doc.tabs[target_at].objects.len() >= MAX_OBJECTS_PER_SHEET {
                return Err(invalid(
                    index,
                    format!("A sheet holds at most {MAX_OBJECTS_PER_SHEET} objects"),
                ));
            }
            let host = doc.tabs[host_idx].clone();
            let active_before = doc.active_tab.clone();
            let mut chart = object;
            if let SheetObject::Chart {
                anchor: to,
                fill_sheet,
                home,
                ..
            } = &mut chart
            {
                *to = *anchor;
                *fill_sheet = false;
                *home = None;
            }
            let target_idx = if host_idx < target_at {
                target_at - 1
            } else {
                target_at
            };
            doc.tabs.remove(host_idx);
            let restoring = restore.is_some();
            if let Some(r) = restore {
                let at = (r.index as usize).min(doc.tabs[target_idx].objects.len());
                doc.tabs[target_idx].objects.insert(at, chart);
                if !doc.tabs.iter().any(|t| t.key == r.active) {
                    return Err(invalid(
                        index,
                        format!("No sheet tab `{}` in this workbook", r.active),
                    ));
                }
                doc.active_tab = r.active.clone();
            } else {
                doc.tabs[target_idx].objects.push(chart);
                doc.active_tab = to_tab.clone();
            }
            let natural_index = doc.tabs.len() as u32;
            let natural_home = Some(ChartHome {
                tab: to_tab.clone(),
                anchor: *anchor,
            });
            let restore_own = (!restoring
                && (host_idx as u32 != natural_index
                    || orig_anchor != Anchor { r: 0, c: 0 }
                    || orig_home != natural_home
                    || active_before != host.key))
                .then_some(ChartOwnRestore {
                    index: host_idx as u32,
                    anchor: orig_anchor,
                    home: orig_home,
                    active: active_before,
                });
            vec![CellOp::ChartOwnSheet {
                id: id.clone(),
                key: host.key,
                name: host.name,
                restore: restore_own,
            }]
        }
        _ => {
            return Err(invalid(
                index,
                "Only sheet ops are applied by the sheet op path",
            ))
        }
    };
    Ok((inverse, None))
}
