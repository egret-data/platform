//! Sheet objects (G2): footprints, the overlap rule, fresh keys and schema-2 validation.

use std::collections::HashSet;

use crate::doc::Limits;
use crate::dto::{
    Anchor, CellRange, ChartHome, SheetObject, TabKind, ValidationError, WorkbookDoc,
};
use crate::sheet::charts;
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::shift::Axis;

/// Objects one sheet may hold, and one document.
pub const MAX_OBJECTS_PER_SHEET: usize = 50;
pub const MAX_OBJECTS_PER_DOC: usize = 200;

/// Cells a table object shows in the grid: a caption line, a header line, then `size.rows` data
/// rows. `fill_sheet` takes the whole sheet; a pivot takes its anchor cell, because how far its
/// output reaches differs per viewer (`PivotView.extent`) and is not in the document; a chart
/// floats and has none, unless it fills its sheet (G5). `sheet_limits` is (rows, columns) of a
/// sheet.
pub fn footprint(obj: &SheetObject, sheet_limits: (u32, u32)) -> Option<CellRange> {
    match obj {
        SheetObject::Table {
            anchor,
            size,
            fill_sheet,
            ..
        } => {
            if *fill_sheet {
                return Some(whole_sheet(sheet_limits));
            }
            Some(CellRange {
                r0: anchor.r,
                c0: anchor.c,
                r1: anchor.r.saturating_add(size.rows.saturating_add(1)),
                c1: anchor.c.saturating_add(size.cols.saturating_sub(1)),
            })
        }
        SheetObject::Pivot { anchor, .. } => Some(CellRange {
            r0: anchor.r,
            c0: anchor.c,
            r1: anchor.r,
            c1: anchor.c,
        }),
        SheetObject::Chart { fill_sheet, .. } => fill_sheet.then(|| whole_sheet(sheet_limits)),
    }
}

fn whole_sheet((rows, cols): (u32, u32)) -> CellRange {
    CellRange {
        r0: 0,
        c0: 0,
        r1: rows.saturating_sub(1),
        c1: cols.saturating_sub(1),
    }
}

/// Whether `obj` takes the whole sheet: a filling table, or a chart on its own sheet (G5).
pub fn fills_sheet(obj: &SheetObject) -> bool {
    matches!(
        obj,
        SheetObject::Table {
            fill_sheet: true,
            ..
        } | SheetObject::Chart {
            fill_sheet: true,
            ..
        }
    )
}

pub(crate) fn meets(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1
}

/// The first object (other than `skip_id`) whose footprint shares a cell with `candidate`.
pub fn first_overlap<'a>(
    objs: &'a [SheetObject],
    candidate: &CellRange,
    skip_id: Option<&str>,
) -> Option<&'a SheetObject> {
    objs.iter().find(|o| {
        Some(o.id()) != skip_id
            && footprint(o, (MAX_ROWS, MAX_COLS)).is_some_and(|f| meets(&f, candidate))
    })
}

/// The first of `s1`, `s2`, … that is not in `taken`: deterministic for the same input.
pub fn fresh_key(taken: &[String]) -> String {
    (1u32..)
        .map(|n| format!("s{n}"))
        .find(|k| !taken.iter().any(|t| t == k))
        .expect("an unbounded range has a free key")
}

fn col_letters(mut c: u32) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// `A1:F17` for a footprint (a single cell as `A1`).
pub fn a1_range(r: &CellRange) -> String {
    let cell = |row: u32, col: u32| format!("{}{}", col_letters(col), row + 1);
    if r.r0 == r.r1 && r.c0 == r.c1 {
        cell(r.r0, r.c0)
    } else {
        format!("{}:{}", cell(r.r0, r.c0), cell(r.r1, r.c1))
    }
}

impl SheetObject {
    pub fn id(&self) -> &str {
        match self {
            Self::Table { id, .. } | Self::Pivot { id, .. } | Self::Chart { id, .. } => id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Table { name, .. } | Self::Pivot { name, .. } | Self::Chart { name, .. } => name,
        }
    }

    pub fn kind_word(&self) -> &'static str {
        match self {
            Self::Table { .. } => "table",
            Self::Pivot { .. } => "pivot",
            Self::Chart { .. } => "chart",
        }
    }
}

/// The sentence of 409 `object_overlap` (plan: Overlap rule).
pub fn overlap_message(other: &SheetObject, at: &CellRange) -> String {
    format!(
        "That would overlap the {} \"{}\" ({}). Move the {} or pick another place.",
        other.kind_word(),
        other.name(),
        a1_range(at),
        other.kind_word()
    )
}

/// An object whose anchor a row or column edit moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorChange {
    pub id: String,
    pub from: Anchor,
    pub to: Anchor,
}

/// Why an insert or delete cannot move the objects of a sheet: the message of the 409.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The name of the object in the way.
    pub object: String,
    pub message: String,
}

pub(super) fn axis_line(axis: Axis, a: &Anchor) -> u32 {
    match axis {
        Axis::Rows => a.r,
        Axis::Cols => a.c,
    }
}

pub(super) fn with_axis_line(axis: Axis, a: &Anchor, v: u32) -> Anchor {
    match axis {
        Axis::Rows => Anchor { r: v, c: a.c },
        Axis::Cols => Anchor { r: a.r, c: v },
    }
}

pub(super) fn anchor_of(o: &SheetObject) -> Anchor {
    match o {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => *anchor,
    }
}

fn set_anchor_of(o: &mut SheetObject, to: Anchor) {
    match o {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => *anchor = to,
    }
}

/// Where `line`, the corner of a floating chart, is after inserting (`insert`) or deleting `count`
/// lines at `at`: it moves with the lines before it, and takes the next line when its own is
/// deleted. It never leaves the sheet.
pub(crate) fn floating_line(axis: Axis, line: u32, at: u32, count: u32, insert: bool) -> u32 {
    let last = match axis {
        Axis::Rows => MAX_ROWS - 1,
        Axis::Cols => MAX_COLS - 1,
    };
    match insert {
        _ if line < at => line,
        true => line.saturating_add(count).min(last),
        false => (line - count.min(line - at)).min(last),
    }
}

/// Move the anchors of `objs` for inserting (`insert`) or deleting `count` lines of `axis` at
/// `at`. A table or pivot never splits or loses lines: an insert strictly inside its footprint,
/// or a delete that meets it, is a [`Conflict`]. An insert at or before its anchor moves it
/// down or right; one just past its last line does not. A chart floats: it moves with the
/// lines above it, and when its own line is deleted it takes the next one. Nothing changes
/// when the result is a conflict.
pub fn shift_anchors(
    objs: &mut [SheetObject],
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Result<Vec<AnchorChange>, Conflict> {
    shift_anchors_in(objs, axis, at, count, insert, &|o| {
        footprint(o, (MAX_ROWS, MAX_COLS))
    })
}

/// [`shift_anchors`] where `taken` gives the cells of each object (a pivot's differ per viewer).
pub fn shift_anchors_in(
    objs: &mut [SheetObject],
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
    taken: &dyn Fn(&SheetObject) -> Option<CellRange>,
) -> Result<Vec<AnchorChange>, Conflict> {
    let max = match axis {
        Axis::Rows => MAX_ROWS,
        Axis::Cols => MAX_COLS,
    };
    let word = match axis {
        Axis::Rows => "row",
        Axis::Cols => "column",
    };
    let end = at.saturating_add(count);
    let mut changes = Vec::new();
    for o in objs.iter() {
        let from = anchor_of(o);
        let line = axis_line(axis, &from);
        let moved = if let Some(fp) = taken(o) {
            let (f0, f1) = match axis {
                Axis::Rows => (fp.r0, fp.r1),
                Axis::Cols => (fp.c0, fp.c1),
            };
            let fill = fills_sheet(o);
            if insert {
                if fill || (f0 < at && at <= f1) {
                    return Err(Conflict {
                        object: o.name().to_string(),
                        message: format!(
                            "That would split the {} \"{}\" ({}). Move the {} or pick another place.",
                            o.kind_word(),
                            o.name(),
                            a1_range(&fp),
                            o.kind_word()
                        ),
                    });
                }
                if at <= f0 {
                    if u64::from(f1) + u64::from(count) >= u64::from(max) {
                        return Err(Conflict {
                            object: o.name().to_string(),
                            message: format!(
                                "That would push the {} \"{}\" past the last {word} of the sheet.",
                                o.kind_word(),
                                o.name()
                            ),
                        });
                    }
                    Some(line + count)
                } else {
                    None
                }
            } else {
                if fill || (at <= f1 && f0 < end) {
                    return Err(Conflict {
                        object: o.name().to_string(),
                        message: format!(
                            "That would cut the {} \"{}\" ({}). Move the {} or pick another place.",
                            o.kind_word(),
                            o.name(),
                            a1_range(&fp),
                            o.kind_word()
                        ),
                    });
                }
                (end <= f0).then(|| line - count)
            }
        } else {
            Some(floating_line(axis, line, at, count, insert))
        };
        if let Some(v) = moved.filter(|v| *v != line) {
            changes.push(AnchorChange {
                id: o.id().to_string(),
                from,
                to: with_axis_line(axis, &from, v),
            });
        }
    }
    for ch in &changes {
        if let Some(o) = objs.iter_mut().find(|o| o.id() == ch.id) {
            set_anchor_of(o, ch.to);
        }
    }
    Ok(changes)
}

/// Which kind a source id names in a schema-2 document: a sheet tab key, a table, a pivot or a
/// chart object id.
fn kind_of(doc: &WorkbookDoc, id: &str) -> Option<TabKind> {
    if doc.tabs.iter().any(|t| t.key == id) {
        return Some(TabKind::Sheet);
    }
    doc.tabs
        .iter()
        .flat_map(|t| &t.objects)
        .find(|o| o.id() == id)
        .map(|o| match o {
            SheetObject::Table { .. } => TabKind::Data,
            SheetObject::Pivot { .. } => TabKind::Pivot,
            SheetObject::Chart { .. } => TabKind::Chart,
        })
}

/// Rules of a schema-2 document's objects (plan T2). Called from `doc::validate_with`.
pub fn validate_objects(doc: &WorkbookDoc, limits: &Limits) -> Result<(), ValidationError> {
    use crate::sheet::model::{fold_tab_name, tab_name_problem};

    let total: usize = doc.tabs.iter().map(|t| t.objects.len()).sum();
    if total > MAX_OBJECTS_PER_DOC {
        return Err(ValidationError::new(
            "tabs",
            format!("at most {MAX_OBJECTS_PER_DOC} objects per document (got {total})"),
        ));
    }
    let mut ids: HashSet<&str> = doc.tabs.iter().map(|t| t.key.as_str()).collect();
    for (i, tab) in doc.tabs.iter().enumerate() {
        if tab.objects.len() > MAX_OBJECTS_PER_SHEET {
            return Err(ValidationError::new(
                format!("tabs[{i}].objects"),
                format!(
                    "at most {MAX_OBJECTS_PER_SHEET} objects per sheet (got {})",
                    tab.objects.len()
                ),
            ));
        }
        if let Some(j) = tab.objects.iter().position(charts::fills) {
            if tab.objects.len() > 1 {
                return Err(ValidationError::new(
                    format!("tabs[{i}].objects[{j}].fill_sheet"),
                    charts::MUST_BE_ALONE,
                ));
            }
        }
        for (j, obj) in tab.objects.iter().enumerate() {
            let at = format!("tabs[{i}].objects[{j}]");
            let id = obj.id();
            if !crate::doc::valid_tab_key(id) {
                return Err(ValidationError::new(
                    format!("{at}.id"),
                    "object id must match [a-z0-9]{1,16}",
                ));
            }
            if !ids.insert(id) {
                return Err(ValidationError::new(
                    format!("{at}.id"),
                    format!("duplicate id `{id}`: tab keys and object ids share one namespace"),
                ));
            }
            if obj.name().trim().is_empty() {
                return Err(ValidationError::new(
                    format!("{at}.name"),
                    "an object needs a name",
                ));
            }
            match obj {
                SheetObject::Table {
                    name,
                    size,
                    calculated,
                    columns,
                    order,
                    ..
                } => {
                    if let Some(problem) = tab_name_problem(name) {
                        return Err(ValidationError::new(format!("{at}.name"), problem));
                    }
                    let folded = fold_tab_name(name);
                    let clash = doc.tabs.iter().enumerate().find_map(|(k, t)| {
                        (k != i && fold_tab_name(&t.name) == folded).then(|| t.name.clone())
                    });
                    let clash = clash.or_else(|| {
                        doc.tabs.iter().enumerate().find_map(|(k, t)| {
                            t.objects.iter().enumerate().find_map(|(l, o)| {
                                let earlier = (k, l) < (i, j);
                                (earlier
                                    && matches!(o, SheetObject::Table { .. })
                                    && fold_tab_name(o.name()) == folded)
                                    .then(|| o.name().to_string())
                            })
                        })
                    });
                    if let Some(other) = clash {
                        return Err(ValidationError::new(
                            format!("{at}.name"),
                            format!("Another tab or table is already called “{other}”. Choose a different name."),
                        ));
                    }
                    if !(1..=500).contains(&size.rows) {
                        return Err(ValidationError::new(
                            format!("{at}.size.rows"),
                            format!("a table shows 1 to 500 rows (got {})", size.rows),
                        ));
                    }
                    if !(1..=500).contains(&size.cols) {
                        return Err(ValidationError::new(
                            format!("{at}.size.cols"),
                            format!("a table shows 1 to 500 columns (got {})", size.cols),
                        ));
                    }
                    if calculated.len() > limits.max_calc_columns {
                        return Err(ValidationError::new(
                            format!("{at}.calculated"),
                            format!(
                                "at most {} calculated columns per tab (got {})",
                                limits.max_calc_columns,
                                calculated.len()
                            ),
                        ));
                    }
                    if columns.len() > limits.max_columns_per_tab {
                        return Err(ValidationError::new(
                            format!("{at}.columns"),
                            format!(
                                "at most {} columns per tab (got {})",
                                limits.max_columns_per_tab,
                                columns.len()
                            ),
                        ));
                    }
                    crate::doc::validate_calc_columns(&at, columns, order, calculated)?;
                }
                SheetObject::Chart {
                    px,
                    fill_sheet,
                    home,
                    ..
                } => {
                    if let Some(home) = home {
                        check_home(&at, *fill_sheet, home)?;
                    }
                    if !(charts::MIN_PX.0..=charts::MAX_PX).contains(&px.w) {
                        return Err(ValidationError::new(
                            format!("{at}.px.w"),
                            format!("a chart is 120 to 4000 px wide (got {})", px.w),
                        ));
                    }
                    if !(charts::MIN_PX.1..=charts::MAX_PX).contains(&px.h) {
                        return Err(ValidationError::new(
                            format!("{at}.px.h"),
                            format!("a chart is 80 to 4000 px high (got {})", px.h),
                        ));
                    }
                }
                SheetObject::Pivot { .. } => {}
            }
            crate::sheet::ops::check_object_styles(obj)
                .map_err(|(field, reason)| ValidationError::new(format!("{at}.{field}"), reason))?;
            let anchor = match obj {
                SheetObject::Table { anchor, .. }
                | SheetObject::Pivot { anchor, .. }
                | SheetObject::Chart { anchor, .. } => anchor,
            };
            let fill = fills_sheet(obj);
            let own = footprint(obj, (MAX_ROWS, MAX_COLS));
            let past = anchor.r >= MAX_ROWS
                || anchor.c >= MAX_COLS
                || (!fill && own.is_some_and(|f| f.r1 >= MAX_ROWS || f.c1 >= MAX_COLS));
            if past {
                return Err(ValidationError::new(
                    format!("{at}.anchor"),
                    format!("that is outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
                ));
            }
            if let Some(f) = own {
                if let Some(other) = first_overlap(&tab.objects[..j], &f, None) {
                    let other_fp = footprint(other, (MAX_ROWS, MAX_COLS)).unwrap_or(f);
                    return Err(ValidationError::new(
                        format!("{at}.anchor"),
                        overlap_message(other, &other_fp),
                    ));
                }
            }
        }
    }
    check_object_viz(doc)
}

/// `home` of the chart at `at`: only with `fill_sheet`. The sheet it names may be gone.
pub(super) fn check_home(
    at: &str,
    fill_sheet: bool,
    home: &ChartHome,
) -> Result<(), ValidationError> {
    if !fill_sheet {
        return Err(ValidationError::new(
            format!("{at}.home"),
            charts::HOME_WITHOUT_FILL,
        ));
    }
    if !crate::doc::valid_tab_key(&home.tab) {
        return Err(ValidationError::new(
            format!("{at}.home.tab"),
            "tab key must match [a-z0-9]{1,16}",
        ));
    }
    if home.anchor.r >= MAX_ROWS || home.anchor.c >= MAX_COLS {
        return Err(ValidationError::new(
            format!("{at}.home.anchor"),
            format!("that is outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
        ));
    }
    Ok(())
}

/// Pivot and chart objects: the same source rules as pivot and chart tabs.
fn check_object_viz(doc: &WorkbookDoc) -> Result<(), ValidationError> {
    let kind = |id: &str| kind_of(doc, id);
    for (i, tab) in doc.tabs.iter().enumerate() {
        for (j, obj) in tab.objects.iter().enumerate() {
            let (is_pivot, viz) = match obj {
                SheetObject::Table { .. } => continue,
                SheetObject::Pivot { viz, .. } => (true, viz),
                SheetObject::Chart { viz, .. } => (false, viz),
            };
            crate::doc::check_viz_node(
                &format!("tabs[{i}].objects[{j}].viz"),
                obj.name(),
                is_pivot,
                viz,
                &kind,
            )?;
        }
    }
    Ok(())
}

/// The cells each connected object of `list` (one sheet's objects) covers, as (object name,
/// range). A merge may not cut across one (G7a); charts float and cover none.
pub fn footprints(list: &[SheetObject]) -> Vec<(String, CellRange)> {
    list.iter()
        .filter_map(|o| Some((o.name().to_string(), footprint(o, (MAX_ROWS, MAX_COLS))?)))
        .collect()
}
